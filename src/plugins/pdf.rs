//! Plugin: PDF documents, rendered with poppler.
//!
//! Every page, one under the other, fit to the window width (zoom is not there yet).
//! Pages are rendered by a worker thread that owns its own `poppler::Document`, only
//! when they come into view, at the screen's pixel density; pages far from the view are
//! dropped, so memory stays flat even with thousand-page documents.
//!
//! The header shows the current page and a properties popover (metadata, paper size,
//! PDF version, security, fonts and whether they are embedded: what a print shop asks).
//! Password-protected documents ask for the password in place.
//!
//! Keys (the arrows stay for Nautilus navigation):
//!   PgDown / PgUp    next / previous page
//!   Home / End       first / last page
//!   Shift+↓ / ↑      scroll a little

use super::{LocalBoxFuture, Plugin};
use crate::i18n::{decimal, gettext, gettext_f, ngettext_f};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use anyhow::anyhow;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{cairo, gdk, gio, glib, graphene};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

/// Space around and between pages (logical px).
const MARGIN: i32 = 16;
/// Pages never get wider than this (logical px), even in a full-screen window.
const MAX_PAGE_WIDTH: f64 = 1400.0;
/// Upper bound for a rendered page, in device pixels (memory: 4096² × 4 = 64 MB).
const MAX_RENDER_PX: f64 = 4096.0;
/// Rendered pages kept on each side of the visible ones.
const KEEP_AROUND: usize = 2;
/// The font list scans at most this many pages (scanning is slow on huge documents).
const FONT_SCAN_PAGES: i32 = 500;

pub struct PdfPlugin;

impl Plugin for PdfPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new("pdf", &["application/pdf"], &["pdf"], 50)
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            install_css();
            let worker = Worker::spawn(meta.path.clone(), None);
            let view = PdfView::new(meta.path, host);
            match worker.opened().await {
                Ok(info) => view.show_document(worker, info),
                Err(OpenError::NeedsPassword) => view.show_lock(),
                Err(OpenError::Other(msg)) => return Err(anyhow!(msg)),
            }
            Ok(Box::new(view) as Box<dyn View>)
        })
    }
}

// ---------------------------------------------------------------------------------------
// Worker thread: owns the poppler document, renders on request.

/// What the worker knows after opening the document.
struct Info {
    /// Page sizes in PDF points (1/72 inch).
    sizes: Vec<(f64, f64)>,
    /// Page labels ("iv", "A-3"), when the document defines them.
    labels: Vec<Option<String>>,
    /// Label / value pairs for the properties popover.
    props: Vec<(String, String)>,
    /// "A4 verticale" or "120 × 80 mm" (first page; "formati misti" if they differ).
    paper: String,
}

enum OpenError {
    NeedsPassword,
    Other(String),
}

enum Request {
    /// Render page `index` `width` device pixels wide.
    Render { index: usize, width: i32 },
    /// List the fonts.
    Fonts,
}

enum Reply {
    Opened(Result<Info, OpenError>),
    Page { index: usize, width: i32, height: i32, stride: i32, data: Vec<u8> },
    Fonts { fonts: Vec<Font>, partial: bool },
}

struct Font {
    name: String,
    kind: &'static str,
    embedded: bool,
    subset: bool,
    substitute: Option<String>,
}

/// The GTK side of the worker. Dropping it (or `close`) ends the thread.
struct Worker {
    requests: async_channel::Sender<Request>,
    replies: async_channel::Receiver<Reply>,
    /// Renders the GTK side still wants, by page: the worker skips the others
    /// (the user scrolled past them while they were queued).
    wanted: Arc<Mutex<HashMap<usize, i32>>>,
}

impl Worker {
    fn spawn(path: PathBuf, password: Option<String>) -> Self {
        let (req_tx, req_rx) = async_channel::unbounded::<Request>();
        let (rep_tx, rep_rx) = async_channel::unbounded::<Reply>();
        let wanted = Arc::new(Mutex::new(HashMap::new()));
        let wanted2 = wanted.clone();
        let spawned = std::thread::Builder::new()
            .name("sbircia-pdf".into())
            .spawn(move || worker_main(path, password, req_rx, rep_tx, wanted2));
        if let Err(err) = spawned {
            // rep_tx went down with the closure: opened() reports the channel error.
            eprintln!("sbircia: pdf: cannot start the worker thread: {err}");
        }
        Self { requests: req_tx, replies: rep_rx, wanted }
    }

