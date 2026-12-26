//! Plugins: e-books (`epub`, `mobi`) and comics (`comics`: CBZ, CBR, CB7, CBT).
//!
//! EPUB and comics are archives read with the `archive` plugin's libarchive wrapper; MOBI is a
//! Palm database read directly. This module holds what they share: natural sorting, a small
//! XML tree, HTML to plain text, the info popover.

mod comics;
mod epub;
mod mobi;

pub use comics::ComicsPlugin;
pub use epub::EpubPlugin;
pub use mobi::MobiPlugin;

use adw::prelude::*;
use std::cmp::Ordering;

/// Bytes read from a book or comic in one pass (zip bombs).
const MAX_READ: u64 = 256 * 1024 * 1024;

const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "avif", "bmp", "tif", "tiff", "jxl"];

fn is_image_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.starts_with('.') || path.starts_with("__MACOSX/") || path.contains("/__MACOSX/") {
        return false;
    }
    name.rsplit_once('.').is_some_and(|(_, ext)| IMAGE_EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext)))
}

/// "page2" < "page10", case-insensitive; numbers compared by value.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (si, sj) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let (na, nb) = (trim_zeros(&a[si..i]), trim_zeros(&b[sj..j]));
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)).then_with(|| (i - si).cmp(&(j - sj)));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = a[i].to_ascii_lowercase().cmp(&b[j].to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

fn trim_zeros(s: &[u8]) -> &[u8] {
    let n = s.iter().take_while(|&&c| c == b'0').count();
    &s[n.min(s.len().saturating_sub(1))..]
}

// ───────────────────────────── XML ─────────────────────────────

/// A small XML tree for the little files of an EPUB (container, OPF, NCX, nav) and
/// ComicInfo.xml. Names are local (no prefix); text is unescaped.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
    /// All the text directly inside this element.
    text: String,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Depth-first search.
    fn find(&self, pred: &dyn Fn(&Element) -> bool) -> Option<&Element> {
        if pred(self) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(pred))
    }

    /// Text of this element and all its descendants, whitespace collapsed.
    fn deep_text(&self) -> String {
        fn walk(e: &Element, out: &mut String) {
            out.push_str(&e.text);
            out.push(' ');
            for c in &e.children {
                walk(c, out);
            }
        }
        let mut raw = String::new();
        walk(self, &mut raw);
        collapse_spaces(&raw)
    }

    fn trimmed_text(&self) -> Option<String> {
        let t = collapse_spaces(&self.text);
        (!t.is_empty()).then_some(t)
    }
}

/// Parse a whole document; the root element is returned. Lenient: end tags are not
/// checked, a syntax error ends the document where it happened.
fn parse_xml(text: &str) -> Option<Element> {
    use quick_xml::events::{BytesStart, Event};

    fn local(name: &[u8]) -> String {
        let s = String::from_utf8_lossy(name);
        match s.rsplit_once(':') {
            Some((_, l)) => l.to_string(),
            None => s.into_owned(),
        }
    }
    fn element(e: &BytesStart) -> Element {
        let attrs = e
            .attributes()
            .flatten()
            .map(|a| {
                let v = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).map(|v| v.into_owned()).unwrap_or_default();
                (local(a.key.as_ref().as_bytes()), v)
            })
            .collect();
        Element { name: local(e.name().as_ref().as_bytes()), attrs, ..Default::default() }
    }

    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().check_end_names = false;
    let mut stack: Vec<Element> = vec![Element::default()];
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(e) => stack.push(element(&e)),
            Event::Empty(e) => {
                let el = element(&e);
                stack.last_mut()?.children.push(el);
            }
            Event::End(_) => {
                if stack.len() > 1 {
                    let el = stack.pop()?;
                    stack.last_mut()?.children.push(el);
                }
            }
            Event::Text(t) => stack.last_mut()?.text.push_str(&t.xml10_content()),
            Event::CData(t) => stack.last_mut()?.text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                let c = match r.resolve_char_ref() {
                    Ok(Some(c)) => Some(c),
                    _ => entity(r.as_ref()),
                };
                if let Some(c) = c {
                    stack.last_mut()?.text.push(c);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    while stack.len() > 1 {
        let el = stack.pop()?;
        stack.last_mut()?.children.push(el);
    }
    stack.pop()?.children.into_iter().next()
}

