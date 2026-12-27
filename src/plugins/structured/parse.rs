//! From text to `Doc`: every parser streams into a `Builder`, no intermediate value tree.

use crate::i18n::gettext_f;
use super::doc::{Builder, Doc, Format, Kind, KeyKind};
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use std::collections::HashMap;
use std::fmt::{self, Write as _};

/// A syntax error, with its position when the parser knows it (1-based line and column).
#[derive(Debug)]
pub struct SyntaxError {
    pub message: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match (self.line, self.column) {
            (Some(l), Some(c)) => f.write_str(&gettext_f("line {line}, column {column}: {message}", &[("line", &l.to_string()), ("column", &c.to_string()), ("message", &self.message)])),
            (Some(l), None) => f.write_str(&gettext_f("line {line}: {message}", &[("line", &l.to_string()), ("message", &self.message)])),
            _ => f.write_str(&self.message),
        }
    }
}

impl SyntaxError {
    fn at_offset(text: &str, offset: usize, message: String) -> Self {
        let offset = offset.min(text.len());
        let before = &text.as_bytes()[..offset];
        let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
        let line_start = before.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
        let column = String::from_utf8_lossy(&before[line_start..]).chars().count() + 1;
        Self { message, line: Some(line), column: Some(column) }
    }
}

pub fn parse(text: &str, format: Format) -> Result<Doc, SyntaxError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match format {
        Format::Json => json(text),
        Format::Toml => toml(text),
        Format::Yaml => yaml(text),
        Format::Xml => xml(text),
    }
}

// ───────────────────────────── serde (JSON, TOML) ─────────────────────────────

/// The TOML deserializer hands dates over as a map with this single key.
const TOML_DATETIME: &str = "$__toml_private_datetime";

struct Value<'a>(&'a mut Builder);

impl<'de> DeserializeSeed<'de> for Value<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl Value<'_> {
    fn number(self, v: impl fmt::Display) {
        let start = self.0.text.len();
        let _ = write!(self.0.text, "{v}");
        let span = self.0.span_from(start);
        self.0.scalar_span(Kind::Number, span);
    }
}