    async fn opened(&self) -> Result<Info, OpenError> {
        match self.replies.recv().await {
            Ok(Reply::Opened(result)) => result,
            _ => Err(OpenError::Other("the PDF worker stopped".into())),
        }
    }

    fn render(&self, index: usize, width: i32) {
        self.wanted.lock().unwrap().insert(index, width);
        let _ = self.requests.try_send(Request::Render { index, width });
    }

    fn forget(&self, index: usize) {
        self.wanted.lock().unwrap().remove(&index);
    }

    fn close(&self) {
        self.requests.close();
        self.wanted.lock().unwrap().clear();
    }
}

fn worker_main(
    path: PathBuf,
    password: Option<String>,
    requests: async_channel::Receiver<Request>,
    replies: async_channel::Sender<Reply>,
    wanted: Arc<Mutex<HashMap<usize, i32>>>,
) {
    let file = gio::File::for_path(&path);
    let doc = match poppler::Document::from_gfile(&file, password.as_deref(), gio::Cancellable::NONE) {
        Ok(doc) => doc,
        Err(err) => {
            let err = if err.matches(poppler::Error::Encrypted) {
                OpenError::NeedsPassword
            } else {
                OpenError::Other(err.message().to_string())
            };
            let _ = replies.send_blocking(Reply::Opened(Err(err)));
            return;
        }
    };
    let info = document_info(&doc, password.is_some());
    if replies.send_blocking(Reply::Opened(Ok(info))).is_err() {
        return;
    }

    while let Ok(first) = requests.recv_blocking() {
        // Take everything queued, then serve in order, skipping what is no longer wanted.
        let mut batch = vec![first];
        while let Ok(more) = requests.try_recv() {
            batch.push(more);
        }
        for request in batch {
            let reply = match request {
                Request::Fonts => {
                    let (fonts, partial) = scan_fonts(&doc);
                    Reply::Fonts { fonts, partial }
                }
                Request::Render { index, width } => {
                    if wanted.lock().unwrap().get(&index) != Some(&width) {
                        continue;
                    }
                    let Some(page) = doc.page(index as i32) else { continue };
                    let Some((height, stride, data)) = render_page(&page, width) else { continue };
                    Reply::Page { index, width, height, stride, data }
                }
            };
            if replies.send_blocking(reply).is_err() {
                return;
            }
        }
    }
}

/// Render `page` `width` pixels wide on white. Returns height, stride and the pixels
/// (cairo ARGB32: premultiplied, native-endian 32-bit words).
fn render_page(page: &poppler::Page, width: i32) -> Option<(i32, i32, Vec<u8>)> {
    let (pw, ph) = page.size();
    if pw <= 0.0 || ph <= 0.0 {
        return None;
    }
    let scale = width as f64 / pw;
    let height = ((ph * scale).round() as i32).max(1);
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().ok()?;
        cr.scale(scale, scale);
        page.render(&cr);
    }
    surface.flush();
    let stride = surface.stride();
    let data = surface.take_data().ok()?.to_vec();
    Some((height, stride, data))
}

