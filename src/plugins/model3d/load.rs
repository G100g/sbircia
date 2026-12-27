//! Loading 3D models into one indexed triangle mesh, and the numbers about it.
//!
//! Everything here runs in a worker thread and returns plain data (`Model`).
//! Coordinates are kept in the file's own axes and units; the view decides which way is up.

use crate::i18n::{gettext, ngettext_f};
use super::super::archive::libarchive;
use anyhow::{anyhow, bail, Context};
use glam::{Mat4, Vec3};
use quick_xml::events::{BytesStart, Event};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;

/// Refuse meshes bigger than this (GPU memory, statistics time).
const MAX_TRIANGLES: usize = 30_000_000;
/// The closed-mesh check builds an edge map: skip it above this.
const MAX_CHECKED_TRIANGLES: usize = 8_000_000;
/// 3MF: refuse archives whose models are larger than this once decompressed.
const MAX_3MF_BYTES: u64 = 2 << 30;

pub const DEFAULT_COLOR: [f32; 4] = [0.62, 0.70, 0.80, 1.0];

/// Which axis points up in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Up {
    Y,
    Z,
}

/// A range of `indices` drawn with one colour.
#[derive(Debug, Clone)]
pub struct Part {
    pub start: u32,
    pub count: u32,
    pub color: [f32; 4],
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub triangles: usize,
    pub vertices: usize,
    /// In cubic units; meaningful only for closed meshes.
    pub volume: f64,
    pub area: f64,
    /// Edges used by one triangle only (holes).
    pub open_edges: usize,
    /// Edges shared by more than two triangles.
    pub nonmanifold_edges: usize,
    /// False if the mesh was too big for the edge check.
    pub checked: bool,
}

impl Stats {
    pub fn size(&self) -> [f64; 3] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1], self.max[2] - self.min[2]]
    }

    pub fn closed(&self) -> bool {
        self.checked && self.open_edges == 0 && self.nonmanifold_edges == 0
    }
}

#[derive(Debug, Clone)]
pub struct Model {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
    pub format: String,
    pub up: Up,
    /// Millimetres per unit; None when the format has no unit (STL, OBJ, PLY).
    pub mm_per_unit: Option<f64>,
    pub objects: usize,
    pub stats: Stats,
    /// Format-specific facts for the properties popover (generator, title…).
    pub extra: Vec<(String, String)>,
}

/// Load `path`; `ext` (lowercase, no dot) picks the parser.
pub fn load(path: &Path, ext: &str) -> anyhow::Result<Model> {
    let mut model = match ext {
        "stl" => load_stl(path)?,
        "obj" => load_obj(path)?,
        "ply" => load_ply(path)?,
        "gltf" | "glb" => load_gltf(path)?,
        "3mf" => load_3mf(path)?,
        _ => bail!("unknown 3D format: .{ext}"),
    };
    if model.indices.is_empty() {
        bail!("the file contains no triangles");
    }
    model.stats = stats(&model.positions, &model.indices);
    Ok(model)
}

// ---------------------------------------------------------------------------------------
// Mesh builder

#[derive(Default)]
struct Builder {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    parts: Vec<Part>,
    objects: usize,
}

impl Builder {
    /// Append a mesh, transformed by `matrix`. Out-of-range indices are dropped.
    fn add(&mut self, positions: &[[f32; 3]], triangles: impl IntoIterator<Item = [u32; 3]>, matrix: Mat4, color: [f32; 4]) -> anyhow::Result<()> {
        let base = self.positions.len() as u32;
        let n = positions.len() as u32;
        if matrix == Mat4::IDENTITY {
            self.positions.extend_from_slice(positions);
        } else {
            self.positions.extend(positions.iter().map(|&p| matrix.transform_point3(Vec3::from(p)).to_array()));
        }
        let start = self.indices.len() as u32;
        for [a, b, c] in triangles {
            if a < n && b < n && c < n {
                self.indices.extend_from_slice(&[base + a, base + b, base + c]);
            }
        }
        if self.indices.len() / 3 > MAX_TRIANGLES {
            bail!("too large: more than {} million triangles", MAX_TRIANGLES / 1_000_000);
        }
        let count = self.indices.len() as u32 - start;
        if count > 0 {
            // Merge with the previous part when the colour is the same: fewer draw calls.
            match self.parts.last_mut() {
                Some(last) if last.color == color && last.start + last.count == start => last.count += count,
                _ => self.parts.push(Part { start, count, color }),
            }
        }
        self.objects += 1;
        Ok(())
    }