impl<'de> Visitor<'de> for Value<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("any value")
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<(), E> {
        self.0.scalar(Kind::Bool, if v { "true" } else { "false" });
        Ok(())
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<(), E> {
        self.number(v);
        Ok(())
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<(), E> {
        self.number(v);
        Ok(())
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<(), E> {
        if v.is_finite() && v.fract() == 0.0 && v.abs() < 1e16 {
            self.number(format_args!("{v:.1}"));
        } else {
            self.number(v);
        }
        Ok(())
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<(), E> {
        self.0.scalar(Kind::String, v);
        Ok(())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        self.0.scalar(Kind::Null, "null");
        Ok(())
    }
    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        self.visit_unit()
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let b = self.0;
        b.begin(Kind::Array);
        while seq.next_element_seed(Value(&mut *b))?.is_some() {}
        b.end();
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let b = self.0;
        b.begin(Kind::Object);
        let mut first = true;
        while let Some(is_datetime) = map.next_key_seed(Key(&mut *b))? {
            if is_datetime && first {
                let s: String = map.next_value()?;
                let span = b.push_text(&s);
                b.end_as_scalar(Kind::Date, span);
                return Ok(());
            }
            first = false;
            map.next_value_seed(Value(&mut *b))?;
        }
        b.end();
        Ok(())
    }
}

/// A map key: stored as the builder's next key. `true` for the TOML date marker.
struct Key<'a>(&'a mut Builder);

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = bool;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<bool, D::Error> {
        d.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for Key<'_> {
    type Value = bool;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a key")
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<bool, E> {
        if v == TOML_DATETIME {
            return Ok(true);
        }
        self.0.set_key(KeyKind::Name, v);
        Ok(false)
    }
}

fn json(text: &str) -> Result<Doc, SyntaxError> {
    let err = |e: serde_json::Error| SyntaxError {
        message: strip_position(&e.to_string()),
        line: (e.line() > 0).then_some(e.line()),
        column: (e.column() > 0).then_some(e.column()),
    };
    // Every value but the first follows a ',' or opens with '[' / '{' or follows one: an
    // upper bound of the node count, so the arena is allocated once.
    let nodes = text.bytes().filter(|&c| matches!(c, b',' | b'[' | b'{')).count() + 1;
    let mut b = Builder::new(nodes, text.len() / 2);
    let mut de = serde_json::Deserializer::from_str(text);
    Value(&mut b).deserialize(&mut de).map_err(err)?;
    de.end().map_err(err)?;
    Ok(b.finish(Format::Json, 0))
}

/// serde_json appends " at line L column C": we show the position ourselves.
fn strip_position(msg: &str) -> String {
    match msg.rfind(" at line ") {
        Some(i) => msg[..i].to_string(),
        None => msg.to_string(),
    }
}

fn toml(text: &str) -> Result<Doc, SyntaxError> {
    let mut b = Builder::new(text.len() / 24, text.len() / 2);
    Value(&mut b).deserialize(toml::Deserializer::new(text)).map_err(|e| {
        let message = e.message().trim().to_string();
        match e.span() {
            Some(span) => SyntaxError::at_offset(text, span.start, message),
            None => SyntaxError { message, line: None, column: None },
        }
    })?;
    Ok(b.finish(Format::Toml, 0))
}

// ───────────────────────────── YAML ─────────────────────────────

#[allow(clippy::while_let_on_iterator)] // see the main loop
fn yaml(text: &str) -> Result<Doc, SyntaxError> {
    use saphyr_parser::{Event, Parser, ScalarStyle};

    let mut b = Builder::new(text.len() / 24, text.len() / 2);
    // Documents are the children of a synthetic array; with one document, it is the root.
    b.begin(Kind::Array);
    // Open containers: (is a mapping, next event is a key).
    let mut frames: Vec<(bool, bool)> = Vec::new();
    let mut anchors: HashMap<usize, u32> = HashMap::new();
    let mut parser = Parser::new_from_str(text);

    let err = |e: saphyr_parser::ScanError| SyntaxError {
        message: e.info().to_string(),
        line: Some(e.marker().line()),
        column: Some(e.marker().col() + 1),
    };

    // Not a `for`: `flow_text` takes the parser for the events of a complex key.
    while let Some(event) = parser.next() {
        let (event, _) = event.map_err(err)?;
        let expecting_key = matches!(frames.last(), Some((true, true)));
        match event {
            Event::Scalar(value, style, anchor, tag) => {
                if expecting_key {
                    b.set_key(KeyKind::Name, &value);
                    frames.last_mut().unwrap().1 = false;
                    continue;
                }
                let plain = style == ScalarStyle::Plain && tag.as_ref().is_none_or(|t| !(t.handle == "tag:yaml.org,2002:" && t.suffix == "str"));
                let kind = if plain { resolve_plain(&value) } else { Kind::String };
                let id = if kind == Kind::Null && value.is_empty() { b.scalar(kind, "null") } else { b.scalar(kind, &value) };
                if anchor > 0 {
                    anchors.insert(anchor, id);
                }
                value_done(&mut frames);
            }
            Event::SequenceStart(anchor, _) | Event::MappingStart(anchor, _) => {
                let mapping = matches!(event, Event::MappingStart(..));
                if expecting_key {
                    let key = flow_text(&mut parser, mapping).map_err(err)?;
                    b.set_key(KeyKind::Name, &key);
                    frames.last_mut().unwrap().1 = false;
                    continue;
                }
                let id = b.begin(if mapping { Kind::Object } else { Kind::Array });
                if anchor > 0 {
                    anchors.insert(anchor, id);
                }
                frames.push((mapping, true));
            }
            Event::SequenceEnd | Event::MappingEnd => {
                b.end();
                frames.pop();
                value_done(&mut frames);
            }
            Event::Alias(anchor) => {
                if expecting_key {
                    b.set_key(KeyKind::Name, "*alias");
                    frames.last_mut().unwrap().1 = false;
                    continue;
                }
                // Share the target: same kind, same text or the same slice of children.
                match anchors.get(&anchor).map(|&t| *b.node(t)) {
                    Some(target) => {
                        b.scalar_span(target.kind, target.value);
                    }
                    None => {
                        b.scalar(Kind::Null, "null");
                    }
                }
                value_done(&mut frames);
            }
            Event::StreamStart | Event::StreamEnd | Event::DocumentStart(_) | Event::DocumentEnd | Event::Nothing => {}
        }
    }
    let docs = b.open().map(|(_, kids)| kids.to_vec()).unwrap_or_default();
    let root = if docs.len() == 1 { docs[0] } else { 0 };
    Ok(b.finish(Format::Yaml, root))
}

fn value_done(frames: &mut [(bool, bool)]) {
    if let Some((true, expect_key)) = frames.last_mut() {
        *expect_key = true;
    }
}

/// A complex key (a sequence or mapping used as a key): its content as flow text.
fn flow_text(parser: &mut saphyr_parser::Parser<'_, saphyr_parser::StrInput<'_>>, mapping: bool) -> Result<String, saphyr_parser::ScanError> {
    use saphyr_parser::Event;
    let mut out = String::from(if mapping { "{" } else { "[" });
    let mut depth = 1;
    let mut first = true;
    for event in parser.by_ref() {
        let (event, _) = event?;
        match event {
            Event::Scalar(v, ..) => {
                if !first {
                    out.push_str(", ");
                }
                out.push_str(&v);
                first = false;
            }
            Event::SequenceStart(..) | Event::MappingStart(..) => {
                if !first {
                    out.push_str(", ");
                }
                out.push(if matches!(event, Event::MappingStart(..)) { '{' } else { '[' });
                depth += 1;
                first = true;
            }
            Event::SequenceEnd | Event::MappingEnd => {
                out.push(if matches!(event, Event::MappingEnd) { '}' } else { ']' });
                depth -= 1;
                first = false;
                if depth == 0 {
                    break;
                }
            }
            Event::Alias(_) => out.push_str("*alias"),
            _ => {}
        }
    }
    Ok(out)
}

/// YAML 1.2 core schema for plain scalars, plus dates (common in configuration files).
fn resolve_plain(v: &str) -> Kind {
    match v {
        "" | "~" | "null" | "Null" | "NULL" => return Kind::Null,
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => return Kind::Bool,
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" | "-.inf" | "-.Inf" | "-.INF" | ".nan" | ".NaN" | ".NAN" => {
            return Kind::Number
        }
        _ => {}
    }
    let bytes = v.as_bytes();
    let digits = |s: &[u8], ok: fn(u8) -> bool| !s.is_empty() && s.iter().all(|&c| ok(c));
    if let Some(hex) = v.strip_prefix("0x") {
        if digits(hex.as_bytes(), |c| c.is_ascii_hexdigit()) {
            return Kind::Number;
        }
    }
    if let Some(oct) = v.strip_prefix("0o") {
        if digits(oct.as_bytes(), |c| (b'0'..=b'7').contains(&c)) {
            return Kind::Number;
        }
    }
    let unsigned = v.strip_prefix(['-', '+']).unwrap_or(v);
    if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && unsigned.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'-' | b'+'))
        && v.parse::<f64>().is_ok()
    {
        return Kind::Number;
    }
    // 2024-05-01, 2024-05-01T10:00:00Z, 2024-05-01 10:00:00
    if bytes.len() >= 10
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && (bytes.len() == 10 || matches!(bytes[10], b'T' | b't' | b' '))
    {
        return Kind::Date;
    }
    Kind::String
}

