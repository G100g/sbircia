//! Markdown events (pulldown-cmark, GitHub flavour) into a `gtk::TextBuffer`: styles are text
//! tags; code blocks, tables, images and rules are child anchors that the view fills with
//! widgets.

use crate::i18n::gettext;
use gtk::prelude::*;
use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, MetadataBlockKind, Options, Parser, Tag, TagEnd};
use std::cell::RefCell;
use std::collections::HashMap;

/// Widgets put in the text; past them blocks are styled text (a widget each costs memory:
/// a highlighted code view is a whole text view).
const MAX_WIDGETS: usize = 150;

/// A widget to put in the text.
pub enum Block {
    Code { lang: Option<String>, text: String },
    /// Cells as Pango markup; the first `head` rows are the header.
    Table { align: Vec<Alignment>, rows: Vec<Vec<String>>, head: usize },
    /// `width`: from `<img width=…>`.
    Image { src: String, alt: String, width: Option<i32> },
    Rule,
}

pub struct Heading {
    pub level: usize,
    pub text: String,
    pub mark: gtk::TextMark,
}

pub struct Doc {
    pub headings: Vec<Heading>,
    /// Link tags and where they go.
    pub links: HashMap<gtk::TextTag, String>,
    /// Heading anchors (`#installation`) to their place.
    pub anchors: HashMap<String, gtk::TextMark>,
    pub blocks: Vec<(gtk::TextChildAnchor, Block)>,
    pub words: usize,
    /// Indent tags and their indent: the view adds its own margin when it centres the text
    /// (a tag's left margin replaces the view's, it does not add to it).
    pub indents: RefCell<Vec<(gtk::TextTag, i32)>>,
}

pub fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_GFM
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_SUPERSCRIPT
        | Options::ENABLE_SUBSCRIPT
        | Options::ENABLE_HEADING_ATTRIBUTES
}

/// Colours that read on light and dark backgrounds.
pub struct Palette {
    pub link: gtk::gdk::RGBA,
    pub dim: gtk::gdk::RGBA,
    pub code_bg: gtk::gdk::RGBA,
    pub alert: [gtk::gdk::RGBA; 5],
}

struct Table {
    align: Vec<Alignment>,
    rows: Vec<Vec<String>>,
    head: usize,
    cell: Option<String>,
}

struct Renderer<'a> {
    buf: &'a gtk::TextBuffer,
    palette: &'a Palette,
    doc: Doc,
    /// Inline styles in effect.
    inline: Vec<gtk::TextTag>,
    /// Ordered list counters (None: bullets), one per open list.
    lists: Vec<Option<u64>>,
    quotes: usize,
    /// Definition list definitions: indented, not styled like quotes.
    defs: usize,
    /// The next paragraph continues the current line (a footnote after its label).
    join: bool,
    html_start: Option<i32>,
    /// List item text not started yet: its bullet waits for a possible task box.
    bullet: Option<String>,
    /// The first paragraph of an item hangs its bullet out to the left.
    hang: bool,
    tight: Vec<bool>,
    heading: Option<(usize, usize, Option<String>)>,
    code: Option<(Option<String>, String)>,
    image: Option<(String, String)>,
    table: Option<Table>,
    metadata: Option<String>,
}

pub fn render(source: &str, buf: &gtk::TextBuffer, palette: &Palette) -> Doc {
    let mut r = Renderer {
        buf,
        palette,
        doc: Doc { headings: Vec::new(), links: HashMap::new(), anchors: HashMap::new(), blocks: Vec::new(), words: 0, indents: RefCell::default() },
        inline: Vec::new(),
        lists: Vec::new(),
        quotes: 0,
        defs: 0,
        join: false,
        html_start: None,
        bullet: None,
        hang: false,
        tight: Vec::new(),
        heading: None,
        code: None,
        image: None,
        table: None,
        metadata: None,
    };
    r.create_tags();
    for event in Parser::new_ext(source, options()) {
        r.event(event);
    }
    // No empty line at the end.
    let mut end = buf.end_iter();
    let mut before = end;
    if before.backward_char() && before.char() == '\n' {
        buf.delete(&mut before, &mut end);
    }
    r.doc
}