    fn finish(self, format: String, up: Up, mm_per_unit: Option<f64>, extra: Vec<(String, String)>) -> Model {
        Model {
            positions: self.positions,
            indices: self.indices,
            parts: self.parts,
            format,
            up,
            mm_per_unit,
            objects: self.objects,
            stats: Stats::default(),
            extra,
        }
    }
}

// ---------------------------------------------------------------------------------------
// STL

fn load_stl(path: &Path) -> anyhow::Result<Model> {
    let mut file = BufReader::new(std::fs::File::open(path)?);
    let ascii = {
        let head = file.fill_buf()?;
        head.starts_with(b"solid") && head.iter().take(512).all(|&b| b.is_ascii())
    };
    let mesh = stl_io::read_stl(&mut file).context("not a valid STL file")?;
    let positions: Vec<[f32; 3]> = mesh.vertices.iter().map(|v| v.0).collect();
    let triangles = mesh.faces.iter().map(|f| f.vertices.map(|i| i as u32));
    let mut b = Builder::default();
    b.add(&positions, triangles, Mat4::IDENTITY, DEFAULT_COLOR)?;
    Ok(b.finish(if ascii { "STL (ASCII)".into() } else { gettext("STL (binary)") }, Up::Z, None, Vec::new()))
}

// ---------------------------------------------------------------------------------------
// OBJ

fn load_obj(path: &Path) -> anyhow::Result<Model> {
    let options = tobj::LoadOptions { single_index: true, triangulate: true, ignore_points: true, ignore_lines: true };
    let (models, materials) = tobj::load_obj(path, &options).map_err(|e| anyhow!("not a valid OBJ file: {e}"))?;
    // A missing .mtl is normal (files sent alone): just no colours.
    let materials = materials.unwrap_or_default();
    let mut b = Builder::default();
    for m in &models {
        let positions: Vec<[f32; 3]> = m.mesh.positions.as_chunks::<3>().0.to_vec();
        let triangles = m.mesh.indices.as_chunks::<3>().0.iter().copied();
        let color = m
            .mesh
            .material_id
            .and_then(|i| materials.get(i))
            .and_then(|mat| mat.diffuse)
            .map(|d| [d[0], d[1], d[2], 1.0])
            .unwrap_or(DEFAULT_COLOR);
        b.add(&positions, triangles, Mat4::IDENTITY, color)?;
    }
    let mut extra = Vec::new();
    if !materials.is_empty() {
        extra.push((gettext("Materials"), materials.len().to_string()));
    }
    Ok(b.finish("OBJ".into(), Up::Y, None, extra))
}

// ---------------------------------------------------------------------------------------
// glTF / GLB