fn document_info(doc: &poppler::Document, with_password: bool) -> Info {
    let n = doc.n_pages().max(0);
    let mut sizes = Vec::with_capacity(n as usize);
    let mut labels = Vec::with_capacity(n as usize);
    for i in 0..n {
        match doc.page(i) {
            Some(page) => {
                sizes.push(page.size());
                let label = page.label().map(|l| l.to_string());
                // Only labels that say something more than the page number.
                labels.push(label.filter(|l| !l.is_empty() && *l != (i + 1).to_string()));
            }
            None => {
                sizes.push((595.0, 842.0));
                labels.push(None);
            }
        }
    }

    let paper = match sizes.first() {
        None => String::new(),
        Some(&first) => {
            let mixed = sizes.iter().any(|&(w, h)| (w - first.0).abs() > 2.0 || (h - first.1).abs() > 2.0);
            if mixed {
                // Translators: the pages of the PDF have different sizes.
                gettext("mixed sizes")
            } else {
                paper_name(first.0, first.1)
            }
        }
    };

    let mut props: Vec<(String, String)> = Vec::new();
    let mut add = |label: String, value: Option<String>| {
        if let Some(v) = value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            props.push((label, v));
        }
    };
    add(gettext("Title"), doc.title().map(Into::into));
    add(gettext("Author"), doc.author().map(Into::into));
    add(gettext("Subject"), doc.subject().map(Into::into));
    add(gettext("Keywords"), doc.keywords().map(Into::into));
    add(gettext("Created with"), doc.creator().map(Into::into));
    // Translators: the program that wrote the PDF file.
    add(gettext("Producer"), doc.producer().map(Into::into));
    add(gettext("Created"), doc.creation_date_time().and_then(|d| format_date(&d)));
    add(gettext("Modified"), doc.modification_date_time().and_then(|d| format_date(&d)));
    add(gettext("Pages"), Some(n.to_string()));
    let size_detail = sizes.first().map(|&(w, h)| {
        let detail = format!("{} × {} mm  ·  {} × {} pt", mm(w), mm(h), w.round(), h.round());
        if paper.is_empty() || paper.contains("mm") {
            detail
        } else {
            format!("{paper}  ({detail})")
        }
    });
    // Translators: the paper size of the pages.
    add(gettext("Paper size"), size_detail);
    let mut version = doc.pdf_version_string().map(|v| v.to_string());
    if let Some(sub) = doc.pdf_subtype_string() {
        // PDF/A-1b, PDF/X-4…: tells a print shop or an archive what they need to know.
        version = Some(format!("{} · {}", version.unwrap_or_default(), sub).trim_start_matches(" · ").into());
    }
    add(gettext("Version"), version);
    add(gettext("Web"), doc.is_linearized().then(|| gettext("optimized (linearized)")));

    let perms = doc.permissions();
    let mut denied = Vec::new();
    if !perms.contains(poppler::Permissions::OK_TO_PRINT) {
        denied.push(gettext("printing"));
    }
    if !perms.contains(poppler::Permissions::OK_TO_COPY) {
        denied.push(gettext("copying text"));
    }
    if !perms.contains(poppler::Permissions::OK_TO_MODIFY) {
        denied.push(gettext("editing"));
    }
    let mut security = Vec::new();
    if with_password {
        security.push(gettext("opened with a password"));
    }
    if !denied.is_empty() {
        // Translators: {list} is a list of actions, such as "printing, editing".
        security.push(gettext_f("not allowed: {list}", &[("list", &denied.join(", "))]));
    }
    add(gettext("Security"), (!security.is_empty()).then(|| security.join(" · ")));
    add(gettext("JavaScript"), doc.has_javascript().then(|| gettext("present")));
    let attachments = doc.n_attachments();
    add(gettext("Attachments"), (attachments > 0).then(|| attachments.to_string()));
    let signatures = doc.n_signatures();
    add(gettext("Digital signatures"), (signatures > 0).then(|| signatures.to_string()));

    Info { sizes, labels, props, paper }
}

fn scan_fonts(doc: &poppler::Document) -> (Vec<Font>, bool) {
    let n = doc.n_pages();
    let scanned = n.min(FONT_SCAN_PAGES);
    let mut fonts: Vec<Font> = Vec::new();
    let info = poppler::FontInfo::new(doc);
    if let Some(mut it) = info.scan(scanned) {
        loop {
            let subset = it.is_subset();
            let raw = it.name().map(|s| s.to_string()).unwrap_or_else(|| gettext("(no name)"));
            // Subsets are called "ABCDEF+Helvetica".
            let name = match raw.split_once('+') {
                Some((tag, rest)) if subset && tag.len() == 6 => rest.to_string(),
                _ => raw,
            };
            let font = Font {
                kind: font_kind(it.font_type()),
                embedded: it.is_embedded(),
                subset,
                substitute: it.substitute_name().map(|s| s.to_string()).filter(|s| !s.is_empty()),
                name,
            };
            if !fonts.iter().any(|f| f.name == font.name && f.embedded == font.embedded) {
                fonts.push(font);
            }
            if !it.next() {
                break;
            }
        }
    }
    // Not embedded first: they are the ones that print differently elsewhere.
    fonts.sort_by(|a, b| a.embedded.cmp(&b.embedded).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    (fonts, scanned < n)
}

fn font_kind(kind: poppler::FontType) -> &'static str {
    use poppler::FontType::*;
    match kind {
        Type1 | Type1c | Type1cot => "Type 1",
        Type3 => "Type 3",
        Truetype | Truetypeot => "TrueType",
        CidType0 | CidType0c | CidType0cot => "CID Type 0",
        CidType2 | CidType2ot => "CID TrueType",
        _ => "",
    }
}

fn mm(pt: f64) -> String {
    let v = pt * 25.4 / 72.0;
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round())
    } else {
        decimal(v, 1)
    }
}

