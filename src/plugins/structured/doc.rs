//! The parsed document: a flat arena of nodes, built once in a worker thread.
//!
//! Memory is the point. Every node is 24 bytes; keys and scalar values live in one shared
//! string (`text`); the children of a container are a contiguous slice of `children`.
//! A 50 MB JSON file with a million values takes about 24 MB of nodes plus its text, and no
//! GTK object exists for a node until its row scrolls into view (see `mod.rs`).

use std::fmt::Write as _;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Object,
    Array,
    /// An XML element with attributes or children.
    Element,
    String,
    Number,
    Bool,
    Null,
    /// TOML date/time, YAML timestamp.
    Date,
    /// XML character data mixed with elements.
    Text,
}

impl Kind {
    pub fn is_container(self) -> bool {
        matches!(self, Kind::Object | Kind::Array | Kind::Element)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyKind {
    /// The root, a YAML document, XML text.
    None,
    /// Object key, XML element name.
    Name,
    /// Array position (stored in `key.0`).
    Index,
    /// XML attribute.
    Attr,
}

/// A slice of `Doc::text` (offset, length), or for containers a slice of `Doc::children`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Span(pub u32, pub u32);

#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub kind: Kind,
    pub key_kind: KeyKind,
    pub parent: u32,
    pub key: Span,
    pub value: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Yaml,
    Toml,
    Xml,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Yaml => "YAML",
            Format::Toml => "TOML",
            Format::Xml => "XML",
        }
    }
}

pub struct Doc {
    pub format: Format,
    pub nodes: Vec<Node>,
    pub children: Vec<u32>,
    pub text: String,
    /// The node shown at the top: its children are the first level of the tree.
    pub root: u32,
    /// ASCII-lowercased copy of `text`, built on the first search (same byte offsets).
    folded: OnceLock<String>,
}

pub const NO_PARENT: u32 = u32::MAX;

impl std::fmt::Debug for Doc {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Doc({:?}, {} nodes)", self.format, self.nodes.len())
    }
}

impl Doc {
    pub fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn str(&self, span: Span) -> &str {
        &self.text[span.0 as usize..(span.0 + span.1) as usize]
    }

    pub fn key(&self, id: u32) -> &str {
        let n = self.node(id);
        match n.key_kind {
            KeyKind::Name | KeyKind::Attr => self.str(n.key),
            KeyKind::None | KeyKind::Index => "",
        }
    }

    pub fn children_of(&self, id: u32) -> &[u32] {
        let n = self.node(id);
        if n.kind.is_container() {
            &self.children[n.value.0 as usize..(n.value.0 + n.value.1) as usize]
        } else {
            &[]
        }
    }

    pub fn child_count(&self, id: u32) -> u32 {
        let n = self.node(id);
        if n.kind.is_container() {
            n.value.1
        } else {
            0
        }
    }

    /// Scalar text (empty for containers).
    pub fn value(&self, id: u32) -> &str {
        let n = self.node(id);
        if n.kind.is_container() {
            ""
        } else {
            self.str(n.value)
        }
    }

    /// Values below the root (what the subtitle counts).
    pub fn value_count(&self) -> usize {
        self.nodes.len() - self.root as usize - 1
    }

    // ── paths ──

    /// `a.b[3].c` (JSON, YAML, TOML) or `/a/b[2]/@c` (XML).
    pub fn path(&self, id: u32) -> String {
        let mut chain = Vec::new();
        let mut cur = id;
        while cur != self.root && cur != NO_PARENT {
            chain.push(cur);
            cur = self.node(cur).parent;
        }
        chain.reverse();
        let mut out = String::new();
        if self.format == Format::Xml {
            for &id in &chain {
                let n = self.node(id);
                match n.key_kind {
                    KeyKind::Attr => {
                        let _ = write!(out, "/@{}", self.key(id));
                    }
                    KeyKind::Name => {
                        let name = self.key(id);
                        out.push('/');
                        out.push_str(name);
                        let (pos, total) = self.same_name_position(id);
                        if total > 1 {
                            let _ = write!(out, "[{pos}]");
                        }
                    }
                    _ => out.push_str("/text()"),
                }
            }
            if out.is_empty() {
                out.push('/');
            }
            return out;
        }
        for &id in &chain {
            let n = self.node(id);
            match n.key_kind {
                KeyKind::Index => {
                    let _ = write!(out, "[{}]", n.key.0);
                }
                KeyKind::Name | KeyKind::Attr => {
                    let key = self.key(id);
                    if is_identifier(key) {
                        if !out.is_empty() {
                            out.push('.');
                        }
                        out.push_str(key);
                    } else {
                        out.push('[');
                        write_json_string(&mut out, key);
                        out.push(']');
                    }
                }
                KeyKind::None => {}
            }
        }
        out
    }

