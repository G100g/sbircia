//! Comics: CBZ, CBR, CB7, CBT. One page at a time, PgUp / PgDown, a page slider, and the
//! ComicInfo.xml metadata in the info popover.
//!
//! Opening reads the list of entries, ComicInfo.xml and the first image in one pass. Then a
//! worker thread owns the archive: the view asks it for pages (the current one first, then
//! its neighbours), it reads a small window of raw pages per pass, so a solid RAR is not
//! decompressed from the start for every page, and decodes them into textures. Only the
//! current page and its two neighbours stay decoded.

use super::super::archive::libarchive;
use super::super::{LocalBoxFuture, Plugin};
use super::{info_button, is_image_path, natural_cmp, parse_xml, MAX_READ};
use crate::i18n::{gettext, gettext_f, language_name, ngettext_f};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Pages read ahead of (and one behind) the requested page in one pass.
const READ_AHEAD: usize = 4;
/// Raw (still compressed) pages kept by the worker.
const RAW_BUDGET: usize = 96 * 1024 * 1024;
/// Decoded pages kept by the view: current ± this.
const KEEP_DECODED: usize = 2;
const MAX_ENTRIES: usize = 100_000;

pub struct ComicsPlugin;

impl Plugin for ComicsPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "comics",
            &[
                "application/vnd.comicbook+zip",
                "application/vnd.comicbook-rar",
                "application/x-cbz",
                "application/x-cbr",
                "application/x-cb7",
                "application/x-cbt",
            ],
            &["cbz", "cbr", "cb7", "cbt"],
            50,
        )
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let path = meta.path.clone();
            let opened = gio::spawn_blocking(move || open(&path)).await.map_err(|_| anyhow::anyhow!("the reader panicked"))??;
            Ok(Box::new(ComicView::new(meta, host, opened)) as Box<dyn View>)
        })
    }
}

struct Opened {
    pages: Arc<Vec<String>>,
    info: ComicInfo,
    /// The first page, when it came with the first pass.
    first: Option<gdk::Texture>,
}

fn open(path: &std::path::Path) -> anyhow::Result<Opened> {
    let mut got_image = false;
    let (entries, files) = libarchive::scan(
        path,
        |p| {
            if p.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case("ComicInfo.xml")) {
                return true;
            }
            if !got_image && is_image_path(p) {
                got_image = true;
                return true;
            }
            false
        },
        MAX_ENTRIES,
        MAX_READ,
    )?;
    let mut pages: Vec<String> = entries.iter().filter(|e| e.kind == libarchive::Kind::File && is_image_path(&e.path)).map(|e| e.path.clone()).collect();
    if pages.is_empty() {
        anyhow::bail!("no images in the archive");
    }
    if entries.iter().any(|e| e.encrypted) {
        anyhow::bail!("archivio protetto da password");
    }
    pages.sort_by(|a, b| natural_cmp(a, b));
    let info = files
        .iter()
        .find(|(k, _)| k.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case("ComicInfo.xml")))
        .map(|(_, data)| ComicInfo::parse(&String::from_utf8_lossy(data)))
        .unwrap_or_default();
    let first = files.get(&pages[0]).and_then(|data| gdk::Texture::from_bytes(&glib::Bytes::from(data)).ok());
    Ok(Opened { pages: Arc::new(pages), info, first })
}

// ───────────────────────────── ComicInfo.xml ─────────────────────────────

#[derive(Debug, Default)]
struct ComicInfo {
    /// (label, value) in display order.
    rows: Vec<(String, String)>,
    series: Option<String>,
    number: Option<String>,
    title: Option<String>,
    right_to_left: bool,
}