/// "A4 portrait", "Letter landscape", or "120 × 80 mm".
fn paper_name(w_pt: f64, h_pt: f64) -> String {
    const PAPERS: &[(&str, f64, f64)] = &[
        ("A0", 841.0, 1189.0),
        ("A1", 594.0, 841.0),
        ("A2", 420.0, 594.0),
        ("A3", 297.0, 420.0),
        ("A4", 210.0, 297.0),
        ("A5", 148.0, 210.0),
        ("A6", 105.0, 148.0),
        ("B4", 250.0, 353.0),
        ("B5", 176.0, 250.0),
        ("Letter", 215.9, 279.4),
        ("Legal", 215.9, 355.6),
        ("Tabloid", 279.4, 431.8),
    ];
    let (w, h) = (w_pt * 25.4 / 72.0, h_pt * 25.4 / 72.0);
    let (short, long) = if w <= h { (w, h) } else { (h, w) };
    for &(name, a, b) in PAPERS {
        if (short - a).abs() < 2.0 && (long - b).abs() < 2.0 {
            return if w <= h {
                gettext_f("{paper} portrait", &[("paper", name)])
            } else {
                gettext_f("{paper} landscape", &[("paper", name)])
            };
        }
    }
    format!("{} × {} mm", mm(w_pt), mm(h_pt))
}

fn format_date(date: &glib::DateTime) -> Option<String> {
    let local = date.to_local().ok()?;
    // Translators: a date and time in a PDF's details, in strftime format (see `man date`).
    local.format(&gettext("%e %b %Y, %H:%M")).ok().map(|s| s.trim().to_string())
}

