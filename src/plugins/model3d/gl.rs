//! OpenGL renderer for one indexed mesh inside a `gtk::GLArea`, with `glow`.
//!
//! One shader: flat shading from screen-space derivatives (no normals to compute or
//! upload, faces look crisp like in a CAD or slicer view), a key and a fill light that
//! move with the camera, a touch of specular. 4× MSAA through an offscreen framebuffer
//! blitted into the one GTK gives us.

use super::load::Part;
use glam::Mat4;
use glow::HasContext;
use std::ffi::{c_char, c_void, CStr};
use std::sync::OnceLock;

const VERTEX: &str = r#"
in vec3 a_pos;
uniform mat4 u_mvp;
uniform mat4 u_mv;
out vec3 v_view;
void main() {
    v_view = (u_mv * vec4(a_pos, 1.0)).xyz;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const FRAGMENT: &str = r#"
in vec3 v_view;
uniform vec4 u_color;
out vec4 frag;
void main() {
    // Face normal in view space; always facing the camera, so open meshes look fine too.
    vec3 n = normalize(cross(dFdx(v_view), dFdy(v_view)));
    vec3 v = normalize(-v_view);
    vec3 key = normalize(vec3(0.4, 0.65, 0.65));
    vec3 fill = normalize(vec3(-0.7, -0.15, 0.45));
    float d = max(dot(n, key), 0.0);
    float f = max(dot(n, fill), 0.0);
    float spec = pow(max(dot(n, normalize(key + v)), 0.0), 40.0) * 0.18;
    vec3 c = u_color.rgb * (0.20 + 0.70 * d + 0.20 * f) + vec3(spec);
    frag = vec4(c, 1.0);
}
"#;

/// GL entry points: GTK draws with EGL (Wayland and X11), whose `eglGetProcAddress`
/// returns core functions too with Mesa and NVIDIA; libGL / libGLESv2 are the fallback.
struct Loader {
    egl_get_proc: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
    libs: Vec<libloading::Library>,
}

fn loader() -> &'static Loader {
    static LOADER: OnceLock<Loader> = OnceLock::new();
    LOADER.get_or_init(|| {
        let open = |name: &str| unsafe { libloading::Library::new(name) }.ok();
        let egl = open("libEGL.so.1");
        let egl_get_proc = egl.as_ref().and_then(|lib| unsafe {
            lib.get::<unsafe extern "C" fn(*const c_char) -> *const c_void>("eglGetProcAddress")
                .ok()
                .map(|sym| *sym)
        });
        let libs = [egl, open("libGL.so.1"), open("libGLESv2.so.2")].into_iter().flatten().collect();
        Loader { egl_get_proc, libs }
    })
}

fn proc_address(name: &CStr) -> *const c_void {
    let l = loader();
    if let Some(get) = l.egl_get_proc {
        // SAFETY: eglGetProcAddress takes a NUL-terminated name.
        let p = unsafe { get(name.as_ptr()) };
        if !p.is_null() {
            return p;
        }
    }
    for lib in &l.libs {
        // SAFETY: looking up a symbol; the pointer is only used as a GL entry point.
        if let Ok(sym) = unsafe { lib.get::<*const c_void>(name.to_bytes()) } {
            return *sym;
        }
    }
    std::ptr::null()
}

struct Msaa {
    fbo: glow::Framebuffer,
    color: glow::Renderbuffer,
    depth: glow::Renderbuffer,
    size: (i32, i32),
}

pub struct Renderer {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    buffers: [glow::Buffer; 2],
    u_mvp: Option<glow::UniformLocation>,
    u_mv: Option<glow::UniformLocation>,
    u_color: Option<glow::UniformLocation>,
    parts: Vec<Part>,
    samples: i32,
    msaa: Option<Msaa>,
}

