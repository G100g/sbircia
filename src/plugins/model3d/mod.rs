//! Plugin: 3D models (STL, OBJ, PLY, glTF/GLB, 3MF).
//!
//! The model is loaded in a worker thread (`load.rs`), drawn with OpenGL in a
//! `gtk::GLArea` (`gl.rs`), and measured: size, volume, surface, triangles, and whether
//! the mesh is closed (printable). STL, PLY and 3MF are Z-up (3D printing, CAD);
//! OBJ and glTF are Y-up; `u` switches when a file disagrees.
//!
//! Mouse / touchpad: drag rotates, Shift+drag or right/middle drag pans, wheel or pinch
//! zooms, double click resets.
//! Keys (the arrows stay for Nautilus navigation):
//!   Shift+← → ↑ ↓   rotate        + / −   zoom        r / Home   reset view
//!   u               switch the up axis (Y / Z)

mod gl;
mod load;

use super::{LocalBoxFuture, Plugin};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use anyhow::anyhow;
use glam::{Mat4, Vec3};
use gtk::{gdk, gio, glib};
use load::{Model, Up};
use std::cell::{Cell, RefCell};
use std::f32::consts::{FRAC_PI_2, PI};
use std::rc::Rc;
use std::time::Duration;

const FOV: f32 = 30.0 * PI / 180.0;
/// How long the mouse hints stay on screen.
const HINT_TIME: Duration = Duration::from_secs(5);

pub struct Model3dPlugin;

impl Plugin for Model3dPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "model3d",
            &[
                "model/stl",
                "model/x.stl-ascii",
                "model/x.stl-binary",
                "application/sla",
                "model/obj",
                "model/gltf+json",
                "model/gltf-binary",
                "model/3mf",
                "application/vnd.ms-package.3dmanufacturing-3dmodel+xml",
                "model/ply",
            ],
            &["stl", "obj", "ply", "gltf", "glb", "3mf"],
            // Above the 3mf script (60), which stays as the fallback.
            70,
        )
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let format = format_of(&meta).ok_or_else(|| anyhow!("unknown 3D format"))?;
            let path = meta.path.clone();
            let model = gio::spawn_blocking(move || load::load(&path, format))
                .await
                .map_err(|_| anyhow!("the 3D loader crashed"))??;
            Ok(Box::new(Model3dView::new(model, host)) as Box<dyn View>)
        })
    }
}