/// XML's five entities and the HTML ones that show up in books.
fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "shy" => '\u{ad}',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "deg" => '°',
        "times" => '×',
        "agrave" => 'à',
        "aacute" => 'á',
        "egrave" => 'è',
        "eacute" => 'é',
        "igrave" => 'ì',
        "iacute" => 'í',
        "ograve" => 'ò',
        "oacute" => 'ó',
        "ugrave" => 'ù',
        "uacute" => 'ú',
        "Agrave" => 'À',
        "Egrave" => 'È',
        "Eacute" => 'É',
        "ccedil" => 'ç',
        "ntilde" => 'ñ',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "szlig" => 'ß',
        "euro" => '€',
        _ => return None,
    })
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// HTML (a chapter, a description with markup) to plain text: paragraphs separated by a
/// blank line. A tolerant scanner, not a parser: books are often not well-formed.
pub(crate) fn html_to_text(html: &str, max_chars: usize) -> String {
    const BLOCKS: &[&str] = &["p", "div", "br", "li", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "tr", "section", "hr", "dd", "dt", "pre"];
    const HIDDEN: &[&str] = &["head", "script", "style", "title", "svg"];

    let mut out = String::new();
    let mut chars = 0usize;
    let mut hidden: Option<String> = None;
    let mut pending_space = false;
    let mut rest = html;
    while !rest.is_empty() && chars < max_chars {
        if let Some(tag_body) = rest.strip_prefix('<') {
            let end = tag_body.find('>').map_or(tag_body.len(), |e| e + 1);
            let tag = &tag_body[..end.saturating_sub(1).min(tag_body.len())];
            rest = &tag_body[end.min(tag_body.len())..];
            if tag.starts_with('!') || tag.starts_with('?') {
                continue;
            }
            let closing = tag.starts_with('/');
            let name: String = tag
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == ':')
                .collect::<String>()
                .to_ascii_lowercase();
            let name = name.rsplit(':').next().unwrap_or("").to_string();
            if let Some(h) = &hidden {
                if closing && *h == name {
                    hidden = None;
                }
                continue;
            }
            if !closing && HIDDEN.contains(&name.as_str()) && !tag.ends_with('/') {
                hidden = Some(name);
                continue;
            }
            if BLOCKS.contains(&name.as_str()) {
                let t = out.trim_end_matches([' ', '\u{a0}']).len();
                out.truncate(t);
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push_str(if name == "br" { "\n" } else { "\n\n" });
                }
                pending_space = false;
            }
            continue;
        }
        let next = rest.find('<').unwrap_or(rest.len());
        let text = &rest[..next];
        rest = &rest[next..];
        if hidden.is_some() {
            continue;
        }
        let mut t = text;
        while !t.is_empty() && chars < max_chars {
            let c = t.chars().next().unwrap();
            let mut consumed = c.len_utf8();
            let ch = if c == '&' {
                match t[1..].find(';').filter(|&e| e < 12) {
                    Some(e) => {
                        let name = &t[1..1 + e];
                        consumed = e + 2;
                        if let Some(num) = name.strip_prefix('#') {
                            let v = match num.strip_prefix(['x', 'X']) {
                                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                                None => num.parse().ok(),
                            };
                            v.and_then(char::from_u32).unwrap_or('\u{fffd}')
                        } else {
                            entity(name).unwrap_or(' ')
                        }
                    }
                    None => '&',
                }
            } else {
                c
            };
            t = &t[consumed..];
            if ch.is_whitespace() && ch != '\u{a0}' {
                pending_space = true;
                continue;
            }
            if pending_space && !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch);
            chars += 1;
        }
    }
    let mut out = out.trim().to_string();
    if chars >= max_chars {
        out.push('…');
    }
    out
}

// ───────────────────────────── UI helpers ─────────────────────────────

fn add_row(grid: &gtk::Grid, label: &str, value: &str) {
    let mut row = 0;
    while grid.child_at(0, row).is_some() {
        row += 1;
    }
    let key = gtk::Label::builder().label(label).xalign(1.0).yalign(0.0).build();
    key.add_css_class("dim-label");
    let val = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(48)
        .build();
    grid.attach(&key, 0, row, 1, 1);
    grid.attach(&val, 1, row, 1, 1);
}

/// The ⓘ button of the header bar, with one row per (label, value).
fn info_button(rows: &[(&str, String)], tooltip: &str) -> gtk::MenuButton {
    let grid = gtk::Grid::builder().row_spacing(4).column_spacing(12).margin_top(6).margin_bottom(6).margin_start(6).margin_end(6).build();
    for (label, value) in rows {
        add_row(&grid, label, value);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(520)
        .child(&grid)
        .build();
    let popover = gtk::Popover::builder().child(&scroll).build();
    gtk::MenuButton::builder().icon_name("help-about-symbolic").tooltip_text(tooltip).popover(&popover).build()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Italian name of a language code ("it", "en-US"); the code itself if unknown.
fn language_name(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase();
    let name = match base.as_str() {
        "it" | "ita" => "italiano",
        "en" | "eng" => "inglese",
        "fr" | "fre" | "fra" => "francese",
        "de" | "ger" | "deu" => "tedesco",
        "es" | "spa" => "spagnolo",
        "pt" | "por" => "portoghese",
        "nl" | "dut" | "nld" => "olandese",
        "ru" | "rus" => "russo",
        "ja" | "jpn" => "giapponese",
        "zh" | "chi" | "zho" => "cinese",
        "ko" | "kor" => "coreano",
        "pl" | "pol" => "polacco",
        "sv" | "swe" => "svedese",
        "la" | "lat" => "latino",
        "el" | "gre" | "ell" => "greco",
        "ar" | "ara" => "arabo",
        _ => return code.to_string(),
    };
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["p10.jpg", "p2.jpg", "P1.jpg", "p02b.jpg", "cover.jpg", "p002.jpg"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["cover.jpg", "P1.jpg", "p2.jpg", "p02b.jpg", "p002.jpg", "p10.jpg"]);
        assert!(is_image_path("a/b/001.JPG"));
        assert!(!is_image_path("__MACOSX/a/._001.jpg"));
        assert!(!is_image_path("ComicInfo.xml"));
    }

    #[test]
    fn html_text() {
        let html = "<html><head><title>x</title><style>p{}</style></head><body><h1>Capitolo&nbsp;1</h1>\
                    <p>Era una notte <i>buia</i>\n e tempestosa&hellip;</p><p>Poi&#8212;fine.<br/>Riga</p></body></html>";
        assert_eq!(html_to_text(html, 1000), "Capitolo\u{a0}1\n\nEra una notte buia e tempestosa…\n\nPoi—fine.\nRiga");
        assert_eq!(html_to_text("<p>abcdef</p>", 3), "abc…");
    }

    #[test]
    fn xml_tree() {
        let root = parse_xml("<?xml version='1.0'?><a xmlns:dc='x'><dc:title id='t'>Il &amp; nome</dc:title><b/></a>").unwrap();
        assert_eq!(root.name, "a");
        let t = root.child("title").unwrap();
        assert_eq!((t.attr("id"), t.text.as_str()), (Some("t"), "Il & nome"));
        assert!(root.child("b").is_some());
    }
}