    /// XPath position among the siblings with the same name: (1-based position, count).
    fn same_name_position(&self, id: u32) -> (usize, usize) {
        let parent = self.node(id).parent;
        if parent == NO_PARENT {
            return (1, 1);
        }
        let name = self.key(id);
        let (mut pos, mut total) = (0, 0);
        for &c in self.children_of(parent) {
            if self.node(c).key_kind == KeyKind::Name && self.key(c) == name {
                total += 1;
                if c <= id {
                    pos += 1;
                }
            }
        }
        (pos, total)
    }

    // ── JSON output (copy value, pretty text of a minified file) ──

    /// The subtree as pretty JSON. Stops (and returns `false`) once `out` passes `limit`.
    pub fn write_json(&self, id: u32, out: &mut String, limit: usize) -> bool {
        self.json_rec(id, out, 0, limit)
    }

    fn json_rec(&self, id: u32, out: &mut String, depth: usize, limit: usize) -> bool {
        if out.len() > limit {
            return false;
        }
        let n = self.node(id);
        match n.kind {
            Kind::Object | Kind::Element => {
                let children = self.children_of(id);
                if children.is_empty() {
                    out.push_str("{}");
                    return true;
                }
                out.push('{');
                for (i, &c) in children.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    indent(out, depth + 1);
                    let cn = self.node(c);
                    match cn.key_kind {
                        KeyKind::Attr => write_json_string(out, &format!("@{}", self.key(c))),
                        KeyKind::None => out.push_str("\"#text\""),
                        _ => write_json_string(out, self.key(c)),
                    }
                    out.push_str(": ");
                    if depth > 200 {
                        out.push_str("\"…\"");
                    } else if !self.json_rec(c, out, depth + 1, limit) {
                        return false;
                    }
                }
                out.push('\n');
                indent(out, depth);
                out.push('}');
            }
            Kind::Array => {
                let children = self.children_of(id);
                if children.is_empty() {
                    out.push_str("[]");
                    return true;
                }
                out.push('[');
                for (i, &c) in children.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    indent(out, depth + 1);
                    if depth > 200 {
                        out.push_str("\"…\"");
                    } else if !self.json_rec(c, out, depth + 1, limit) {
                        return false;
                    }
                }
                out.push('\n');
                indent(out, depth);
                out.push(']');
            }
            Kind::Number | Kind::Bool | Kind::Null => out.push_str(self.str(n.value)),
            Kind::String | Kind::Date | Kind::Text => write_json_string(out, self.str(n.value)),
        }
        true
    }

    /// What "copy value" puts on the clipboard.
    pub fn copy_text(&self, id: u32) -> String {
        if self.node(id).kind.is_container() {
            let mut out = String::new();
            self.write_json(id, &mut out, usize::MAX);
            out
        } else {
            self.value(id).to_string()
        }
    }

    // ── search ──

    /// Nodes whose key or scalar value contains `query` (ASCII case-insensitive), in
    /// document order, at most `max`. Returns the matches and whether there were more.
    pub fn search(&self, query: &str, max: usize) -> (Vec<u32>, bool) {
        let folded = self.folded.get_or_init(|| self.text.to_ascii_lowercase());
        let query = query.to_ascii_lowercase();
        let finder = query.as_bytes();
        let hit = |span: Span| {
            let s = &folded.as_bytes()[span.0 as usize..(span.0 + span.1) as usize];
            s.len() >= finder.len() && s.windows(finder.len()).any(|w| w == finder)
        };
        let mut found = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let id = i as u32;
            if id <= self.root {
                continue; // the root and the synthetic nodes above it
            }
            let key_hit = matches!(n.key_kind, KeyKind::Name | KeyKind::Attr) && hit(n.key);
            let value_hit = !n.kind.is_container() && hit(n.value);
            if key_hit || value_hit {
                if found.len() == max {
                    return (found, true);
                }
                found.push(id);
            }
        }
        (found, false)
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '-')
}

pub fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

// ───────────────────────────── builder ─────────────────────────────

/// Builds a `Doc` from a stream of begin / scalar / end calls (every parser drives one).
pub struct Builder {
    nodes: Vec<Node>,
    children: Vec<u32>,
    pub text: String,
    /// Open containers: (node, where its children start in `pending`).
    stack: Vec<(u32, usize)>,
    /// Children of the open containers, flattened.
    pending: Vec<u32>,
    /// Key for the next node inside an object.
    next_key: Option<(KeyKind, Span)>,
    /// Keys seen so far: an array of records repeats the same few keys, stored once.
    keys: std::collections::HashMap<Box<str>, Span, std::hash::BuildHasherDefault<FxHasher>>,
}

/// Keys longer than this, or past this many distinct ones, are not deduplicated.
const INTERN_MAX_LEN: usize = 64;
const INTERN_MAX_KEYS: usize = 1 << 16;