/// Parser to use: the extension, or the MIME type when the name has none.
fn format_of(meta: &FileMeta) -> Option<&'static str> {
    const EXTS: [&str; 6] = ["stl", "obj", "ply", "gltf", "glb", "3mf"];
    if let Some(ext) = EXTS.iter().find(|e| **e == meta.extension) {
        return Some(ext);
    }
    Some(match meta.mime.as_str() {
        "model/stl" | "model/x.stl-ascii" | "model/x.stl-binary" | "application/sla" => "stl",
        "model/obj" => "obj",
        "model/ply" => "ply",
        "model/gltf+json" => "gltf",
        "model/gltf-binary" => "glb",
        "model/3mf" | "application/vnd.ms-package.3dmanufacturing-3dmodel+xml" => "3mf",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------
// Camera

#[derive(Debug, Clone, Copy)]
struct Camera {
    yaw: f32,
    pitch: f32,
    distance: f32,
    /// Point looked at, in model space after centring.
    target: Vec3,
}

impl Camera {
    fn home(radius: f32) -> Self {
        Self {
            yaw: 35f32.to_radians(),
            pitch: 25f32.to_radians(),
            distance: radius / (FOV / 2.0).sin() * 1.15,
            target: Vec3::ZERO,
        }
    }

    fn eye(&self) -> Vec3 {
        let dir = Vec3::new(self.pitch.cos() * self.yaw.sin(), self.pitch.sin(), self.pitch.cos() * self.yaw.cos());
        self.target + dir * self.distance
    }

    fn view(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    fn projection(&self, aspect: f32, radius: f32) -> Mat4 {
        let near = (self.distance - radius * 1.5).max(self.distance * 0.01).max(1e-4);
        let far = self.distance + radius * 3.0;
        glam::camera::rh::proj::opengl::perspective(FOV, aspect.max(0.01), near, far)
    }

    fn orbit(&mut self, dyaw: f32, dpitch: f32) {
        self.yaw += dyaw;
        self.pitch = (self.pitch + dpitch).clamp(-FRAC_PI_2 + 0.01, FRAC_PI_2 - 0.01);
    }
}

// ---------------------------------------------------------------------------------------
// View

struct State {
    model: Model,
    area: gtk::GLArea,
    stack: gtk::Stack,
    renderer: RefCell<Option<gl::Renderer>>,
    camera: Cell<Camera>,
    up: Cell<Up>,
    /// Centre and radius of the bounding sphere (model units).
    center: Vec3,
    radius: f32,
}

impl State {
    /// Centre the model and turn its up axis to +Y.
    fn model_matrix(&self) -> Mat4 {
        let up = match self.up.get() {
            Up::Y => Mat4::IDENTITY,
            Up::Z => Mat4::from_rotation_x(-FRAC_PI_2),
        };
        up * Mat4::from_translation(-self.center)
    }

    fn reset(&self) {
        self.camera.set(Camera::home(self.radius));
        self.area.queue_render();
    }

    fn update(&self, f: impl FnOnce(&mut Camera)) {
        let mut cam = self.camera.get();
        f(&mut cam);
        cam.distance = cam.distance.clamp(self.radius * 0.05, self.radius * 50.0);
        self.camera.set(cam);
        self.area.queue_render();
    }

    /// Move the target in the view plane by a drag of (dx, dy) logical pixels.
    fn pan(&self, start: Camera, dx: f64, dy: f64) {
        let h = self.area.height().max(1) as f32;
        let per_px = 2.0 * start.distance * (FOV / 2.0).tan() / h;
        let view = start.view();
        let right = Vec3::new(view.x_axis.x, view.y_axis.x, view.z_axis.x);
        let up = Vec3::new(view.x_axis.y, view.y_axis.y, view.z_axis.y);
        let mut cam = start;
        cam.target = start.target - right * (dx as f32 * per_px) + up * (dy as f32 * per_px);
        self.camera.set(cam);
        self.area.queue_render();
    }
}

struct Model3dView {
    state: Rc<State>,
    info_button: gtk::MenuButton,
}

impl Model3dView {
    fn new(model: Model, _host: Host) -> Self {
        let s = &model.stats;
        let center = Vec3::new(
            ((s.min[0] + s.max[0]) / 2.0) as f32,
            ((s.min[1] + s.max[1]) / 2.0) as f32,
            ((s.min[2] + s.max[2]) / 2.0) as f32,
        );
        let size = s.size();
        let radius = ((size[0] * size[0] + size[1] * size[1] + size[2] * size[2]).sqrt() / 2.0).max(1e-6) as f32;

        let area = gtk::GLArea::builder().has_depth_buffer(true).hexpand(true).vexpand(true).build();
        let stack = gtk::Stack::new();
        let info_button = properties_button(&model);

        let state = Rc::new(State {
            up: Cell::new(model.up),
            model,
            area: area.clone(),
            stack: stack.clone(),
            renderer: RefCell::new(None),
            camera: Cell::new(Camera::home(radius)),
            center,
            radius,
        });

        let overlay = gtk::Overlay::builder().child(&area).build();
        overlay.add_overlay(&hints());
        stack.add_named(&overlay, Some("gl"));

        connect_gl(&state);
        connect_input(&state);

        // Theme changes: the background follows.
        let weak = Rc::downgrade(&state);
        adw::StyleManager::default().connect_dark_notify(move |_| {
            if let Some(state) = weak.upgrade() {
                state.area.queue_render();
            }
        });

        Self { state, info_button }
    }
}

fn connect_gl(state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    state.area.connect_realize(move |area| {
        let Some(state) = weak.upgrade() else { return };
        area.make_current();
        if let Some(err) = area.error() {
            show_fallback(&state, &err.to_string());
            return;
        }
        let m = &state.model;
        match gl::Renderer::new(&m.positions, &m.indices, &m.parts) {
            Ok(r) => {
                state.renderer.replace(Some(r));
            }
            Err(err) => show_fallback(&state, &err),
        }
    });
    let weak = Rc::downgrade(state);
    state.area.connect_unrealize(move |area| {
        let Some(state) = weak.upgrade() else { return };
        area.make_current();
        if let Some(r) = state.renderer.take() {
            r.destroy();
        }
    });
    let weak = Rc::downgrade(state);
    state.area.connect_render(move |area, _ctx| {
        let Some(state) = weak.upgrade() else { return glib::Propagation::Proceed };
        let mut renderer = state.renderer.borrow_mut();
        let Some(r) = renderer.as_mut() else { return glib::Propagation::Proceed };
        let factor = area.scale_factor();
        let (w, h) = (area.width() * factor, area.height() * factor);
        let cam = state.camera.get();
        let background = if adw::StyleManager::default().is_dark() { [0.14, 0.14, 0.155] } else { [0.93, 0.93, 0.94] };
        r.draw(cam.view(), cam.projection(w as f32 / h.max(1) as f32, state.radius), state.model_matrix(), background, w, h);
        glib::Propagation::Stop
    });
}

fn connect_input(state: &Rc<State>) {
    let area = &state.area;

    let drag = gtk::GestureDrag::new();
    drag.set_button(0);
    let start: Rc<Cell<(Camera, bool)>> = Rc::new(Cell::new((state.camera.get(), false)));
    let (weak, st) = (Rc::downgrade(state), start.clone());
    drag.connect_drag_begin(move |g, _, _| {
        let Some(state) = weak.upgrade() else { return };
        let shift = g.current_event_state().contains(gdk::ModifierType::SHIFT_MASK);
        let pan = shift || g.current_button() != gdk::BUTTON_PRIMARY;
        st.set((state.camera.get(), pan));
    });
    let weak = Rc::downgrade(state);
    drag.connect_drag_update(move |_, dx, dy| {
        let Some(state) = weak.upgrade() else { return };
        let (cam, pan) = start.get();
        if pan {
            state.pan(cam, dx, dy);
        } else {
            let mut c = cam;
            c.orbit(-dx as f32 * 0.01, dy as f32 * 0.01);
            state.camera.set(c);
            state.area.queue_render();
        }
    });
    area.add_controller(drag);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let weak = Rc::downgrade(state);
    scroll.connect_scroll(move |_, _, dy| {
        if let Some(state) = weak.upgrade() {
            state.update(|c| c.distance *= 1.12f32.powf(dy as f32));
        }
        glib::Propagation::Stop
    });
    area.add_controller(scroll);

    let pinch = gtk::GestureZoom::new();
    let begin = Rc::new(Cell::new(1.0f32));
    let (weak, b) = (Rc::downgrade(state), begin.clone());
    pinch.connect_begin(move |_, _| {
        if let Some(state) = weak.upgrade() {
            b.set(state.camera.get().distance);
        }
    });
    let weak = Rc::downgrade(state);
    pinch.connect_scale_changed(move |_, scale| {
        if let Some(state) = weak.upgrade() {
            let d = begin.get() / scale.max(0.01) as f32;
            state.update(|c| c.distance = d);
        }
    });
    area.add_controller(pinch);

    let click = gtk::GestureClick::new();
    let weak = Rc::downgrade(state);
    click.connect_pressed(move |_, n, _, _| {
        if n == 2 {
            if let Some(state) = weak.upgrade() {
                state.reset();
            }
        }
    });
    area.add_controller(click);
}

/// No OpenGL: show the numbers anyway.
fn show_fallback(state: &State, error: &str) {
    eprintln!("sbircia: model3d: OpenGL not available: {error}");
    let page = adw::StatusPage::builder()
        .icon_name("view-3d-symbolic")
        .title("Anteprima 3D non disponibile")
        .description(format!("OpenGL non funziona su questo sistema.\n{}", summary(&state.model)))
        .build();
    state.stack.add_named(&page, Some("fallback"));
    state.stack.set_visible_child_name("fallback");
}

/// Mouse hints at the bottom, fading out after a few seconds.
fn hints() -> gtk::Widget {
    let label = gtk::Label::new(Some("Trascina per ruotare · Shift+trascina per spostare · rotella per avvicinare · doppio clic per ripristinare"));
    label.add_css_class("caption");
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    let pill = gtk::Box::builder().css_classes(["osd", "toolbar"]).build();
    pill.append(&label);
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .reveal_child(true)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .can_target(false)
        .child(&pill)
        .build();
    let weak = revealer.downgrade();
    glib::timeout_add_local_once(HINT_TIME, move || {
        if let Some(r) = weak.upgrade() {
            r.set_reveal_child(false);
        }
    });
    revealer.upcast()
}

impl View for Model3dView {
    fn widget(&self) -> gtk::Widget {
        self.state.stack.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.info_button.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        Some(summary(&self.state.model))
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let s = &self.state;
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let step = 15f32.to_radians();
        match key {
            gdk::Key::r | gdk::Key::Home => s.reset(),
            gdk::Key::u => {
                s.up.set(if s.up.get() == Up::Z { Up::Y } else { Up::Z });
                s.reset();
            }
            gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => s.update(|c| c.distance /= 1.25),
            gdk::Key::minus | gdk::Key::KP_Subtract => s.update(|c| c.distance *= 1.25),
            gdk::Key::Left if shift => s.update(|c| c.orbit(step, 0.0)),
            gdk::Key::Right if shift => s.update(|c| c.orbit(-step, 0.0)),
            gdk::Key::Up if shift => s.update(|c| c.orbit(0.0, step)),
            gdk::Key::Down if shift => s.update(|c| c.orbit(0.0, -step)),
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }
}

// ---------------------------------------------------------------------------------------
// Numbers

/// "120 × 80 × 45 mm · 12.345 triangoli"
fn summary(m: &Model) -> String {
    format!("{} · {} triangoli", dimensions(m), group(m.stats.triangles))
}

fn dimensions(m: &Model) -> String {
    let mm = m.mm_per_unit.unwrap_or(1.0);
    let size = m.stats.size().map(|v| v * mm);
    let largest = size.iter().cloned().fold(0.0, f64::max);
    let (div, unit) = if largest >= 10_000.0 { (1000.0, "m") } else { (1.0, "mm") };
    let fmt = |v: f64| {
        let v = v / div;
        if v >= 100.0 { format!("{v:.0}") } else if v >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") }
    };
    format!("{} × {} × {} {unit}", fmt(size[0]), fmt(size[1]), fmt(size[2]))
}

/// 1234567 → "1.234.567"
fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn properties(m: &Model) -> Vec<(&'static str, String, bool)> {
    let s = &m.stats;
    let mm = m.mm_per_unit.unwrap_or(1.0);
    let mut rows: Vec<(&'static str, String, bool)> = vec![("Formato", m.format.to_string(), false)];
    let mut dims = format!("{}  (X × Y × Z)", dimensions(m));
    if m.mm_per_unit.is_none() {
        dims.push_str("\nil formato non indica l'unità: mm presunti");
    }
    rows.push(("Dimensioni", dims, false));
    let volume_cm3 = s.volume * mm.powi(3) / 1000.0;
    if s.closed() {
        rows.push(("Volume", format!("{volume_cm3:.2} cm³"), false));
    } else {
        rows.push(("Volume", format!("{volume_cm3:.2} cm³ (inattendibile: mesh aperta)"), false));
    }
    rows.push(("Superficie", format!("{:.2} cm²", s.area * mm * mm / 100.0), false));
    rows.push(("Triangoli", group(s.triangles), false));
    rows.push(("Vertici", group(s.vertices), false));
    if m.objects > 1 {
        rows.push(("Oggetti", m.objects.to_string(), false));
    }
    let (mesh, warn) = if !s.checked {
        ("non controllata (troppo grande)".to_string(), false)
    } else if s.closed() {
        ("chiusa (stampabile)".to_string(), false)
    } else {
        let mut problems = Vec::new();
        if s.open_edges > 0 {
            problems.push(format!("{} bordi liberi (buchi)", group(s.open_edges)));
        }
        if s.nonmanifold_edges > 0 {
            problems.push(format!("{} bordi non-manifold", group(s.nonmanifold_edges)));
        }
        (format!("aperta: {}", problems.join(", ")), true)
    };
    rows.push(("Mesh", mesh, warn));
    rows.push(("Asse verticale", match m.up { Up::Y => "Y (tasto u per cambiare)".into(), Up::Z => "Z (tasto u per cambiare)".into() }, false));
    for (label, value) in &m.extra {
        rows.push((label, value.clone(), false));
    }
    rows
}

fn properties_button(m: &Model) -> gtk::MenuButton {
    let grid = gtk::Grid::builder().row_spacing(4).column_spacing(12).build();
    for (row, (label, value, warn)) in properties(m).into_iter().enumerate() {
        let key = gtk::Label::builder().label(label).xalign(1.0).yalign(0.0).build();
        key.add_css_class("dim-label");
        let val = gtk::Label::builder()
            .label(&value)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(44)
            .build();
        if warn {
            val.add_css_class("warning");
        }
        grid.attach(&key, 0, row as i32, 1, 1);
        grid.attach(&val, 1, row as i32, 1, 1);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(520)
        .child(&grid)
        .build();
    let popover = gtk::Popover::builder().child(&scroll).build();
    gtk::MenuButton::builder()
        .icon_name("dialog-information-symbolic")
        .tooltip_text("Informazioni sul modello")
        .popover(&popover)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grouping() {
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(1000), "1.000");
        assert_eq!(group(1234567), "1.234.567");
    }

    #[test]
    fn camera_home_sees_the_sphere() {
        let cam = Camera::home(10.0);
        // The bounding sphere fits in the vertical field of view.
        assert!(cam.distance * (FOV / 2.0).sin() >= 10.0);
        assert!((cam.eye().length() - cam.distance).abs() < 1e-3);
    }
}
