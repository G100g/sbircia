//! Plugin: Markdown, rendered natively (no web engine) in a `gtk::TextView`: styles are text
//! tags (`render.rs`); code blocks (highlighted by GtkSourceView, with a copy button), tables,
//! local images and rules are widgets anchored in the text.
//!
//! The header has the table of contents (headings, click to jump) and the switch to the text
//! of the file. Links open in their application; `#anchors` jump to the heading. Remote images
//! are not fetched (a preview does not go online): their alt text is shown.

mod render;

use super::{LocalBoxFuture, Plugin};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use sourceview5::prelude::*;
use gtk::{gdk, gio, glib};
use render::Block;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

/// Above this size the file goes to the built-in text viewer.
const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Width of the text column, and the least margin around it.
const TEXT_WIDTH: i32 = 780;
const MIN_MARGIN: i32 = 24;
/// Words read in a minute, for the reading time.
const WORDS_PER_MINUTE: usize = 220;

pub struct MarkdownPlugin;

impl Plugin for MarkdownPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new("markdown", &["text/markdown", "text/x-markdown"], &["md", "markdown", "mkd", "mdown", "mdwn", "mkdn"], 50).exact_types()
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            if meta.size > MAX_BYTES {
                anyhow::bail!("file troppo grande per l'anteprima ({})", glib::format_size(meta.size));
            }
            let path = meta.path.clone();
            let bytes = gio::spawn_blocking(move || std::fs::read(path)).await.map_err(|_| anyhow::anyhow!("lettura andata in panico"))??;
            let source = String::from_utf8_lossy(&bytes).into_owned();
            Ok(Box::new(MarkdownView::new(meta, host, source)) as Box<dyn View>)
        })
    }
}

enum Fit {
    /// As wide as the text column, less its indent.
    Full(i32),
    /// Its own size, shrunk to the column.
    Image(gtk::Picture, i32, Rc<Cell<Option<(i32, i32)>>>),
}

struct Inner {
    meta: FileMeta,
    host: Host,
    source: String,
    root: gtk::Box,
    stack: gtk::Stack,
    view: gtk::TextView,
    scroller: gtk::ScrolledWindow,
    doc: render::Doc,
    blocks: RefCell<Vec<(gtk::Widget, Fit)>>,
    width: Cell<i32>,
    header: Vec<gtk::Widget>,
    text_button: gtk::ToggleButton,
    text_built: Cell<bool>,
    source_view: RefCell<Option<sourceview5::View>>,
}

#[derive(Clone)]
struct MarkdownView(Rc<Inner>);