impl ComicInfo {
    fn parse(xml: &str) -> Self {
        let Some(root) = parse_xml(xml) else { return Self::default() };
        let get = |name: &str| root.child(name).and_then(|e| e.trimmed_text());
        let mut rows = Vec::new();
        for (field, label) in [
            ("Series", gettext("Series")),
            // Translators: the issue number of a comic.
            ("Number", gettext("Number")),
            ("Volume", gettext("Volume")),
            ("Title", gettext("Title")),
            // Translators: comic credits: who wrote the story.
            ("Writer", gettext("Writer")),
            // Translators: comic credits: who drew the pages in pencil.
            ("Penciller", gettext("Penciller")),
            // Translators: comic credits: who inked the pages.
            ("Inker", gettext("Inker")),
            ("Colorist", gettext("Colorist")),
            ("Letterer", gettext("Letterer")),
            // Translators: comic credits: who drew the cover.
            ("CoverArtist", gettext("Cover")),
            ("Editor", gettext("Editor")),
            ("Publisher", gettext("Publisher")),
            // Translators: a publisher's line of comics.
            ("Imprint", gettext("Imprint")),
            ("Genre", gettext("Genre")),
            ("LanguageISO", gettext("Language")),
        ] {
            if let Some(mut v) = get(field) {
                if field == "LanguageISO" {
                    v = language_name(&v);
                }
                rows.push((label, v));
            }
        }
        let date = match (get("Year"), get("Month")) {
            (Some(y), Some(m)) => Some(format!("{m:0>2}/{y}")),
            (Some(y), None) => Some(y),
            _ => None,
        };
        if let Some(d) = date {
            rows.push((gettext("Date"), d));
        }
        if let Some(s) = get("Summary") {
            rows.push((gettext("Summary"), s));
        }
        let right_to_left = get("Manga").is_some_and(|m| m.eq_ignore_ascii_case("YesAndRightToLeft"));
        if right_to_left {
            // Translators: the direction in which a manga is read.
            rows.push((gettext("Reading"), gettext("right to left")));
        }
        Self { rows, series: get("Series"), number: get("Number"), title: get("Title"), right_to_left }
    }

    /// "Saga #3", "Saga", or the title.
    fn headline(&self) -> Option<String> {
        match (&self.series, &self.number) {
            (Some(s), Some(n)) => Some(format!("{s} #{n}")),
            (Some(s), None) => Some(s.clone()),
            _ => self.title.clone(),
        }
    }
}

// ───────────────────────────── worker ─────────────────────────────

type Reply = (usize, Result<gdk::Texture, String>);

/// Serves page requests until the view drops its sender. Each request is the list of pages
/// the view is missing, most wanted first; a newer request replaces the rest of an older one.
fn worker(archive: PathBuf, pages: Arc<Vec<String>>, requests: async_channel::Receiver<Vec<usize>>, replies: async_channel::Sender<Reply>) {
    let mut raw: HashMap<usize, Vec<u8>> = HashMap::new();
    let mut raw_bytes = 0usize;
    let Ok(mut wanted) = requests.recv_blocking() else { return };
    loop {
        while let Ok(newer) = requests.try_recv() {
            wanted = newer;
        }
        let Some(&page) = wanted.first() else {
            match requests.recv_blocking() {
                Ok(w) => {
                    wanted = w;
                    continue;
                }
                Err(_) => return,
            }
        };
        wanted.remove(0);

        if !raw.contains_key(&page) {
            // One pass for a window around the page.
            let lo = page.saturating_sub(1);
            let hi = (page + READ_AHEAD).min(pages.len() - 1);
            let window: HashMap<&str, usize> = (lo..=hi).filter(|i| !raw.contains_key(i)).map(|i| (pages[i].as_str(), i)).collect();
            match libarchive::read_files(&archive, |p| window.contains_key(p), MAX_READ) {
                Ok(files) => {
                    for (path, data) in files {
                        if let Some(&i) = window.get(path.as_str()) {
                            raw_bytes += data.len();
                            raw.insert(i, data);
                        }
                    }
                }
                Err(e) => {
                    if replies.send_blocking((page, Err(e.to_string()))).is_err() {
                        return;
                    }
                    continue;
                }
            }
            // Over budget: forget the pages farthest from this one.
            while raw_bytes > RAW_BUDGET && raw.len() > 1 {
                let far = *raw.keys().max_by_key(|&&i| i.abs_diff(page)).unwrap();
                if far == page {
                    break;
                }
                raw_bytes -= raw.remove(&far).map_or(0, |d| d.len());
            }
        }
        let result = match raw.get(&page) {
            Some(data) => gdk::Texture::from_bytes(&glib::Bytes::from(data)).map_err(|e| e.to_string()),
            None => Err(gettext("page not found in the archive")),
        };
        if replies.send_blocking((page, result)).is_err() {
            return;
        }
    }
}

// ───────────────────────────── view ─────────────────────────────

struct Inner {
    pages: Arc<Vec<String>>,
    right_to_left: bool,
    root: gtk::Overlay,
    picture: gtk::Picture,
    spinner: gtk::Spinner,
    error: gtk::Label,
    scale: gtk::Scale,
    counter: gtk::Label,
    prev: gtk::Button,
    next: gtk::Button,
    info_button: gtk::MenuButton,
    description: String,
    current: Cell<usize>,
    textures: RefCell<HashMap<usize, gdk::Texture>>,
    errors: RefCell<HashMap<usize, String>>,
    requests: RefCell<Option<async_channel::Sender<Vec<usize>>>>,
    /// Ignore the slider while it is moved from code.
    syncing: Cell<bool>,
}