impl Renderer {
    /// Needs the GLArea's context current (call from `realize`).
    pub fn new(positions: &[[f32; 3]], indices: &[u32], parts: &[Part]) -> Result<Self, String> {
        // SAFETY: the GTK GL context is current; every GL object created here is
        // deleted in `destroy` with the same context current.
        unsafe {
            let gl = glow::Context::from_loader_function_cstr(proc_address);
            let header = if gl.version().is_embedded {
                "#version 300 es\nprecision highp float;\n"
            } else {
                "#version 150\n"
            };
            let program = gl.create_program()?;
            let mut shaders = Vec::new();
            for (kind, src) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{header}{src}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(format!("shader: {}", gl.get_shader_info_log(shader)));
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.bind_attrib_location(program, 0, "a_pos");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(format!("shader link: {}", gl.get_program_info_log(program)));
            }
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }

            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, as_bytes(positions), glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 12, 0);
            let ebo = gl.create_buffer()?;
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, as_bytes(indices), glow::STATIC_DRAW);
            gl.bind_vertex_array(None);

            let samples = gl.get_parameter_i32(glow::MAX_SAMPLES).clamp(0, 4);
            Ok(Self {
                u_mvp: gl.get_uniform_location(program, "u_mvp"),
                u_mv: gl.get_uniform_location(program, "u_mv"),
                u_color: gl.get_uniform_location(program, "u_color"),
                gl,
                program,
                vao,
                buffers: [vbo, ebo],
                parts: parts.to_vec(),
                samples,
                msaa: None,
            })
        }
    }

    /// Draw into the GLArea's framebuffer (bound by GTK), `width`×`height` device pixels.
    pub fn draw(&mut self, view: Mat4, projection: Mat4, model: Mat4, background: [f32; 3], width: i32, height: i32) {
        let gl = &self.gl;
        // SAFETY: called from the GLArea `render` signal, context current.
        unsafe {
            let target = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let msaa = self.samples > 1 && Self::ensure_msaa(gl, &mut self.msaa, self.samples, width, height);
            if msaa {
                gl.bind_framebuffer(glow::FRAMEBUFFER, self.msaa.as_ref().map(|m| m.fbo));
            }
            gl.viewport(0, 0, width, height);
            gl.clear_color(background[0], background[1], background[2], 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::CULL_FACE);

            let mv = view * model;
            let mvp = projection * mv;
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(self.u_mvp.as_ref(), false, &mvp.to_cols_array());
            gl.uniform_matrix_4_f32_slice(self.u_mv.as_ref(), false, &mv.to_cols_array());
            gl.bind_vertex_array(Some(self.vao));
            for part in &self.parts {
                let c = part.color;
                gl.uniform_4_f32(self.u_color.as_ref(), c[0], c[1], c[2], c[3]);
                gl.draw_elements(glow::TRIANGLES, part.count as i32, glow::UNSIGNED_INT, (part.start * 4) as i32);
            }
            gl.bind_vertex_array(None);
            gl.use_program(None);

            if msaa {
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.msaa.as_ref().map(|m| m.fbo));
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, target);
                gl.blit_framebuffer(0, 0, width, height, 0, 0, width, height, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                gl.bind_framebuffer(glow::FRAMEBUFFER, target);
            }
        }
    }

    /// (Re)create the multisampled framebuffer for this size. False if not possible.
    unsafe fn ensure_msaa(gl: &glow::Context, slot: &mut Option<Msaa>, samples: i32, w: i32, h: i32) -> bool {
        if slot.as_ref().is_some_and(|m| m.size == (w, h)) {
            return true;
        }
        if let Some(old) = slot.take() {
            gl.delete_framebuffer(old.fbo);
            gl.delete_renderbuffer(old.color);
            gl.delete_renderbuffer(old.depth);
        }
        let (Ok(fbo), Ok(color), Ok(depth)) = (gl.create_framebuffer(), gl.create_renderbuffer(), gl.create_renderbuffer()) else {
            return false;
        };
        let previous = gl.get_parameter_framebuffer(glow::FRAMEBUFFER_BINDING);
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(color));
        gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, glow::RGBA8, w, h);
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth));
        gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, glow::DEPTH_COMPONENT24, w, h);
        gl.bind_renderbuffer(glow::RENDERBUFFER, None);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(color));
        gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::RENDERBUFFER, Some(depth));
        let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::FRAMEBUFFER, previous);
        *slot = Some(Msaa { fbo, color, depth, size: (w, h) });
        complete
    }

    /// Free the GL objects. Needs the context current (call from `unrealize`).
    pub fn destroy(self) {
        let gl = &self.gl;
        // SAFETY: same context as `new`, made current by the caller.
        unsafe {
            if let Some(m) = self.msaa {
                gl.delete_framebuffer(m.fbo);
                gl.delete_renderbuffer(m.color);
                gl.delete_renderbuffer(m.depth);
            }
            gl.delete_buffer(self.buffers[0]);
            gl.delete_buffer(self.buffers[1]);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.program);
        }
    }
}

fn as_bytes<T: Copy>(data: &[T]) -> &[u8] {
    // SAFETY: f32 / u32 arrays: plain data, no padding.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}