// ---------------------------------------------------------------------------------------
// The page widget: a fixed-size white sheet that paints its texture, if it has one.

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct PdfPage {
        pub size: Cell<(i32, i32)>,
        pub texture: RefCell<Option<gdk::Texture>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PdfPage {
        const NAME: &'static str = "SbirciaPdfPage";
        type Type = super::PdfPage;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("sbircia-pdf-page");
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for PdfPage {}

    impl WidgetImpl for PdfPage {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let (w, h) = self.size.get();
            let v = if orientation == gtk::Orientation::Horizontal { w } else { h };
            (v, v, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(texture) = self.texture.borrow().as_ref() {
                let widget = self.obj();
                let bounds = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
                snapshot.append_scaled_texture(texture, gtk::gsk::ScalingFilter::Linear, &bounds);
            }
        }
    }
}

glib::wrapper! {
    pub struct PdfPage(ObjectSubclass<imp::PdfPage>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl PdfPage {
    fn new(number: usize) -> Self {
        let page: Self = glib::Object::new();
        page.update_property(&[gtk::accessible::Property::Label(&gettext_f("Page {n}", &[("n", &number.to_string())]))]);
        page
    }

    fn set_size(&self, w: i32, h: i32) {
        if self.imp().size.replace((w, h)) != (w, h) {
            self.queue_resize();
        }
    }

    fn set_texture(&self, texture: Option<gdk::Texture>) {
        self.imp().texture.replace(texture);
        self.queue_draw();
    }
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-pdf { background: shade(@window_bg_color, 0.92); }
             sbircia-pdf-page { background: white; box-shadow: 0 1px 4px alpha(black, 0.35); }",
        );
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

// ---------------------------------------------------------------------------------------
// The open document: scrolled column of pages, lazy rendering.

struct Document {
    /// Itself, for callbacks scheduled from `&self` methods.
    this: Weak<Document>,
    worker: Worker,
    info: Info,
    pages: Vec<PdfPage>,
    scroller: gtk::ScrolledWindow,
    page_label: gtk::Label,
    /// Logical px per PDF point, 0 until the first allocation.
    scale: Cell<f64>,
    /// Device width each page's current texture was rendered at.
    shown: RefCell<HashMap<usize, i32>>,
    current: Cell<usize>,
    update_queued: Cell<bool>,
    /// After a relayout: keep the same relative scroll position.
    restore_ratio: Cell<Option<f64>>,
    fonts_requested: Cell<bool>,
    fonts_box: gtk::Box,
}

impl Document {
    fn new(worker: Worker, info: Info, page_label: gtk::Label, fonts_box: gtk::Box) -> Rc<Self> {
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(MARGIN)
            .margin_top(MARGIN)
            .margin_bottom(MARGIN)
            .margin_start(MARGIN)
            .margin_end(MARGIN)
            .halign(gtk::Align::Center)
            .build();
        let pages: Vec<PdfPage> = (0..info.sizes.len()).map(|i| PdfPage::new(i + 1)).collect();
        for page in &pages {
            page.set_halign(gtk::Align::Center);
            column.append(page);
        }
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&column)
            .build();
        scroller.add_css_class("sbircia-pdf");

        let doc = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            worker,
            info,
            pages,
            scroller,
            page_label,
            scale: Cell::new(0.0),
            shown: RefCell::new(HashMap::new()),
            current: Cell::new(0),
            update_queued: Cell::new(false),
            restore_ratio: Cell::new(None),
            fonts_requested: Cell::new(false),
            fonts_box,
        });

        let weak = Rc::downgrade(&doc);
        doc.scroller.hadjustment().connect_changed(move |_| {
            if let Some(doc) = weak.upgrade() {
                // Width changed (allocation): resize the pages, but not inside size_allocate.
                let weak = Rc::downgrade(&doc);
                glib::idle_add_local_once(move || {
                    if let Some(doc) = weak.upgrade() {
                        doc.relayout();
                    }
                });
            }
        });
        let vadj = doc.scroller.vadjustment();
        let weak = Rc::downgrade(&doc);
        vadj.connect_value_changed(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.queue_update();
            }
        });
        let weak = Rc::downgrade(&doc);
        vadj.connect_changed(move |adj| {
            if let Some(doc) = weak.upgrade() {
                if let Some(ratio) = doc.restore_ratio.take() {
                    adj.set_value(ratio * adj.upper());
                }
                doc.queue_update();
            }
        });
        let weak = Rc::downgrade(&doc);
        doc.scroller.connect_scale_factor_notify(move |_| {
            if let Some(doc) = weak.upgrade() {
                doc.queue_update();
            }
        });

        Self::pump(Rc::downgrade(&doc), doc.worker.replies.clone());
        doc
    }

    /// Receive the worker's replies until it stops (or the document goes away).
    fn pump(weak: Weak<Self>, replies: async_channel::Receiver<Reply>) {
        glib::spawn_future_local(async move {
            while let Ok(reply) = replies.recv().await {
                let Some(doc) = weak.upgrade() else { break };
                match reply {
                    Reply::Page { index, width, height, stride, data } => doc.got_page(index, width, height, stride, data),
                    Reply::Fonts { fonts, partial } => doc.got_fonts(fonts, partial),
                    Reply::Opened(_) => {}
                }
            }
        });
    }

    fn got_page(&self, index: usize, width: i32, height: i32, stride: i32, data: Vec<u8>) {
        let still_wanted = self.worker.wanted.lock().unwrap().get(&index) == Some(&width);
        if !still_wanted {
            return;
        }
        self.worker.forget(index);
        #[cfg(target_endian = "little")]
        let format = gdk::MemoryFormat::B8g8r8a8Premultiplied;
        #[cfg(target_endian = "big")]
        let format = gdk::MemoryFormat::A8r8g8b8Premultiplied;
        let bytes = glib::Bytes::from_owned(data);
        let texture = gdk::MemoryTexture::new(width, height, format, &bytes, stride as usize);
        self.pages[index].set_texture(Some(texture.upcast()));
        self.shown.borrow_mut().insert(index, width);
    }

    fn got_fonts(&self, fonts: Vec<Font>, partial: bool) {
        while let Some(child) = self.fonts_box.first_child() {
            self.fonts_box.remove(&child);
        }
        if fonts.is_empty() {
            self.fonts_box.append(&small_label(&gettext("No fonts (only images or paths)"), true));
        }
        for font in fonts {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let name = gtk::Label::builder()
                .label(&font.name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(36)
                .selectable(true)
                .build();
            let mut notes = vec![font.kind.to_string()];
            let status = if !font.embedded {
                match &font.substitute {
                    // Translators: a font missing from the PDF, and the one that replaces it.
                    Some(sub) => gettext_f("not embedded → {font}", &[("font", sub)]),
                    None => gettext("not embedded"),
                }
            } else if font.subset {
                // Translators: only the characters used are embedded.
                gettext("subset")
            } else {
                gettext("embedded")
            };
            notes.push(status);
            let notes = small_label(&notes.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "), true);
            if !font.embedded {
                notes.remove_css_class("dim-label");
                notes.add_css_class("warning");
                name.set_tooltip_text(Some(&gettext("Not embedded: another computer or a print shop will replace it")));
            }
            row.append(&name);
            row.append(&notes);
            self.fonts_box.append(&row);
        }
        if partial {
            self.fonts_box
                .append(&small_label(&gettext_f("(only the first {n} pages)", &[("n", &FONT_SCAN_PAGES.to_string())]), true));
        }
    }

    fn request_fonts(&self) {
        if !self.fonts_requested.replace(true) {
            let _ = self.worker.requests.try_send(Request::Fonts);
        }
    }

    /// Fit the widest page to the available width.
    fn relayout(&self) {
        let available = self.scroller.hadjustment().page_size() - 2.0 * MARGIN as f64;
        if available <= 0.0 {
            return;
        }
        let widest = self.info.sizes.iter().map(|s| s.0).fold(1.0_f64, f64::max);
        let scale = available.min(MAX_PAGE_WIDTH) / widest;
        if (scale - self.scale.get()).abs() * widest < 1.0 {
            return;
        }
        let vadj = self.scroller.vadjustment();
        if self.scale.get() > 0.0 && vadj.upper() > 0.0 {
            self.restore_ratio.set(Some(vadj.value() / vadj.upper()));
        }
        self.scale.set(scale);
        for (page, &(w, h)) in self.pages.iter().zip(&self.info.sizes) {
            page.set_size((w * scale).round() as i32, (h * scale).round() as i32);
        }
        self.queue_update();
    }

    /// Update the visible pages at the next idle: positions are right only after the
    /// allocation, and many signals arrive in a row.
    fn queue_update(&self) {
        if self.update_queued.replace(true) {
            return;
        }
        let weak = self.this.clone();
        glib::idle_add_local_once(move || {
            if let Some(doc) = weak.upgrade() {
                doc.update_visible();
            }
        });
    }

    /// Which pages are on screen: render them (and their neighbours), drop the far ones,
    /// update the page counter.
    fn update_visible(&self) {
        self.update_queued.set(false);
        let scale = self.scale.get();
        let view_h = self.scroller.height() as f32;
        if scale <= 0.0 || view_h <= 0.0 || self.pages.is_empty() {
            return;
        }

        let mut first = None;
        let mut last = 0;
        let mut current = 0;
        for (i, page) in self.pages.iter().enumerate() {
            let Some(b) = page.compute_bounds(&self.scroller) else { continue };
            let (top, bottom) = (b.y(), b.y() + b.height());
            if top <= view_h * 0.3 {
                current = i;
            }
            if bottom >= 0.0 && top <= view_h {
                first.get_or_insert(i);
                last = i;
            }
            if top > view_h {
                break;
            }
        }
        let first = first.unwrap_or(current);
        let last = last.max(first);
        self.set_current(current);

        let factor = self.scroller.scale_factor() as f64;
        let target = |i: usize| -> i32 {
            let w = self.info.sizes[i].0 * scale * factor;
            w.min(MAX_RENDER_PX).round().max(1.0) as i32
        };

        // Visible pages first, then the neighbours.
        let lo = first.saturating_sub(1);
        let hi = (last + 1).min(self.pages.len() - 1);
        let order = (first..=last).chain(lo..first).chain(last + 1..=hi);
        for i in order {
            let width = target(i);
            let shown = self.shown.borrow().get(&i) == Some(&width);
            let queued = self.worker.wanted.lock().unwrap().get(&i) == Some(&width);
            if !shown && !queued {
                self.worker.render(i, width);
            }
        }

        // Far away: free the memory, cancel queued renders.
        let keep = first.saturating_sub(KEEP_AROUND)..=last + KEEP_AROUND;
        let far: Vec<usize> = self.shown.borrow().keys().copied().filter(|i| !keep.contains(i)).collect();
        for i in far {
            self.pages[i].set_texture(None);
            self.shown.borrow_mut().remove(&i);
        }
        let stale: Vec<usize> = self.worker.wanted.lock().unwrap().keys().copied().filter(|i| !(lo..=hi).contains(i)).collect();
        for i in stale {
            self.worker.forget(i);
        }
    }

    fn set_current(&self, current: usize) {
        self.current.set(current);
        let n = self.pages.len();
        let text = match &self.info.labels[current] {
            // Translators: the page label printed in the PDF, then the page number, as in "iv (4 of 120)".
            Some(label) => gettext_f("{label} ({n} of {total})", &[("label", label), ("n", &(current + 1).to_string()), ("total", &n.to_string())]),
            None => gettext_f("{n} of {total}", &[("n", &(current + 1).to_string()), ("total", &n.to_string())]),
        };
        if self.page_label.label() != text {
            self.page_label.set_label(&text);
        }
    }

    fn scroll_to_page(&self, index: usize) {
        let Some(page) = self.pages.get(index) else { return };
        let Some(b) = page.compute_bounds(&self.scroller) else { return };
        let vadj = self.scroller.vadjustment();
        vadj.set_value(vadj.value() + b.y() as f64 - MARGIN as f64);
    }

    /// Top of the current page if we are inside it, otherwise the previous one.
    fn page_up(&self) {
        let current = self.current.get();
        let inside = self.pages[current]
            .compute_bounds(&self.scroller)
            .is_some_and(|b| b.y() < MARGIN as f32 - 2.0);
        self.scroll_to_page(if inside { current } else { current.saturating_sub(1) });
    }

    fn scroll_by(&self, delta: f64) {
        let vadj = self.scroller.vadjustment();
        vadj.set_value(vadj.value() + delta);
    }
}

fn small_label(text: &str, dim: bool) -> gtk::Label {
    let label = gtk::Label::builder().label(text).xalign(0.0).wrap(true).build();
    label.add_css_class("caption");
    if dim {
        label.add_css_class("dim-label");
    }
    label
}

// ---------------------------------------------------------------------------------------
// The view: a stack with the lock page and the document.

struct PdfView {
    path: PathBuf,
    parts: ViewParts,
    password: gtk::PasswordEntry,
    lock_error: gtk::Label,
    unlocking: Rc<Cell<bool>>,
}

/// What the view shows, cloneable into closures (the unlock callback builds the document).
#[derive(Clone)]
struct ViewParts {
    host: Host,
    stack: gtk::Stack,
    page_label: gtk::Label,
    info_button: gtk::MenuButton,
    props_grid: gtk::Grid,
    fonts_box: gtk::Box,
    doc: Rc<RefCell<Option<Rc<Document>>>>,
}

impl PdfView {
    fn new(path: PathBuf, host: Host) -> Self {
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .hexpand(true)
            .vexpand(true)
            .build();

        let page_label = gtk::Label::new(None);
        page_label.add_css_class("numeric");
        page_label.add_css_class("dim-label");
        page_label.set_visible(false);

        // Properties popover: metadata grid + fonts (scanned on first opening).
        let props_grid = gtk::Grid::builder().row_spacing(4).column_spacing(12).build();
        let fonts_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        fonts_box.append(&small_label(&gettext("Reading the fonts…"), true));
        let fonts_title = gtk::Label::builder().label(gettext("Fonts")).xalign(0.0).margin_top(12).build();
        fonts_title.add_css_class("heading");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&props_grid);
        content.append(&fonts_title);
        content.append(&fonts_box);
        let popover_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(520)
            .child(&content)
            .build();
        let popover = gtk::Popover::builder().child(&popover_scroll).build();
        let info_button = gtk::MenuButton::builder()
            .icon_name("help-about-symbolic")
            .tooltip_text(gettext("About this document"))
            .popover(&popover)
            .visible(false)
            .build();

        let doc: Rc<RefCell<Option<Rc<Document>>>> = Rc::new(RefCell::new(None));
        let doc2 = doc.clone();
        popover.connect_show(move |_| {
            if let Some(doc) = doc2.borrow().as_ref() {
                doc.request_fonts();
            }
        });

        let password = gtk::PasswordEntry::builder().show_peek_icon(true).hexpand(true).build();
        password.set_placeholder_text(Some(&gettext("Password")));
        let lock_error = gtk::Label::new(None);
        lock_error.add_css_class("error");
        lock_error.set_visible(false);

        Self {
            path,
            parts: ViewParts { host, stack, page_label, info_button, props_grid, fonts_box, doc },
            password,
            lock_error,
            unlocking: Rc::new(Cell::new(false)),
        }
    }

    fn show_document(&self, worker: Worker, info: Info) {
        self.parts.show_document(worker, info);
    }

    fn show_lock(&self) {
        let status = adw::StatusPage::builder()
            .icon_name("system-lock-screen-symbolic")
            .title(gettext("Protected document"))
            .description(gettext("A password is needed to see it"))
            .build();
        let button = gtk::Button::with_label(&gettext("Unlock"));
        button.add_css_class("suggested-action");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.append(&self.password);
        row.append(&button);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        column.append(&row);
        column.append(&self.lock_error);
        let clamp = adw::Clamp::builder().maximum_size(360).child(&column).build();
        status.set_child(Some(&clamp));
        self.parts.stack.add_named(&status, Some("lock"));
        self.parts.stack.set_visible_child_name("lock");

        // Type right away: focus the entry once it is on screen.
        self.password.connect_map(|entry| {
            let entry = entry.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(entry) = entry.upgrade() {
                    entry.grab_focus();
                }
            });
        });

        let unlock = Rc::new(self.unlocker());
        let u = unlock.clone();
        self.password.connect_activate(move |_| u());
        button.connect_clicked(move |_| unlock());
    }

    /// A closure that tries the password in the entry, in a new worker.
    fn unlocker(&self) -> impl Fn() + 'static {
        let path = self.path.clone();
        let password = self.password.clone();
        let lock_error = self.lock_error.clone();
        let unlocking = self.unlocking.clone();
        let parts = self.parts.clone();
        move || {
            if unlocking.replace(true) {
                return;
            }
            let worker = Worker::spawn(path.clone(), Some(password.text().to_string()));
            let (password, lock_error, unlocking, parts) =
                (password.clone(), lock_error.clone(), unlocking.clone(), parts.clone());
            glib::spawn_future_local(async move {
                let result = worker.opened().await;
                unlocking.set(false);
                match result {
                    Ok(info) => {
                        parts.show_document(worker, info);
                        // The entry had the focus: give the keys back to the window.
                        parts.host.release_focus();
                    }
                    Err(OpenError::NeedsPassword) => {
                        lock_error.set_label(&gettext("Wrong password"));
                        lock_error.set_visible(true);
                        password.select_region(0, -1);
                        password.grab_focus();
                    }
                    Err(OpenError::Other(msg)) => {
                        lock_error.set_label(&msg);
                        lock_error.set_visible(true);
                    }
                }
            });
        }
    }
}