#[derive(Clone)]
struct ComicView(Rc<Inner>);

impl ComicView {
    fn new(meta: FileMeta, _host: Host, opened: Opened) -> Self {
        let Opened { pages, info, first } = opened;
        let n = pages.len();

        let picture = gtk::Picture::builder().content_fit(gtk::ContentFit::Contain).can_shrink(true).hexpand(true).vexpand(true).build();
        let spinner = gtk::Spinner::builder().width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).visible(false).build();
        let error = gtk::Label::builder().wrap(true).halign(gtk::Align::Center).valign(gtk::Align::Center).visible(false).build();
        error.add_css_class("dim-label");

        let prev = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text(gettext("Previous page (Page Up)")).build();
        let next = gtk::Button::builder().icon_name("go-next-symbolic").tooltip_text(gettext("Next page (Page Down)")).build();
        for b in [&prev, &next] {
            b.add_css_class("flat");
            b.add_css_class("circular");
        }
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 1.0, n.max(2) as f64, 1.0);
        scale.set_draw_value(false);
        scale.set_hexpand(true);
        scale.set_sensitive(n > 1);
        if info.right_to_left {
            scale.set_inverted(true);
        }
        let counter = gtk::Label::new(None);
        counter.add_css_class("numeric");
        counter.set_width_chars(format!("{n} / {n}").len() as i32);
        let bar = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).build();
        bar.append(&prev);
        bar.append(&scale);
        bar.append(&next);
        bar.append(&counter);

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let page_area = gtk::Overlay::builder().child(&picture).vexpand(true).build();
        page_area.add_overlay(&spinner);
        page_area.add_overlay(&error);
        page_area.set_margin_top(12);
        page_area.set_margin_start(12);
        page_area.set_margin_end(12);
        column.append(&page_area);
        column.append(&bar);
        let root = gtk::Overlay::builder().child(&column).build();

        let mut rows = info.rows.clone();
        rows.push((gettext("Pages"), n.to_string()));
        rows.push((gettext("Format"), meta.extension.to_uppercase()));
        let info_button = info_button(&rows, &gettext("About this comic"));

        let mut description = vec![ngettext_f("{n} page", "{n} pages", n as u32, &[("n", &n.to_string())])];
        if let Some(h) = info.headline() {
            description.insert(0, h);
        }

        let (req_tx, req_rx) = async_channel::unbounded::<Vec<usize>>();
        let (rep_tx, rep_rx) = async_channel::unbounded::<Reply>();
        let archive = meta.path.clone();
        let worker_pages = pages.clone();
        let spawned = std::thread::Builder::new().name("sbircia-comic".into()).spawn(move || worker(archive, worker_pages, req_rx, rep_tx));

        let this = Self(Rc::new(Inner {
            pages,
            right_to_left: info.right_to_left,
            root,
            picture,
            spinner,
            error,
            scale,
            counter,
            prev,
            next,
            info_button,
            description: description.join(" · "),
            current: Cell::new(0),
            textures: RefCell::new(HashMap::new()),
            errors: RefCell::new(HashMap::new()),
            requests: RefCell::new(spawned.is_ok().then_some(req_tx)),
            syncing: Cell::new(false),
        }));
        if let Some(t) = first {
            this.0.textures.borrow_mut().insert(0, t);
        }

        let weak = Rc::downgrade(&this.0);
        glib::spawn_future_local(async move {
            while let Ok((page, result)) = rep_rx.recv().await {
                let Some(inner) = weak.upgrade() else { break };
                let this = ComicView(inner);
                match result {
                    Ok(t) => {
                        this.0.textures.borrow_mut().insert(page, t);
                    }
                    Err(e) => {
                        this.0.errors.borrow_mut().insert(page, e);
                    }
                }
                if page == this.0.current.get() {
                    this.show_current();
                }
            }
        });

        this.setup_signals();
        this.go_to(0);
        this
    }

    fn setup_signals(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.prev.connect_clicked(move |_| {
            if let Some(i) = weak.upgrade() {
                ComicView(i).step(-1);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.next.connect_clicked(move |_| {
            if let Some(i) = weak.upgrade() {
                ComicView(i).step(1);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.scale.connect_value_changed(move |s| {
            let Some(inner) = weak.upgrade() else { return };
            if !inner.syncing.get() {
                ComicView(inner).go_to(s.value().round() as usize - 1);
            }
        });
        // Click on the left / right third of the page: previous / next (mirrored for manga).
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        click.connect_released(move |g, n_press, x, _| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(w) = g.widget() else { return };
            let width = w.width() as f64;
            if n_press != 1 || width <= 0.0 {
                return;
            }
            let forward = if inner.right_to_left { -1 } else { 1 };
            if x < width / 3.0 {
                ComicView(inner).step(-forward);
            } else if x > width * 2.0 / 3.0 {
                ComicView(inner).step(forward);
            }
        });
        self.0.picture.add_controller(click);
    }

    fn step(&self, delta: isize) {
        let target = self.0.current.get() as isize + delta;
        if target >= 0 && (target as usize) < self.0.pages.len() {
            self.go_to(target as usize);
        }
    }

    fn go_to(&self, page: usize) {
        let n = self.0.pages.len();
        let page = page.min(n - 1);
        self.0.current.set(page);

        // Keep only the neighbours decoded.
        self.0.textures.borrow_mut().retain(|&k, _| k.abs_diff(page) <= KEEP_DECODED);

        // Ask for what is missing: this page, then the next, then the previous.
        let mut want = Vec::new();
        for p in [Some(page), page.checked_add(1).filter(|&p| p < n), page.checked_sub(1)].into_iter().flatten() {
            let have = self.0.textures.borrow().contains_key(&p) || self.0.errors.borrow().contains_key(&p);
            if !have {
                want.push(p);
            }
        }
        // Pages already on their way are asked again: the worker drops the rest of an older
        // request, so this is the only way not to lose them.
        if !want.is_empty() {
            if let Some(tx) = self.0.requests.borrow().as_ref() {
                let _ = tx.send_blocking(want);
            }
        }

        self.0.syncing.set(true);
        self.0.scale.set_value((page + 1) as f64);
        self.0.syncing.set(false);
        self.0.counter.set_label(&format!("{} / {n}", page + 1));
        let (back, forward) = if self.0.right_to_left { (&self.0.next, &self.0.prev) } else { (&self.0.prev, &self.0.next) };
        back.set_sensitive(page > 0);
        forward.set_sensitive(page + 1 < n);
        self.show_current();
    }

    fn show_current(&self) {
        let page = self.0.current.get();
        let texture = self.0.textures.borrow().get(&page).cloned();
        let error = self.0.errors.borrow().get(&page).cloned();
        match (texture, error) {
            (Some(t), _) => {
                self.0.picture.set_paintable(Some(&t));
                self.0.picture.set_opacity(1.0);
                self.0.spinner.set_visible(false);
                self.0.spinner.stop();
                self.0.error.set_visible(false);
            }
            (None, Some(e)) => {
                self.0.picture.set_paintable(gdk::Paintable::NONE);
                self.0.spinner.set_visible(false);
                self.0.spinner.stop();
                self.0.error.set_label(&gettext_f("Cannot show page {n}: {error}", &[("n", &(page + 1).to_string()), ("error", &e)]));
                self.0.error.set_visible(true);
            }
            (None, None) => {
                // Keep the previous page, dimmed, until this one arrives.
                self.0.picture.set_opacity(0.4);
                self.0.spinner.set_visible(true);
                self.0.spinner.start();
                self.0.error.set_visible(false);
            }
        }
    }
}

impl View for ComicView {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.0.info_button.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        Some(self.0.description.clone())
    }

    fn key_pressed(&self, key: gdk::Key, _state: gdk::ModifierType) -> KeyResult {
        let last = self.0.pages.len() - 1;
        match key {
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => self.step(1),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => self.step(-1),
            gdk::Key::Home | gdk::Key::KP_Home => self.go_to(0),
            gdk::Key::End | gdk::Key::KP_End => self.go_to(last),
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }

    fn unload(&self) {
        // Closing the channel ends the worker thread.
        self.0.requests.take();
        self.0.textures.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comic_info() {
        let info = ComicInfo::parse(
            "<?xml version=\"1.0\"?><ComicInfo><Series>Saga</Series><Number>3</Number><Writer>Brian K. Vaughan</Writer>\
             <Year>2012</Year><Month>5</Month><Manga>YesAndRightToLeft</Manga><LanguageISO>it</LanguageISO></ComicInfo>",
        );
        assert_eq!(info.headline().as_deref(), Some("Saga #3"));
        assert!(info.right_to_left);
        assert!(info.rows.contains(&("Date".to_string(), "05/2012".to_string())));
        assert!(info.rows.contains(&("Language".to_string(), "Italian".to_string())));
    }
}