impl Renderer<'_> {
    fn create_tags(&self) {
        let table = self.buf.tag_table();
        let add = |tag: gtk::TextTag| {
            table.add(&tag);
        };
        let sizes = [2.0, 1.6, 1.3, 1.12, 1.0, 0.92];
        for (i, scale) in sizes.iter().enumerate() {
            add(gtk::TextTag::builder()
                .name(format!("h{}", i + 1))
                .scale(*scale)
                .weight(if i < 2 { 800 } else { 700 })
                .pixels_above_lines([22, 20, 16, 12, 10, 10][i])
                .pixels_below_lines([10, 8, 6, 4, 4, 4][i])
                .build());
        }
        add(gtk::TextTag::builder().name("p").pixels_below_lines(12).build());
        add(gtk::TextTag::builder().name("li").pixels_below_lines(4).build());
        add(gtk::TextTag::builder().name("li-loose").pixels_below_lines(10).build());
        add(gtk::TextTag::builder().name("block").pixels_below_lines(14).build());
        // Last of the spacings: it wins over "li" on the last item.
        add(gtk::TextTag::builder().name("list-end").pixels_below_lines(12).build());
        add(gtk::TextTag::builder().name("strong").weight(700).build());
        add(gtk::TextTag::builder().name("em").style(gtk::pango::Style::Italic).build());
        add(gtk::TextTag::builder().name("strike").strikethrough(true).build());
        add(gtk::TextTag::builder().name("sup").rise(4 * gtk::pango::SCALE).scale(0.75).build());
        add(gtk::TextTag::builder().name("sub").rise(-2 * gtk::pango::SCALE).scale(0.75).build());
        add(gtk::TextTag::builder().name("code").family("monospace").scale(0.92).background_rgba(&self.palette.code_bg).build());
        add(gtk::TextTag::builder().name("pre").family("monospace").scale(0.92).paragraph_background_rgba(&self.palette.code_bg).wrap_mode(gtk::WrapMode::None).build());
        add(gtk::TextTag::builder().name("dim").foreground_rgba(&self.palette.dim).build());
        add(gtk::TextTag::builder().name("small").scale(0.88).build());
        add(gtk::TextTag::builder().name("quote").foreground_rgba(&self.palette.dim).style(gtk::pango::Style::Italic).build());
        add(gtk::TextTag::builder().name("hang").indent(-18).build());
        add(gtk::TextTag::builder().name("term").weight(700).pixels_below_lines(2).build());
        for (i, name) in ["note", "tip", "important", "warning", "caution"].iter().enumerate() {
            add(gtk::TextTag::builder().name(format!("alert-{name}")).foreground_rgba(&self.palette.alert[i]).weight(700).build());
        }
    }

    fn tag(&self, name: &str) -> gtk::TextTag {
        self.buf.tag_table().lookup(name).unwrap_or_else(|| panic!("tag {name}"))
    }

    /// Left margin for the current quote and list depth (margins do not add up across tags).
    fn indent_tag(&self) -> Option<gtk::TextTag> {
        let (q, l, d) = (self.quotes, self.lists.len(), self.defs);
        if q == 0 && l == 0 && d == 0 {
            return None;
        }
        let name = format!("indent-{q}-{l}-{d}");
        let table = self.buf.tag_table();
        Some(table.lookup(&name).unwrap_or_else(|| {
            let indent = (q * 22 + l * 26 + d * 22) as i32;
            let tag = gtk::TextTag::builder().name(&name).left_margin(indent).build();
            table.add(&tag);
            self.doc.indents.borrow_mut().push((tag.clone(), indent));
            tag
        }))
    }

    fn insert(&mut self, text: &str, extra: &[&str]) {
        if text.is_empty() {
            return;
        }
        let mut tags: Vec<gtk::TextTag> = self.inline.clone();
        tags.extend(self.indent_tag());
        if self.quotes > 0 {
            tags.push(self.tag("quote"));
        }
        if self.hang {
            tags.push(self.tag("hang"));
        }
        for name in extra {
            tags.push(self.tag(name));
        }
        let refs: Vec<&gtk::TextTag> = tags.iter().collect();
        let mut end = self.buf.end_iter();
        self.buf.insert_with_tags(&mut end, text, &refs);
    }

    /// Text of the document: the bullet of a new list item goes first.
    fn text(&mut self, text: &str) {
        if let Some(b) = self.bullet.take() {
            self.insert(&b, &["dim"]);
        }
        self.doc.words += text.split_whitespace().count();
        self.insert(text, &[]);
    }

    fn last_char(&self) -> Option<char> {
        let mut end = self.buf.end_iter();
        end.backward_char().then(|| end.char())
    }

    fn newline(&mut self) {
        if self.last_char().is_some_and(|c| c != '\n') {
            self.insert("\n", &[]);
        }
    }

    fn block_start(&self) -> i32 {
        self.buf.end_iter().offset()
    }

    /// Spacing for the block from `start` to here.
    fn space(&self, start: i32, name: &str) {
        let from = self.buf.iter_at_offset(start);
        self.buf.apply_tag(&self.tag(name), &from, &self.buf.end_iter());
    }

    fn anchor(&mut self, block: Block, inline: bool) {
        if self.doc.blocks.len() >= MAX_WIDGETS {
            return self.as_text(block, inline);
        }
        if !inline {
            self.newline();
        }
        let start = self.block_start();
        let mut end = self.buf.end_iter();
        let anchor = self.buf.create_child_anchor(&mut end);
        if let Some(tag) = self.indent_tag() {
            self.buf.apply_tag(&tag, &self.buf.iter_at_offset(start), &self.buf.end_iter());
        }
        self.doc.blocks.push((anchor, block));
        if !inline {
            self.insert("\n", &[]);
            self.space(start, "block");
        }
    }

    /// A block past the widget budget, as text.
    fn as_text(&mut self, block: Block, inline: bool) {
        if !inline {
            self.newline();
        }
        let start = self.block_start();
        match block {
            Block::Code { text, .. } => self.insert(&text, &["pre"]),
            Block::Table { rows, .. } => {
                let plain = |m: &str| gtk::pango::parse_markup(m, '\0').map(|(_, t, _)| t.to_string()).unwrap_or_else(|_| m.to_string());
                let text = rows.iter().map(|r| r.iter().map(|c| plain(c)).collect::<Vec<_>>().join("  │  ")).collect::<Vec<_>>().join("\n");
                self.insert(&text, &["pre"]);
            }
            Block::Image { alt, .. } => {
                if !alt.trim().is_empty() {
                    self.insert(&format!("[{}]", alt.trim()), &["dim", "small"]);
                }
            }
            Block::Rule => self.insert("⸻", &["dim"]),
        }
        if !inline {
            self.insert("\n", &[]);
            self.space(start, "block");
        }
    }

    fn event(&mut self, event: Event) {
        // Inside a table, an image alt text, a code block or front matter, text goes there.
        if let Some(t) = &mut self.table {
            if let Some(cell) = &mut t.cell {
                match &event {
                    Event::Text(s) => return cell.push_str(&glib_escape(s)),
                    Event::Code(s) => return cell.push_str(&format!("<tt>{}</tt>", glib_escape(s))),
                    Event::Start(Tag::Strong) => return cell.push_str("<b>"),
                    Event::End(TagEnd::Strong) => return cell.push_str("</b>"),
                    Event::Start(Tag::Emphasis) => return cell.push_str("<i>"),
                    Event::End(TagEnd::Emphasis) => return cell.push_str("</i>"),
                    Event::Start(Tag::Strikethrough) => return cell.push_str("<s>"),
                    Event::End(TagEnd::Strikethrough) => return cell.push_str("</s>"),
                    Event::Start(Tag::Link { dest_url, .. }) => return cell.push_str(&format!("<a href=\"{}\">", glib_escape(dest_url))),
                    Event::End(TagEnd::Link) => return cell.push_str("</a>"),
                    Event::SoftBreak | Event::HardBreak => return cell.push(' '),
                    Event::InlineHtml(h) if h.trim().eq_ignore_ascii_case("<br>") || h.trim().eq_ignore_ascii_case("<br/>") => return cell.push('\n'),
                    _ => {}
                }
            }
        }
        if let Some((_, alt)) = &mut self.image {
            match &event {
                Event::Text(s) | Event::Code(s) => return alt.push_str(s),
                Event::End(TagEnd::Image) => {}
                _ => return,
            }
        }
        if let Some((_, text)) = &mut self.code {
            if let Event::Text(s) = &event {
                return text.push_str(s);
            }
        }
        if let Some(text) = &mut self.metadata {
            if let Event::Text(s) = &event {
                return text.push_str(s);
            }
        }

        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(s) => self.text(&s),
            Event::Code(s) => {
                self.inline.push(self.tag("code"));
                self.text(&format!("\u{2009}{s}\u{2009}"));
                self.inline.pop();
            }
            Event::InlineMath(s) | Event::DisplayMath(s) => {
                self.inline.push(self.tag("code"));
                self.text(&s);
                self.inline.pop();
            }
            Event::Html(h) | Event::InlineHtml(h) => self.html(&h),
            Event::FootnoteReference(label) => {
                self.inline.push(self.tag("sup"));
                self.text(&format!("[{label}]"));
                self.inline.pop();
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\u{2028}"),
            Event::Rule => self.anchor(Block::Rule, false),
            Event::TaskListMarker(done) => {
                self.bullet = None;
                self.insert(if done { "☑ " } else { "☐ " }, &["dim"]);
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                if !std::mem::take(&mut self.join) {
                    self.newline();
                }
            }
            Tag::Heading { level, id, .. } => {
                self.newline();
                let n = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.inline.push(self.tag(&format!("h{n}")));
                self.heading = Some((n, self.block_start() as usize, id.map(|i| i.to_string())));
            }
            Tag::BlockQuote(kind) => {
                self.newline();
                self.quotes += 1;
                if let Some(kind) = kind {
                    // GitHub alerts: > [!NOTE], > [!TIP]…
                    let (name, icon, label) = match kind {
                        BlockQuoteKind::Note => ("note", "ⓘ", gettext("Note")),
                        BlockQuoteKind::Tip => ("tip", "💡", gettext("Tip")),
                        BlockQuoteKind::Important => ("important", "❗", gettext("Important")),
                        BlockQuoteKind::Warning => ("warning", "⚠", gettext("Warning")),
                        BlockQuoteKind::Caution => ("caution", "⛔", gettext("Caution")),
                    };
                    let start = self.block_start();
                    self.insert(&format!("{icon} {label}"), &[&format!("alert-{name}")]);
                    self.insert("\n", &[]);
                    self.space(start, "li");
                }
            }
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next().filter(|l| !l.is_empty()).map(str::to_string),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((lang, String::new()));
            }
            Tag::HtmlBlock => {
                self.newline();
                self.html_start = Some(self.block_start());
            }
            Tag::List(first) => {
                self.newline();
                self.lists.push(first);
                self.tight.push(true);
            }
            Tag::Item => {
                self.newline();
                let depth = self.lists.len();
                let bullet = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        let b = format!("{n}.\u{2002}");
                        *n += 1;
                        b
                    }
                    _ => format!("{}\u{2002}", ["•", "◦", "▪"][(depth.max(1) - 1) % 3]),
                };
                self.bullet = Some(bullet);
                self.hang = true;
            }
            Tag::FootnoteDefinition(label) => {
                self.newline();
                self.insert(&format!("[{label}] "), &["sup", "dim"]);
                self.inline.push(self.tag("small"));
                self.join = true;
            }
            Tag::DefinitionList => self.newline(),
            Tag::DefinitionListTitle => {
                self.newline();
                self.inline.push(self.tag("term"));
            }
            Tag::DefinitionListDefinition => {
                self.newline();
                self.defs += 1;
            }
            Tag::Table(align) => {
                self.newline();
                self.table = Some(Table { align, rows: Vec::new(), head: 0, cell: None });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                if let Some(t) = &mut self.table {
                    t.cell = Some(String::new());
                }
            }
            Tag::Emphasis => self.inline.push(self.tag("em")),
            Tag::Strong => self.inline.push(self.tag("strong")),
            Tag::Strikethrough => self.inline.push(self.tag("strike")),
            Tag::Superscript => self.inline.push(self.tag("sup")),
            Tag::Subscript => self.inline.push(self.tag("sub")),
            Tag::Link { dest_url, .. } => {
                let tag = gtk::TextTag::builder().foreground_rgba(&self.palette.link).underline(gtk::pango::Underline::Single).build();
                self.buf.tag_table().add(&tag);
                self.doc.links.insert(tag.clone(), dest_url.to_string());
                self.inline.push(tag);
            }
            Tag::Image { dest_url, .. } => self.image = Some((dest_url.to_string(), String::new())),
            Tag::MetadataBlock(_) => self.metadata = Some(String::new()),
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                let start = self.paragraph_start();
                self.newline();
                let spacing = match self.tight.last() {
                    Some(true) => "li",
                    Some(false) => "li-loose",
                    None => "p",
                };
                self.space(start, spacing);
                self.hang = false;
            }
            TagEnd::Heading(_) => {
                self.inline.pop();
                self.newline();
                if let Some((level, start, id)) = self.heading.take() {
                    // Without the thin spaces put around inline code.
                    let text = self.buf.text(&self.buf.iter_at_offset(start as i32), &self.buf.end_iter(), false).replace('\u{2009}', "").trim().to_string();
                    let mark = self.buf.create_mark(None, &self.buf.iter_at_offset(start as i32), true);
                    let mut slug = id.unwrap_or_else(|| slug(&text));
                    // GitHub numbers repeated anchors: intro, intro-1, intro-2.
                    let base = slug.clone();
                    let mut n = 1;
                    while self.doc.anchors.contains_key(&slug) {
                        slug = format!("{base}-{n}");
                        n += 1;
                    }
                    self.doc.anchors.insert(slug, mark.clone());
                    self.doc.headings.push(Heading { level, text, mark });
                }
            }
            TagEnd::BlockQuote(_) => {
                self.newline();
                self.quotes -= 1;
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.anchor(Block::Code { lang, text }, false);
                }
            }
            TagEnd::HtmlBlock => {
                self.newline();
                if let Some(start) = self.html_start.take() {
                    self.space(start, "p");
                }
            }
            TagEnd::List(_) => {
                self.newline();
                self.lists.pop();
                self.tight.pop();
                if self.lists.is_empty() {
                    // Space after the whole list.
                    let end = self.buf.end_iter();
                    let mut last = end;
                    if last.backward_line() {
                        self.buf.apply_tag(&self.tag("list-end"), &last, &end);
                    }
                }
            }
            TagEnd::Item => {
                // A tight item has no paragraph: its text ends here.
                if self.bullet.take().is_some() || self.last_char().is_some_and(|c| c != '\n') {
                    let start = self.paragraph_start();
                    self.newline();
                    self.space(start, "li");
                }
                self.hang = false;
            }
            TagEnd::FootnoteDefinition => {
                self.inline.pop();
                self.join = false;
                self.newline();
            }
            TagEnd::DefinitionList => {}
            TagEnd::DefinitionListTitle => {
                self.inline.pop();
                self.newline();
            }
            TagEnd::DefinitionListDefinition => {
                let start = self.paragraph_start();
                self.newline();
                self.space(start, "li-loose");
                self.defs -= 1;
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.anchor(Block::Table { align: t.align, rows: t.rows, head: t.head }, false);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.head = t.rows.len();
                }
            }
            TagEnd::TableRow => {}
            TagEnd::TableCell => {
                if let Some(t) = &mut self.table {
                    if let (Some(cell), Some(row)) = (t.cell.take(), t.rows.last_mut()) {
                        row.push(cell);
                    }
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Superscript | TagEnd::Subscript => {
                self.inline.pop();
            }
            TagEnd::Link => {
                self.inline.pop();
            }
            TagEnd::Image => {
                if let Some((src, alt)) = self.image.take() {
                    if let Some(b) = self.bullet.take() {
                        self.insert(&b, &["dim"]);
                    }
                    self.image_or_alt(src, alt, None);
                }
            }
            TagEnd::MetadataBlock(kind) => {
                if let Some(text) = self.metadata.take() {
                    let lang = match kind {
                        MetadataBlockKind::YamlStyle => "yaml",
                        MetadataBlockKind::PlusesStyle => "toml",
                    };
                    self.anchor(Block::Code { lang: Some(lang.into()), text: text.trim_end().to_string() }, false);
                }
            }
        }
    }

    /// Where the current line starts.
    fn paragraph_start(&self) -> i32 {
        let mut it = self.buf.end_iter();
        it.set_line_offset(0);
        it.offset()
    }

    /// Local images are shown; remote ones (no network from a preview) become their alt text.
    fn image_or_alt(&mut self, src: String, alt: String, width: Option<i32>) {
        if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:") {
            if !alt.trim().is_empty() {
                self.insert(&format!("[{}]", alt.trim()), &["dim", "small"]);
            }
        } else {
            self.anchor(Block::Image { src, alt, width }, true);
        }
    }

    /// HTML inside Markdown: `<img>` and `<br>` are understood, other tags dropped and their
    /// text kept.
    fn html(&mut self, html: &str) {
        let lower = html.to_ascii_lowercase();
        let mut from = 0;
        while let Some(p) = lower[from..].find("<img") {
            let start = from + p;
            let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
            from = end;
            if let Some(src) = attr(&html[start..end], "src") {
                let alt = attr(&html[start..end], "alt").unwrap_or_default();
                let width = attr(&html[start..end], "width").and_then(|w| w.trim_end_matches("px").parse().ok());
                self.image_or_alt(src, alt, width);
            }
        }
        if lower.contains("<br") {
            self.text("\u{2028}");
        }
        let text = super::super::books::html_to_text(html, 20_000);
        if !text.trim().is_empty() {
            self.text(text.trim());
        }
    }
}

/// The value of an HTML attribute, quoted or not.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find(name) {
        let at = from + p;
        from = at + name.len();
        if !lower[..at].ends_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let rest = tag[at + name.len()..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        return Some(match rest.chars().next()? {
            q @ ('"' | '\'') => rest[1..].split(q).next()?.to_string(),
            _ => rest.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next()?.to_string(),
        });
    }
    None
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

/// GitHub's heading anchors: lowercase, spaces to dashes, punctuation dropped.
pub fn slug(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_and_attributes() {
        assert_eq!(slug("Installazione e uso!"), "installazione-e-uso");
        assert_eq!(slug("What's new in 2.0?"), "whats-new-in-20");
        assert_eq!(attr(r#"<img alt="logo" src="docs/logo.png" width=200>"#, "src").as_deref(), Some("docs/logo.png"));
        assert_eq!(attr("<img src=a.png>", "src").as_deref(), Some("a.png"));
        assert_eq!(attr(r#"<img data-src="x" src='y'>"#, "src").as_deref(), Some("y"));
    }
}