fn load_gltf(path: &Path) -> anyhow::Result<Model> {
    let bytes = std::fs::read(path)?;
    let gltf = gltf::Gltf::from_slice(&bytes).map_err(|e| anyhow!("not a valid glTF file: {e}"))?;
    let base = path.parent().unwrap_or(Path::new("."));
    let mut buffers: Vec<Vec<u8>> = Vec::new();
    for buffer in gltf.document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => gltf.blob.clone().ok_or_else(|| anyhow!("GLB without its binary chunk"))?,
            gltf::buffer::Source::Uri(uri) => match uri.strip_prefix("data:") {
                Some(data_uri) => {
                    let (_, b64) = data_uri.split_once(";base64,").ok_or_else(|| anyhow!("unsupported data URI"))?;
                    base64_decode(b64)?
                }
                None => {
                    let file = base.join(percent_decode(uri));
                    std::fs::read(&file).with_context(|| format!("missing buffer {}", file.display()))?
                }
            },
        };
        buffers.push(data);
    }

    let doc = &gltf.document;
    let mut b = Builder::default();
    let mut skipped = 0usize;
    let scene = doc.default_scene().or_else(|| doc.scenes().next());
    let roots: Vec<gltf::Node> = match &scene {
        Some(scene) => scene.nodes().collect(),
        None => doc.nodes().collect(),
    };
    let mut stack: Vec<(gltf::Node, Mat4)> = roots.into_iter().map(|n| (n, Mat4::IDENTITY)).collect();
    while let Some((node, parent)) = stack.pop() {
        let matrix = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        if let Some(mesh) = node.mesh() {
            for prim in mesh.primitives() {
                if prim.mode() != gltf::mesh::Mode::Triangles {
                    skipped += 1;
                    continue;
                }
                let reader = prim.reader(|buf| buffers.get(buf.index()).map(|v| v.as_slice()));
                let Some(positions) = reader.read_positions() else { continue };
                let positions: Vec<[f32; 3]> = positions.collect();
                let indices: Vec<u32> = match reader.read_indices() {
                    Some(ix) => ix.into_u32().collect(),
                    None => (0..positions.len() as u32).collect(),
                };
                let color = prim.material().pbr_metallic_roughness().base_color_factor();
                let color = [color[0], color[1], color[2], 1.0];
                b.add(&positions, indices.as_chunks::<3>().0.iter().copied(), matrix, color)?;
            }
        }
        for child in node.children() {
            stack.push((child, matrix));
        }
    }

    let mut extra = Vec::new();
    if let Some(generator) = &doc.as_json().asset.generator {
        extra.push((gettext("Created with"), generator.clone()));
    }
    extra.push((gettext("Materials"), doc.materials().count().to_string()));
    let animations = doc.animations().count();
    if animations > 0 {
        extra.push((gettext("Animations"), animations.to_string()));
    }
    if skipped > 0 {
        // Translators: parts of a glTF model that are not made of triangles (points, lines).
        extra.push((gettext("Not shown"), ngettext_f("{n} primitive without triangles", "{n} primitives without triangles", skipped as u32, &[("n", &skipped.to_string())])));
    }
    let format = if gltf.blob.is_some() { gettext("binary glTF (GLB)") } else { "glTF".into() };
    // glTF is in metres by specification.
    Ok(b.finish(format, Up::Y, Some(1000.0), extra))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64_decode(s: &str) -> anyhow::Result<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in s.as_bytes() {
        if c == b'=' || c.is_ascii_whitespace() {
            continue;
        }
        let v = value(c).ok_or_else(|| anyhow!("invalid base64"))?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// PLY (ASCII and binary)

#[derive(Clone, Copy)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Scalar {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "char" | "int8" => Self::I8,
            "uchar" | "uint8" => Self::U8,
            "short" | "int16" => Self::I16,
            "ushort" | "uint16" => Self::U16,
            "int" | "int32" => Self::I32,
            "uint" | "uint32" => Self::U32,
            "float" | "float32" => Self::F32,
            "double" | "float64" => Self::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::F64 => 8,
        }
    }
}

struct Property {
    name: String,
    /// `Some(count type)` for lists.
    list: Option<Scalar>,
    kind: Scalar,
}

struct Element {
    name: String,
    count: usize,
    props: Vec<Property>,
}

#[derive(PartialEq)]
enum PlyFormat {
    Ascii,
    Le,
    Be,
}

/// Reads PLY values one at a time from ASCII tokens or binary bytes.
struct PlyReader<R: BufRead> {
    input: R,
    format: PlyFormat,
    tokens: std::vec::IntoIter<String>,
}