// ───────────────────────────── XML ─────────────────────────────

fn xml(text: &str) -> Result<Doc, SyntaxError> {
    use quick_xml::events::Event;

    let mut b = Builder::new(text.len() / 24, text.len() / 2);
    b.begin(Kind::Element); // the document
    let mut reader = quick_xml::Reader::from_str(text);
    let mut chars = String::new();
    let mut elements = 0usize;

    let fail = |reader: &quick_xml::Reader<&[u8]>, message: String| SyntaxError::at_offset(text, reader.error_position() as usize, message);

    loop {
        let event = reader.read_event().map_err(|e| fail(&reader, e.to_string()))?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                flush_chars(&mut b, &mut chars);
                elements += 1;
                b.set_key(KeyKind::Name, e.name().as_ref());
                b.begin(Kind::Element);
                for attr in e.attributes() {
                    let attr = attr.map_err(|err| fail(&reader, err.to_string()))?;
                    let value = attr
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|err| fail(&reader, err.to_string()))?;
                    b.set_key(KeyKind::Attr, attr.key.as_ref());
                    b.scalar(Kind::String, &value);
                }
                if empty {
                    finish_element(&mut b);
                }
            }
            Event::End(_) => {
                flush_chars(&mut b, &mut chars);
                if b.depth() > 1 {
                    finish_element(&mut b);
                }
            }
            Event::Text(t) => chars.push_str(&t.xml10_content()),
            Event::CData(t) => chars.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => match r.resolve_char_ref() {
                Ok(Some(c)) => chars.push(c),
                _ => match r.as_ref() {
                    "amp" => chars.push('&'),
                    "lt" => chars.push('<'),
                    "gt" => chars.push('>'),
                    "quot" => chars.push('"'),
                    "apos" => chars.push('\''),
                    other => {
                        chars.push('&');
                        chars.push_str(other);
                        chars.push(';');
                    }
                },
            },
            Event::Eof => break,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
    if b.depth() > 1 {
        return Err(SyntaxError::at_offset(text, text.len(), "unclosed element at the end of the file".into()));
    }
    if elements == 0 {
        return Err(SyntaxError { message: "no XML element".into(), line: None, column: None });
    }
    Ok(b.finish(Format::Xml, 0))
}

/// Text between tags: one node per run, whitespace-only runs dropped.
fn flush_chars(b: &mut Builder, chars: &mut String) {
    let t = chars.trim();
    if !t.is_empty() && b.depth() > 1 {
        b.scalar(Kind::Text, t);
    }
    chars.clear();
}

/// Close an element. One with only text and no attributes becomes a plain string.
fn finish_element(b: &mut Builder) {
    let collapse = match b.open() {
        Some((_, [only])) if b.node(*only).kind == Kind::Text => Some(b.node(*only).value),
        _ => None,
    };
    match collapse {
        Some(span) => {
            b.end_as_scalar(Kind::String, span);
        }
        None => {
            b.end();
        }
    }
}