impl ViewParts {
    fn show_document(&self, worker: Worker, info: Info) {
        for (row, (label, value)) in info.props.iter().enumerate() {
            let key = gtk::Label::builder().label(label).xalign(1.0).yalign(0.0).build();
            key.add_css_class("dim-label");
            let val = gtk::Label::builder()
                .label(value)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(44)
                .build();
            self.props_grid.attach(&key, 0, row as i32, 1, 1);
            self.props_grid.attach(&val, 1, row as i32, 1, 1);
        }

        let doc = Document::new(worker, info, self.page_label.clone(), self.fonts_box.clone());
        doc.set_current(0);
        self.stack.add_named(&doc.scroller, Some("document"));
        self.stack.set_visible_child_name("document");
        self.page_label.set_visible(true);
        self.info_button.set_visible(true);
        self.doc.replace(Some(doc));
    }
}

impl View for PdfView {
    fn widget(&self) -> gtk::Widget {
        self.parts.stack.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.parts.page_label.clone().upcast(), self.parts.info_button.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        let doc = self.parts.doc.borrow();
        let Some(doc) = doc.as_ref() else { return Some(gettext("password protected")) };
        let n = doc.pages.len();
        let mut parts = vec![ngettext_f("{n} page", "{n} pages", n as u32, &[("n", &n.to_string())])];
        if !doc.info.paper.is_empty() {
            parts.push(doc.info.paper.clone());
        }
        Some(parts.join(" · "))
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let doc = self.parts.doc.borrow().clone();
        let Some(doc) = doc else {
            // Lock page: the entry takes the keys, except those that close or navigate.
            if self.parts.host.has_focus_in(&self.password) {
                return match key {
                    gdk::Key::Escape | gdk::Key::Up | gdk::Key::Down => KeyResult::Ignored,
                    _ => KeyResult::PassThrough,
                };
            }
            return KeyResult::Ignored;
        };
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let last = doc.pages.len().saturating_sub(1);
        match key {
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => doc.scroll_to_page((doc.current.get() + 1).min(last)),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => doc.page_up(),
            gdk::Key::Home | gdk::Key::KP_Home => doc.scroll_to_page(0),
            gdk::Key::End | gdk::Key::KP_End => doc.scroll_to_page(last),
            gdk::Key::Down if shift => doc.scroll_by(80.0),
            gdk::Key::Up if shift => doc.scroll_by(-80.0),
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }

    fn unload(&self) {
        if let Some(doc) = self.parts.doc.take() {
            doc.worker.close();
            for page in &doc.pages {
                page.set_texture(None);
            }
        }
    }
}