impl<R: BufRead> PlyReader<R> {
    fn value(&mut self, kind: Scalar) -> anyhow::Result<f64> {
        if self.format == PlyFormat::Ascii {
            loop {
                if let Some(t) = self.tokens.next() {
                    return t.parse::<f64>().map_err(|_| anyhow!("bad number in PLY: {t}"));
                }
                let mut line = String::new();
                if self.input.read_line(&mut line)? == 0 {
                    bail!("PLY file ends too early");
                }
                self.tokens = line.split_whitespace().map(str::to_string).collect::<Vec<_>>().into_iter();
            }
        }
        let mut buf = [0u8; 8];
        let bytes = &mut buf[..kind.size()];
        self.input.read_exact(bytes).context("PLY file ends too early")?;
        if self.format == PlyFormat::Be {
            bytes.reverse();
        }
        let b = buf;
        Ok(match kind {
            Scalar::I8 => b[0] as i8 as f64,
            Scalar::U8 => b[0] as f64,
            Scalar::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Scalar::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Scalar::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::F64 => f64::from_le_bytes(b),
        })
    }
}

fn load_ply(path: &Path) -> anyhow::Result<Model> {
    let mut input = BufReader::new(std::fs::File::open(path)?);
    let mut line = String::new();
    input.read_line(&mut line)?;
    if line.trim() != "ply" {
        bail!("not a PLY file");
    }
    let mut format = None;
    let mut elements: Vec<Element> = Vec::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            bail!("PLY header without end_header");
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["format", f, ..] => {
                format = Some(match *f {
                    "ascii" => PlyFormat::Ascii,
                    "binary_little_endian" => PlyFormat::Le,
                    "binary_big_endian" => PlyFormat::Be,
                    other => bail!("unknown PLY format {other}"),
                })
            }
            ["element", name, count] => elements.push(Element { name: name.to_string(), count: count.parse()?, props: Vec::new() }),
            ["property", "list", count, kind, name] => {
                let el = elements.last_mut().ok_or_else(|| anyhow!("PLY property before element"))?;
                let list = Scalar::parse(count).ok_or_else(|| anyhow!("bad PLY type {count}"))?;
                let kind = Scalar::parse(kind).ok_or_else(|| anyhow!("bad PLY type {kind}"))?;
                el.props.push(Property { name: name.to_string(), list: Some(list), kind });
            }
            ["property", kind, name] => {
                let el = elements.last_mut().ok_or_else(|| anyhow!("PLY property before element"))?;
                let kind = Scalar::parse(kind).ok_or_else(|| anyhow!("bad PLY type {kind}"))?;
                el.props.push(Property { name: name.to_string(), list: None, kind });
            }
            ["end_header"] => break,
            _ => {} // comment, obj_info
        }
    }
    let format = format.ok_or_else(|| anyhow!("PLY header without format"))?;
    let mut reader = PlyReader { input, format, tokens: Vec::new().into_iter() };

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    for el in &elements {
        let axis: Vec<Option<usize>> = el.props.iter().map(|p| match p.name.as_str() {
            "x" => Some(0),
            "y" => Some(1),
            "z" => Some(2),
            _ => None,
        }).collect();
        let is_face_list = |p: &Property| p.list.is_some() && (p.name == "vertex_indices" || p.name == "vertex_index");
        for _ in 0..el.count {
            let mut p = [0f32; 3];
            for (pi, prop) in el.props.iter().enumerate() {
                match prop.list {
                    None => {
                        let v = reader.value(prop.kind)?;
                        if el.name == "vertex" {
                            if let Some(a) = axis[pi] {
                                p[a] = v as f32;
                            }
                        }
                    }
                    Some(count_kind) => {
                        let n = reader.value(count_kind)? as usize;
                        let mut poly = Vec::with_capacity(n);
                        for _ in 0..n {
                            poly.push(reader.value(prop.kind)? as u32);
                        }
                        if el.name == "face" && is_face_list(prop) {
                            // Fan triangulation (faces are convex in practice).
                            for k in 1..n.saturating_sub(1) {
                                triangles.push([poly[0], poly[k], poly[k + 1]]);
                            }
                            if triangles.len() > MAX_TRIANGLES {
                                bail!("too large: more than {} million triangles", MAX_TRIANGLES / 1_000_000);
                            }
                        }
                    }
                }
            }
            if el.name == "vertex" {
                positions.push(p);
            }
        }
        // Elements after the faces (edges, materials) are not needed.
        if el.name == "face" {
            break;
        }
    }
    let mut b = Builder::default();
    b.add(&positions, triangles, Mat4::IDENTITY, DEFAULT_COLOR)?;
    let name = if reader.format == PlyFormat::Ascii { "PLY (ASCII)".into() } else { gettext("PLY (binary)") };
    Ok(b.finish(name, Up::Z, None, Vec::new()))
}