impl MarkdownView {
    fn new(meta: FileMeta, host: Host, source: String) -> Self {
        install_css();
        let dark = adw::StyleManager::default().is_dark();
        let rgba = |s: &str| gdk::RGBA::parse(s).unwrap();
        let palette = render::Palette {
            link: rgba(if dark { "#78aeed" } else { "#1c71d8" }),
            dim: if dark { rgba("rgba(255,255,255,0.6)") } else { rgba("rgba(0,0,0,0.58)") },
            code_bg: if dark { rgba("rgba(255,255,255,0.09)") } else { rgba("rgba(0,0,0,0.06)") },
            alert: if dark {
                [rgba("#78aeed"), rgba("#8ff0a4"), rgba("#dc8add"), rgba("#f8e45c"), rgba("#ff7b63")]
            } else {
                [rgba("#1c71d8"), rgba("#26a269"), rgba("#9141ac"), rgba("#c64600"), rgba("#c01c28")]
            },
        };

        let buffer = gtk::TextBuffer::new(None);
        let doc = render::render(&source, &buffer, &palette);
        let view = gtk::TextView::builder()
            .buffer(&buffer)
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .pixels_inside_wrap(4)
            .top_margin(28)
            .bottom_margin(40)
            .left_margin(MIN_MARGIN)
            .right_margin(MIN_MARGIN)
            .build();
        view.add_css_class("sbircia-md");
        let scroller = gtk::ScrolledWindow::builder().child(&view).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();

        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).build();
        stack.add_named(&scroller, Some("preview"));
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&stack);

        let preview_button = gtk::ToggleButton::builder().icon_name("view-reveal-symbolic").tooltip_text("Anteprima").active(true).build();
        let text_button = gtk::ToggleButton::builder().icon_name("text-x-generic-symbolic").tooltip_text("Testo").group(&preview_button).build();
        let switcher = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switcher.add_css_class("linked");
        switcher.append(&preview_button);
        switcher.append(&text_button);

        let toc = (doc.headings.len() >= 2).then(|| gtk::MenuButton::builder().icon_name("view-list-bullet-symbolic").tooltip_text("Indice").build());
        let mut header: Vec<gtk::Widget> = Vec::new();
        if let Some(t) = &toc {
            header.push(t.clone().upcast());
        }
        header.push(switcher.upcast());

        let this = Self(Rc::new(Inner {
            meta,
            host,
            source,
            root,
            stack,
            view,
            scroller,
            doc,
            blocks: RefCell::default(),
            width: Cell::new(0),
            header,
            text_button,
            text_built: Cell::new(false),
            source_view: RefCell::new(None),
        }));
        this.build_blocks();
        if let Some(t) = &toc {
            this.build_toc(t);
        }
        this.setup_links();
        this.setup_signals();
        this
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    fn dir(&self) -> PathBuf {
        self.0.meta.path.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    // ── blocks ──

    fn build_blocks(&self) {
        let view = &self.0.view;
        let buffer = view.buffer();
        let mut sized = Vec::new();
        for (anchor, block) in &self.0.doc.blocks {
            // The left margin of the anchor's paragraph (lists, quotes).
            let indents = self.0.doc.indents.borrow();
            let indent = buffer.iter_at_child_anchor(anchor).tags().iter().filter_map(|t| indents.iter().find(|(i, _)| i == t).map(|(_, n)| *n)).max().unwrap_or(0);
            drop(indents);
            let (widget, size) = match block {
                Block::Code { lang, text } => (self.code_block(lang.as_deref(), text), Fit::Full(indent)),
                Block::Table { align, rows, head } => (table(align, rows, *head), Fit::Full(indent)),
                Block::Rule => {
                    let sep = gtk::Separator::builder().margin_top(6).margin_bottom(6).build();
                    sep.add_css_class("sbircia-md-rule");
                    (sep.upcast(), Fit::Full(indent))
                }
                Block::Image { src, alt, width } => {
                    let pic = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).can_shrink(true).build();
                    pic.add_css_class("sbircia-md-image");
                    if !alt.is_empty() {
                        pic.set_tooltip_text(Some(alt));
                        pic.set_alternative_text(Some(alt));
                    }
                    let natural = Rc::new(Cell::new(None));
                    self.load_image(src, &pic, natural.clone(), *width);
                    (pic.clone().upcast(), Fit::Image(pic, indent, natural))
                }
            };
            view.add_child_at_anchor(&widget, anchor);
            sized.push((widget, size));
        }
        self.0.blocks.replace(sized);
    }

    fn code_block(&self, lang: Option<&str>, text: &str) -> gtk::Widget {
        let buffer = sourceview5::Buffer::new(None);
        buffer.set_text(text);
        let lm = sourceview5::LanguageManager::default();
        if let Some(l) = lang {
            let id = match l.to_ascii_lowercase().as_str() {
                "sh" | "bash" | "shell" | "zsh" | "console" => "sh".to_string(),
                "py" => "python3".to_string(),
                "js" | "javascript" => "js".to_string(),
                "ts" => "typescript".to_string(),
                "yml" => "yaml".to_string(),
                "c++" => "cpp".to_string(),
                "md" => "markdown".to_string(),
                other => other.to_string(),
            };
            let language = lm.language(&id).or_else(|| lm.guess_language(Some(&format!("file.{l}")), None::<&str>));
            buffer.set_language(language.as_ref());
        }
        buffer.set_highlight_syntax(true);
        let dark = adw::StyleManager::default().is_dark();
        let scheme = sourceview5::StyleSchemeManager::default().scheme(if dark { "Adwaita-dark" } else { "Adwaita" });
        buffer.set_style_scheme(scheme.as_ref());
        let code = sourceview5::View::with_buffer(&buffer);
        code.set_editable(false);
        code.set_monospace(true);
        code.set_cursor_visible(false);
        code.set_top_margin(12);
        code.set_bottom_margin(12);
        code.set_left_margin(14);
        code.set_right_margin(14);
        code.add_css_class("sbircia-md-code-text");
        let scroll = gtk::ScrolledWindow::builder().child(&code).vscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).build();

        let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copia il codice").build();
        copy.add_css_class("flat");
        copy.add_css_class("circular");
        copy.add_css_class("sbircia-md-copy");
        let (text, weak) = (text.to_string(), self.weak());
        copy.connect_clicked(move |b| {
            b.clipboard().set_text(&text);
            if let Some(inner) = weak.upgrade() {
                inner.host.notify("Codice copiato");
            }
        });
        // Top right: the language, then the copy button.
        let corner = gtk::Box::builder().spacing(4).halign(gtk::Align::End).valign(gtk::Align::Start).margin_top(4).margin_end(4).build();
        if let Some(l) = lang {
            let label = gtk::Label::new(Some(l));
            label.add_css_class("sbircia-md-lang");
            label.set_can_target(false);
            corner.append(&label);
        }
        corner.append(&copy);
        let overlay = gtk::Overlay::builder().child(&scroll).build();
        overlay.add_overlay(&corner);
        overlay.add_css_class("sbircia-md-code");
        overlay.set_overflow(gtk::Overflow::Hidden);
        overlay.upcast()
    }

    /// `width`: the one asked in HTML (`<img width=200>`), else the image's own.
    fn load_image(&self, src: &str, pic: &gtk::Picture, natural: Rc<Cell<Option<(i32, i32)>>>, width: Option<i32>) {
        let path = self.dir().join(percent_decode(src.split(['#', '?']).next().unwrap_or(src)));
        let (pic, weak) = (pic.clone(), self.weak());
        glib::spawn_future_local(async move {
            let Ok(Ok(texture)) = gio::spawn_blocking(move || gdk::Texture::from_filename(&path)).await else { return };
            let (w, h) = (texture.width(), texture.height());
            natural.set(Some(match width {
                Some(want) if want > 0 => (want, (want as f64 * h as f64 / w.max(1) as f64).round() as i32),
                _ => (w, h),
            }));
            pic.set_paintable(Some(&texture));
            if let Some(inner) = weak.upgrade() {
                let this = MarkdownView(inner);
                this.0.width.set(0);
                this.relayout();
            }
        });
    }

    /// Centres the text column and sizes the widgets to it.
    fn relayout(&self) {
        let w = self.0.view.width();
        if w <= 0 || w == self.0.width.replace(w) {
            return;
        }
        let column = (w - 2 * MIN_MARGIN).clamp(200, TEXT_WIDTH);
        let margin = ((w - column) / 2).max(MIN_MARGIN);
        self.0.view.set_left_margin(margin);
        self.0.view.set_right_margin(margin);
        for (tag, indent) in self.0.doc.indents.borrow().iter() {
            tag.set_left_margin(margin + indent);
        }
        for (widget, size) in self.0.blocks.borrow().iter() {
            match size {
                Fit::Full(indent) => widget.set_size_request((column - indent).max(120), -1),
                Fit::Image(pic, indent, natural) => {
                    let Some((nw, nh)) = natural.get() else { continue };
                    let width = nw.min(column - indent).max(1);
                    pic.set_size_request(width, (width as f64 * nh as f64 / nw.max(1) as f64).round() as i32);
                }
            }
        }
    }

    // ── table of contents ──

    fn build_toc(&self, button: &gtk::MenuButton) {
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        list.add_css_class("navigation-sidebar");
        let min = self.0.doc.headings.iter().map(|h| h.level).min().unwrap_or(1);
        for h in &self.0.doc.headings {
            let label = gtk::Label::builder().label(&h.text).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(48).margin_start(((h.level - min) * 16) as i32).build();
            if h.level == min {
                label.add_css_class("heading");
            } else if h.level > min + 1 {
                label.add_css_class("dim-label");
            }
            list.append(&label);
        }
        let scroll = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(480).propagate_natural_width(true).build();
        let popover = gtk::Popover::builder().child(&scroll).build();
        button.set_popover(Some(&popover));
        let weak = self.weak();
        list.connect_row_activated(move |_, row| {
            let Some(inner) = weak.upgrade() else { return };
            if let Some(h) = inner.doc.headings.get(row.index() as usize) {
                MarkdownView(inner.clone()).scroll_to(&h.mark);
            }
            popover.popdown();
        });
    }

    fn scroll_to(&self, mark: &gtk::TextMark) {
        self.0.text_button.set_active(false);
        self.0.view.scroll_to_mark(mark, 0.0, true, 0.0, 0.0);
    }

    // ── links ──

    fn link_at(&self, x: f64, y: f64) -> Option<String> {
        let view = &self.0.view;
        let (bx, by) = view.window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        let iter = view.iter_at_location(bx, by)?;
        iter.tags().iter().find_map(|t| self.0.doc.links.get(t).cloned())
    }

    fn setup_links(&self) {
        let motion = gtk::EventControllerMotion::new();
        let weak = self.weak();
        motion.connect_motion(move |_, x, y| {
            let Some(inner) = weak.upgrade() else { return };
            let this = MarkdownView(inner);
            let link = this.link_at(x, y);
            this.0.view.set_cursor_from_name(Some(if link.is_some() { "pointer" } else { "text" }));
            this.0.view.set_tooltip_text(link.as_deref());
        });
        self.0.view.add_controller(motion);

        let click = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        let weak = self.weak();
        click.connect_released(move |_, n, x, y| {
            let Some(inner) = weak.upgrade() else { return };
            let this = MarkdownView(inner);
            // Not at the end of a selection drag.
            if n != 1 || this.0.view.buffer().has_selection() {
                return;
            }
            if let Some(url) = this.link_at(x, y) {
                this.open_link(&url);
            }
        });
        self.0.view.add_controller(click);
    }

    fn open_link(&self, url: &str) {
        if let Some(anchor) = url.strip_prefix('#') {
            let key = percent_decode(anchor).to_lowercase();
            if let Some(mark) = self.0.doc.anchors.get(&key).or_else(|| self.0.doc.anchors.get(&render::slug(&key))) {
                self.scroll_to(&mark.clone());
            }
            return;
        }
        let has_scheme = url.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
        let uri = if has_scheme {
            url.to_string()
        } else {
            let path = self.dir().join(percent_decode(url.split('#').next().unwrap_or(url)));
            gio::File::for_path(path).uri().to_string()
        };
        gtk::UriLauncher::new(&uri).launch(Some(self.0.host.window()), None::<&gio::Cancellable>, |_| {});
    }

    // ── text ──

    fn setup_signals(&self) {
        // The view's width is known at allocation; margins are set after it, not during it.
        let weak = self.weak();
        let pending = Rc::new(Cell::new(false));
        self.0.view.hadjustment().unwrap().connect_changed(move |_| {
            if pending.replace(true) {
                return;
            }
            let (weak, pending) = (weak.clone(), pending.clone());
            glib::idle_add_local_once(move || {
                pending.set(false);
                if let Some(inner) = weak.upgrade() {
                    MarkdownView(inner).relayout();
                }
            });
        });

        let weak = self.weak();
        self.0.text_button.connect_toggled(move |b| {
            let Some(this) = weak.upgrade().map(MarkdownView) else { return };
            if b.is_active() {
                this.show_text();
            } else {
                this.0.stack.set_visible_child_name("preview");
            }
        });
    }

    fn show_text(&self) {
        if !self.0.text_built.replace(true) {
            let (widget, view) = crate::render::text_view(&self.0.source, Some("markdown"), &self.0.meta);
            view.set_wrap_mode(gtk::WrapMode::WordChar);
            self.0.stack.add_named(&widget, Some("text"));
            self.0.source_view.replace(Some(view));
        }
        self.0.stack.set_visible_child_name("text");
    }

    fn scroll_by(&self, pages: f64) {
        let adj = self.0.scroller.vadjustment();
        adj.set_value(adj.value() + pages * adj.page_increment());
    }
}