/// The rustc hasher: a multiply and a rotate per word. SipHash made key deduplication cost
/// a third of the parse time; nothing here needs protection from crafted collisions beyond
/// `INTERN_MAX_KEYS`.
#[derive(Default)]
struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x51_7c_c1_b7_27_22_0a_95;
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(*w)).wrapping_mul(K);
        }
        let mut tail = [0u8; 8];
        tail[..rest.len()].copy_from_slice(rest);
        self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(tail) ^ rest.len() as u64).wrapping_mul(K);
    }
    fn write_u8(&mut self, i: u8) {
        self.0 = (self.0.rotate_left(5) ^ i as u64).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

impl Builder {
    /// `nodes`: expected number of nodes (an upper bound avoids reallocating), `text`:
    /// expected bytes of keys and values.
    pub fn new(nodes: usize, text: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(nodes),
            children: Vec::with_capacity(nodes),
            text: String::with_capacity(text),
            stack: Vec::new(),
            pending: Vec::new(),
            next_key: None,
            keys: Default::default(),
        }
    }

    pub fn push_text(&mut self, s: &str) -> Span {
        let start = self.text.len() as u32;
        self.text.push_str(s);
        Span(start, s.len() as u32)
    }

    /// Text written with `write!` since `start`.
    pub fn span_from(&self, start: usize) -> Span {
        Span(start as u32, (self.text.len() - start) as u32)
    }

    pub fn set_key(&mut self, kind: KeyKind, s: &str) {
        let span = if s.len() > INTERN_MAX_LEN {
            self.push_text(s)
        } else if let Some(&span) = self.keys.get(s) {
            span
        } else {
            let span = self.push_text(s);
            if self.keys.len() < INTERN_MAX_KEYS {
                self.keys.insert(s.into(), span);
            }
            span
        };
        self.next_key = Some((kind, span));
    }

    fn add(&mut self, kind: Kind, value: Span) -> u32 {
        let id = self.nodes.len() as u32;
        let (parent, key_kind, key) = match self.stack.last() {
            Some(&(p, start)) => {
                let index = (self.pending.len() - start) as u32;
                if self.nodes[p as usize].kind == Kind::Array {
                    self.next_key = None;
                    (p, KeyKind::Index, Span(index, 0))
                } else {
                    let (k, s) = self.next_key.take().unwrap_or((KeyKind::None, Span::default()));
                    (p, k, s)
                }
            }
            None => (NO_PARENT, KeyKind::None, Span::default()),
        };
        self.nodes.push(Node { kind, key_kind, parent, key, value });
        if parent != NO_PARENT {
            self.pending.push(id);
        }
        id
    }

    pub fn scalar(&mut self, kind: Kind, s: &str) -> u32 {
        let span = self.push_text(s);
        self.add(kind, span)
    }

    pub fn scalar_span(&mut self, kind: Kind, span: Span) -> u32 {
        self.add(kind, span)
    }

    pub fn begin(&mut self, kind: Kind) -> u32 {
        let id = self.add(kind, Span::default());
        self.stack.push((id, self.pending.len()));
        id
    }

    /// Close the innermost container.
    pub fn end(&mut self) -> Option<u32> {
        let (id, start) = self.stack.pop()?;
        let first = self.children.len() as u32;
        let count = (self.pending.len() - start) as u32;
        self.children.extend(self.pending.drain(start..));
        self.nodes[id as usize].value = Span(first, count);
        Some(id)
    }

    /// Close the innermost container, which turned out to be a scalar (a TOML date, an XML
    /// element with only text). Its descendants, if any, are dropped: they are the nodes
    /// created after it (`value` may still point at their text).
    pub fn end_as_scalar(&mut self, kind: Kind, value: Span) -> Option<u32> {
        let (id, start) = self.stack.pop()?;
        self.pending.truncate(start);
        self.nodes.truncate(id as usize + 1);
        let n = &mut self.nodes[id as usize];
        n.kind = kind;
        n.value = value;
        Some(id)
    }

    /// The innermost open container and its children so far.
    pub fn open(&self) -> Option<(u32, &[u32])> {
        self.stack.last().map(|&(id, start)| (id, &self.pending[start..]))
    }

    pub fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn finish(mut self, format: Format, root: u32) -> Doc {
        while self.end().is_some() {}
        // Shrinking copies: only worth it when much is wasted.
        fn trim<T>(v: &mut Vec<T>) {
            if v.capacity() > v.len() + v.len() / 4 + 1024 {
                v.shrink_to_fit();
            }
        }
        trim(&mut self.nodes);
        trim(&mut self.children);
        if self.text.capacity() > self.text.len() + self.text.len() / 4 + 1024 {
            self.text.shrink_to_fit();
        }
        Doc { format, nodes: self.nodes, children: self.children, text: self.text, root, folded: OnceLock::new() }
    }
}