// ---------------------------------------------------------------------------------------
// 3MF: a ZIP (OPC package) with XML models. Supports components and the production
// extension (objects in separate .model files, as Bambu Studio and OrcaSlicer write them).

#[derive(Default)]
struct ModelFile {
    unit: Option<String>,
    objects: HashMap<u32, Object3mf>,
    build: Vec<Component>,
    /// (property group id, index) → colour, from basematerials and colorgroup.
    colors: HashMap<(u32, u32), [f32; 4]>,
    metadata: Vec<(String, String)>,
}

#[derive(Default)]
struct Object3mf {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    components: Vec<Component>,
    /// pid / pindex of the object (its default colour).
    color_ref: Option<(u32, u32)>,
}

struct Component {
    object: u32,
    /// Normalized path of another .model file (production extension), or None.
    path: Option<String>,
    matrix: Mat4,
}

fn load_3mf(path: &Path) -> anyhow::Result<Model> {
    let files = libarchive::read_files(
        path,
        |p| p.to_ascii_lowercase().ends_with(".model") || p == "_rels/.rels",
        MAX_3MF_BYTES,
    )
    .context("not a valid 3MF file")?;

    let root = files
        .get("_rels/.rels")
        .and_then(|rels| root_model_from_rels(rels))
        .unwrap_or_else(|| "3D/3dmodel.model".into());
    let mut parsed: HashMap<String, ModelFile> = HashMap::new();
    for (name, data) in &files {
        if name.to_ascii_lowercase().ends_with(".model") {
            parsed.insert(name.clone(), parse_model_file(data).with_context(|| name.clone())?);
        }
    }
    let root_file = parsed.get(&root).ok_or_else(|| anyhow!("{root} is missing from the 3MF package"))?;

    let mut b = Builder::default();
    for item in &root_file.build {
        let file = item.path.clone().unwrap_or_else(|| root.clone());
        instantiate(&parsed, &file, item.object, item.matrix, None, &mut b, 0)?;
    }
    let items = root_file.build.len();

    let mm = match root_file.unit.as_deref().unwrap_or("millimeter") {
        "micron" => 0.001,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => 1.0,
    };
    let mut extra = Vec::new();
    for (key, label) in [
        ("Title", gettext("Title")),
        // Translators: who designed the 3D model.
        ("Designer", gettext("Designer")),
        ("Description", gettext("Description")),
        ("Copyright", gettext("Copyright")),
        ("LicenseTerms", gettext("Licence")),
        ("Application", gettext("Created with")),
        ("CreationDate", gettext("Created")),
    ] {
        if let Some((_, v)) = root_file.metadata.iter().find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty()) {
            extra.push((label.clone(), v.trim().to_string()));
        }
    }
    // Translators: the objects placed on the build plate of a 3D printer.
    extra.push((gettext("Items on the plate"), items.to_string()));
    let mut model = b.finish("3MF".into(), Up::Z, Some(mm), extra);
    model.objects = items.max(1);
    Ok(model)
}

fn instantiate(
    files: &HashMap<String, ModelFile>,
    file: &str,
    id: u32,
    matrix: Mat4,
    inherited: Option<[f32; 4]>,
    b: &mut Builder,
    depth: usize,
) -> anyhow::Result<()> {
    if depth > 16 {
        bail!("3MF components nested too deeply");
    }
    let mf = files.get(file).ok_or_else(|| anyhow!("{file} is missing from the 3MF package"))?;
    let Some(obj) = mf.objects.get(&id) else { return Ok(()) };
    let color = obj.color_ref.and_then(|r| mf.colors.get(&r).copied()).or(inherited);
    if !obj.triangles.is_empty() {
        b.add(&obj.vertices, obj.triangles.iter().copied(), matrix, color.unwrap_or(DEFAULT_COLOR))?;
    }
    for c in &obj.components {
        let target = c.path.as_deref().unwrap_or(file);
        instantiate(files, target, c.object, matrix * c.matrix, color, b, depth + 1)?;
    }
    Ok(())
}