/// A Markdown cell table: header bold, rows striped, columns aligned as asked.
fn table(align: &[pulldown_cmark::Alignment], rows: &[Vec<String>], head: usize) -> gtk::Widget {
    use pulldown_cmark::Alignment;
    let grid = gtk::Grid::builder().column_homogeneous(false).build();
    grid.add_css_class("sbircia-md-table");
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let (xalign, justify) = match align.get(c) {
                Some(Alignment::Right) => (1.0, gtk::Justification::Right),
                Some(Alignment::Center) => (0.5, gtk::Justification::Center),
                _ => (0.0, gtk::Justification::Left),
            };
            let label = gtk::Label::builder().use_markup(true).label(cell).xalign(xalign).justify(justify).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(36).selectable(true).hexpand(true).build();
            label.add_css_class("sbircia-md-cell");
            if r < head {
                label.add_css_class("sbircia-md-head");
            } else if (r - head) % 2 == 1 {
                label.add_css_class("sbircia-md-stripe");
            }
            grid.attach(&label, c as i32, r as i32, 1, 1);
        }
    }
    // No scrolled window: measured without a width, it would wrap every cell at its narrowest
    // and grow very tall. Cells wrap to the column instead.
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.append(&grid);
    frame.add_css_class("sbircia-md-table-frame");
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.upcast()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl View for MarkdownView {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        self.0.header.clone()
    }

    fn description(&self) -> Option<String> {
        let words = self.0.doc.words;
        let mut parts = vec!["Markdown".to_string(), format!("{} {}", grouped(words), if words == 1 { "parola" } else { "parole" })];
        if words >= WORDS_PER_MINUTE {
            parts.push(format!("{} min di lettura", words.div_ceil(WORDS_PER_MINUTE)));
        }
        Some(parts.join(" · "))
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let host = &self.0.host;
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let in_text = host.has_focus_in(&self.0.view) || self.0.source_view.borrow().as_ref().is_some_and(|v| host.has_focus_in(v));
        if in_text && ctrl && matches!(key, gdk::Key::c | gdk::Key::a) {
            return KeyResult::PassThrough;
        }
        if self.0.text_button.is_active() {
            return KeyResult::Ignored;
        }
        match key {
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => self.scroll_by(1.0),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => self.scroll_by(-1.0),
            gdk::Key::Home => self.0.scroller.vadjustment().set_value(0.0),
            gdk::Key::End => {
                let adj = self.0.scroller.vadjustment();
                adj.set_value(adj.upper());
            }
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-md, .sbircia-md > text { background: transparent; font-size: 1.04em; }
             .sbircia-md-code { background: alpha(currentColor, 0.06); border-radius: 10px; }
             .sbircia-md-code-text, .sbircia-md-code-text > text { background: transparent; }
             .sbircia-md-copy { opacity: 0.55; }
             .sbircia-md-copy:hover { opacity: 1; }
             .sbircia-md-lang { font-size: 0.78em; opacity: 0.45; margin-right: 2px; }
             .sbircia-md-table-frame { border: 1px solid alpha(currentColor, 0.12); border-radius: 10px; }
             .sbircia-md-cell { padding: 6px 12px; border-bottom: 1px solid alpha(currentColor, 0.08); }
             .sbircia-md-head { font-weight: 700; background: alpha(currentColor, 0.05); }
             .sbircia-md-stripe { background: alpha(currentColor, 0.025); }
             .sbircia-md-image { border-radius: 8px; }
             .sbircia-md-rule { background: alpha(currentColor, 0.15); min-height: 1px; }",
        );
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::percent_decode("docs/my%20image.png"), "docs/my image.png");
        assert_eq!(super::percent_decode("100%"), "100%");
        assert_eq!(super::percent_decode("caff%C3%A8"), "caffè");
    }
}