fn root_model_from_rels(data: &[u8]) -> Option<String> {
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Empty(e) | Event::Start(e) if e.local_name().as_ref() == "Relationship" => {
                let ty = attr(&e, "Type").unwrap_or_default();
                if ty.ends_with("/3dmodel") {
                    return attr(&e, "Target").and_then(|t| package_path(&t));
                }
            }
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// Paths inside an OPC package are absolute ("/3D/Objects/a.model"): make them relative.
fn package_path(p: &str) -> Option<String> {
    libarchive::normalize(p.trim_start_matches('/'))
}

fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
}

fn num_attr<T: std::str::FromStr>(e: &BytesStart, name: &str) -> Option<T> {
    // Fast path for the millions of vertex attributes: no unescaping needed for numbers.
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| a.value.trim().parse().ok())
}

/// "m00 m01 m02 m10 m11 m12 m20 m21 m22 m30 m31 m32" (row vectors) → column-major Mat4.
fn parse_transform(s: &str) -> Option<Mat4> {
    let v: Vec<f32> = s.split_whitespace().map(|x| x.parse().ok()).collect::<Option<_>>()?;
    if v.len() != 12 {
        return None;
    }
    Some(Mat4::from_cols_array(&[
        v[0], v[1], v[2], 0.0, v[3], v[4], v[5], 0.0, v[6], v[7], v[8], 0.0, v[9], v[10], v[11], 1.0,
    ]))
}

fn parse_color(s: &str) -> Option<[f32; 4]> {
    let hex = s.trim().strip_prefix('#')?;
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok().map(|v| v as f32 / 255.0);
    match hex.len() {
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 1.0]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

fn component(e: &BytesStart) -> Option<Component> {
    Some(Component {
        object: num_attr(e, "objectid")?,
        path: attr(e, "path").and_then(|p| package_path(&p)),
        matrix: attr(e, "transform").and_then(|t| parse_transform(&t)).unwrap_or(Mat4::IDENTITY),
    })
}

fn parse_model_file(data: &[u8]) -> anyhow::Result<ModelFile> {
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut buf = Vec::new();
    let mut mf = ModelFile::default();
    let mut current: Option<(u32, Object3mf)> = None;
    // Colour group being read: (id, next index).
    let mut group: Option<(u32, u32)> = None;
    let mut meta_name: Option<String> = None;
    loop {
        let event = reader.read_event_into(&mut buf).map_err(|e| anyhow!("XML error: {e}"))?;
        let (e, empty) = match &event {
            Event::Start(e) => (Some(e.clone()), false),
            Event::Empty(e) => (Some(e.clone()), true),
            _ => (None, false),
        };
        if let Some(e) = e {
            match e.local_name().as_ref() {
                "model" => mf.unit = attr(&e, "unit"),
                "vertex" => {
                    if let Some((_, obj)) = current.as_mut() {
                        let (x, y, z) = (num_attr(&e, "x"), num_attr(&e, "y"), num_attr(&e, "z"));
                        obj.vertices.push([x.unwrap_or(0.0), y.unwrap_or(0.0), z.unwrap_or(0.0)]);
                    }
                }
                "triangle" => {
                    if let Some((_, obj)) = current.as_mut() {
                        if let (Some(a), Some(b), Some(c)) = (num_attr(&e, "v1"), num_attr(&e, "v2"), num_attr(&e, "v3")) {
                            obj.triangles.push([a, b, c]);
                        }
                    }
                }
                "object" => {
                    let id = num_attr(&e, "id").unwrap_or(0);
                    let color_ref = num_attr(&e, "pid").map(|pid| (pid, num_attr(&e, "pindex").unwrap_or(0)));
                    let obj = Object3mf { color_ref, ..Default::default() };
                    if empty {
                        mf.objects.insert(id, obj);
                    } else {
                        current = Some((id, obj));
                    }
                }
                "component" => {
                    if let (Some((_, obj)), Some(c)) = (current.as_mut(), component(&e)) {
                        obj.components.push(c);
                    }
                }
                "item" => {
                    if let Some(c) = component(&e) {
                        mf.build.push(c);
                    }
                }
                "basematerials" | "colorgroup" => group = num_attr(&e, "id").map(|id| (id, 0)),
                "base" | "color" => {
                    if let Some((id, index)) = group.as_mut() {
                        let value = attr(&e, "displaycolor").or_else(|| attr(&e, "color"));
                        if let Some(color) = value.and_then(|v| parse_color(&v)) {
                            mf.colors.insert((*id, *index), color);
                        }
                        *index += 1;
                    }
                }
                "metadata" if !empty => meta_name = attr(&e, "name"),
                _ => {}
            }
        }
        match &event {
            Event::Text(t) => {
                if let Some(name) = meta_name.take() {
                    let value = t.xml10_content().into_owned();
                    mf.metadata.push((name, value));
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                "object" => {
                    if let Some((id, obj)) = current.take() {
                        mf.objects.insert(id, obj);
                    }
                }
                "basematerials" | "colorgroup" => group = None,
                "metadata" => meta_name = None,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(mf)
}

// ---------------------------------------------------------------------------------------
// Statistics

fn stats(positions: &[[f32; 3]], indices: &[u32]) -> Stats {
    let mut s = Stats { min: [f64::MAX; 3], max: [f64::MIN; 3], triangles: indices.len() / 3, ..Default::default() };
    for &i in indices {
        let p = positions[i as usize];
        for a in 0..3 {
            s.min[a] = s.min[a].min(p[a] as f64);
            s.max[a] = s.max[a].max(p[a] as f64);
        }
    }
    let (mut volume, mut area) = (0.0f64, 0.0f64);
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| {
            let p = positions[i as usize];
            glam::DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64)
        });
        volume += a.dot(b.cross(c)) / 6.0;
        area += (b - a).cross(c - a).length() / 2.0;
    }
    s.volume = volume.abs();
    s.area = area;

    // Weld identical positions (OBJ/glTF split vertices at seams), then count how many
    // triangles use each edge: 1 = hole, more than 2 = non-manifold.
    let mut weld: HashMap<[u32; 3], u32> = HashMap::with_capacity(positions.len());
    let ids: Vec<u32> = positions
        .iter()
        .map(|p| {
            let key = p.map(|v| (v + 0.0).to_bits()); // +0.0 folds -0.0 into 0.0
            let next = weld.len() as u32;
            *weld.entry(key).or_insert(next)
        })
        .collect();
    s.vertices = weld.len();
    if s.triangles <= MAX_CHECKED_TRIANGLES {
        let mut edges: HashMap<u64, u32> = HashMap::with_capacity(indices.len());
        for t in indices.as_chunks::<3>().0 {
            let v = [ids[t[0] as usize], ids[t[1] as usize], ids[t[2] as usize]];
            if v[0] == v[1] || v[1] == v[2] || v[0] == v[2] {
                continue; // degenerate
            }
            for (a, b) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
                let key = ((a.min(b) as u64) << 32) | a.max(b) as u64;
                *edges.entry(key).or_insert(0) += 1;
            }
        }
        s.open_edges = edges.values().filter(|&&n| n == 1).count();
        s.nonmanifold_edges = edges.values().filter(|&&n| n > 2).count();
        s.checked = true;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit cube, 12 triangles, outward normals.
    fn cube() -> (Vec<[f32; 3]>, Vec<u32>) {
        let p = vec![
            [0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.],
            [0., 0., 1.], [1., 0., 1.], [1., 1., 1.], [0., 1., 1.],
        ];
        let i = vec![
            0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4,
            1, 2, 6, 1, 6, 5, 2, 3, 7, 2, 7, 6, 3, 0, 4, 3, 4, 7,
        ];
        (p, i)
    }

    #[test]
    fn cube_stats() {
        let (p, i) = cube();
        let s = stats(&p, &i);
        assert_eq!(s.triangles, 12);
        assert!((s.volume - 1.0).abs() < 1e-9);
        assert!((s.area - 6.0).abs() < 1e-9);
        assert!(s.closed());
        // Remove one triangle: two edges become open.
        let s = stats(&p, &i[3..]);
        assert!(!s.closed());
        assert_eq!(s.open_edges, 3);
    }

    #[test]
    fn transform_3mf_translation() {
        let m = parse_transform("1 0 0 0 1 0 0 0 1 10 20 30").unwrap();
        assert_eq!(m.transform_point3(Vec3::new(1.0, 2.0, 3.0)), Vec3::new(11.0, 22.0, 33.0));
        // Rows are the images of the axes: x → y.
        let m = parse_transform("0 1 0 -1 0 0 0 0 1 0 0 0").unwrap();
        assert_eq!(m.transform_point3(Vec3::X), Vec3::Y);
    }

    #[test]
    fn package_paths_are_relative() {
        assert_eq!(package_path("/3D/Objects/object_1.model").as_deref(), Some("3D/Objects/object_1.model"));
        assert_eq!(package_path("/3D/../../etc/passwd"), None);
    }

    #[test]
    fn base64_and_colors() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(parse_color("#FF0000"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(percent_decode("my%20mesh.bin"), "my mesh.bin");
    }

    #[test]
    fn ply_ascii_and_binary() {
        let dir = std::env::temp_dir().join(format!("sbircia-ply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ascii = dir.join("a.ply");
        std::fs::write(&ascii, "ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3\n").unwrap();
        let m = load(&ascii, "ply").unwrap();
        assert_eq!(m.stats.triangles, 2);
        assert!((m.stats.area - 1.0).abs() < 1e-6);

        let mut bin = b"ply\nformat binary_little_endian 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar uint vertex_indices\nend_header\n".to_vec();
        for v in [[0f32, 0., 0.], [2., 0., 0.], [0., 2., 0.]] {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        bin.push(3);
        for i in [0u32, 1, 2] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let binary = dir.join("b.ply");
        std::fs::write(&binary, bin).unwrap();
        let m = load(&binary, "ply").unwrap();
        assert_eq!(m.stats.triangles, 1);
        assert!((m.stats.area - 2.0).abs() < 1e-6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn model_file_with_components() {
        let xml = br##"<?xml version="1.0"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
 <metadata name="Application">TestSlicer 1.0</metadata>
 <resources>
  <basematerials id="5"><base name="red" displaycolor="#FF0000"/></basematerials>
  <object id="1" type="model" pid="5" pindex="0"><mesh>
   <vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices>
   <triangles><triangle v1="0" v2="1" v3="2"/></triangles>
  </mesh></object>
  <object id="2" type="model"><components><component objectid="1" transform="1 0 0 0 1 0 0 0 1 5 0 0"/></components></object>
 </resources>
 <build><item objectid="2"/></build>
</model>"##;
        let mf = parse_model_file(xml).unwrap();
        assert_eq!(mf.unit.as_deref(), Some("millimeter"));
        assert_eq!(mf.objects[&1].triangles.len(), 1);
        assert_eq!(mf.objects[&2].components.len(), 1);
        assert_eq!(mf.colors[&(5, 0)], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(mf.metadata[0], ("Application".to_string(), "TestSlicer 1.0".to_string()));

        let mut files = HashMap::new();
        files.insert("3D/3dmodel.model".to_string(), mf);
        let mut b = Builder::default();
        instantiate(&files, "3D/3dmodel.model", 2, Mat4::IDENTITY, None, &mut b, 0).unwrap();
        assert_eq!(b.positions[1], [6.0, 0.0, 0.0]);
        assert_eq!(b.parts[0].color, [1.0, 0.0, 0.0, 1.0]);
    }
}
