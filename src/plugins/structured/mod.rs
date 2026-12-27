//! Plugin: structured data (JSON, YAML, TOML, XML) as a collapsible tree.
//!
//! The file is parsed once in a worker thread into a flat arena (`doc.rs`). The tree is a
//! `gtk::ListView` over a `gtk::TreeListModel` whose child models (`NodeList`) are views of
//! that arena: a GTK object exists only for the rows on screen, and a container with
//! thousands of children is split into groups of `CHUNK` (`[0 … 999]`), so expanding it
//! never creates more than `CHUNK` rows.
//!
//! The header switches to the text of the file (the built-in text viewer). A file that does
//! not parse opens in the text view, at the line of the error.
//!
//! Keys: Ctrl+F or / search, ← / → collapse / expand, Ctrl+C copy the value,
//! Ctrl+Shift+C copy the path (`a.b[3].c`, `/a/b[2]/@c` for XML).

mod doc;
mod parse;

use crate::i18n::{gettext, gettext_f, grouped, ngettext_n};
use super::{LocalBoxFuture, Plugin};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use doc::{Doc, Format, KeyKind, Kind};
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Above this size the file goes to the built-in text viewer.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Most rows a container expands into; bigger ones are split into groups.
const CHUNK: u32 = 1000;
/// Most search results listed.
const MAX_RESULTS: usize = 5000;
/// Characters of a value shown in its row (the tooltip has more).
const SHOWN_CHARS: usize = 240;
const TOOLTIP_CHARS: usize = 4000;
/// Rows opened automatically when the file is shown.
const AUTO_EXPAND_ROWS: u32 = 60;

pub struct StructuredPlugin;

impl Plugin for StructuredPlugin {
    fn manifest(&self) -> Manifest {
        // Exact types: SVG, XHTML, RSS, DOCX parts… are subtypes of XML but have their own
        // preview. The JSON and XML dialects worth a tree are listed one by one.
        Manifest::new(
            "structured",
            &[
                "application/json",
                "application/geo+json",
                "application/ld+json",
                "application/schema+json",
                "application/manifest+json",
                "application/x-ipynb+json",
                "application/yaml",
                "application/x-yaml",
                "text/yaml",
                "text/x-yaml",
                "application/toml",
                "text/x-toml",
                "application/xml",
                "text/xml",
                "application/xslt+xml",
                "application/gpx+xml",
                "application/vnd.google-earth.kml+xml",
            ],
            &["json", "geojson", "ipynb", "har", "webmanifest", "yaml", "yml", "toml", "xml", "xsd", "xsl", "xslt", "gpx", "kml", "plist"],
            50,
        )
        .exact_types()
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let format = format_of(&meta).ok_or_else(|| anyhow::anyhow!("unknown format"))?;
            if meta.size > MAX_BYTES {
                anyhow::bail!("file too large for the tree ({})", glib::format_size(meta.size));
            }
            let path = meta.path.clone();
            let parsed = gio::spawn_blocking(move || -> anyhow::Result<Result<Doc, parse::SyntaxError>> {
                let text = std::fs::read_to_string(&path)?;
                Ok(parse::parse(&text, format))
            })
            .await
            .map_err(|_| anyhow::anyhow!("the parser panicked"))??;
            let view: Box<dyn View> = match parsed {
                Ok(doc) => Box::new(StructuredView::new(meta, host, format, Ok(Arc::new(doc)))),
                Err(e) => Box::new(StructuredView::new(meta, host, format, Err(e))),
            };
            Ok(view)
        })
    }
}

fn format_of(meta: &FileMeta) -> Option<Format> {
    match meta.extension.to_ascii_lowercase().as_str() {
        "json" | "geojson" | "ipynb" | "har" | "webmanifest" => return Some(Format::Json),
        "yaml" | "yml" => return Some(Format::Yaml),
        "toml" => return Some(Format::Toml),
        "xml" | "xsd" | "xsl" | "xslt" | "gpx" | "kml" | "plist" => return Some(Format::Xml),
        _ => {}
    }
    let m = meta.mime.as_str();
    if m.ends_with("json") {
        Some(Format::Json)
    } else if m.ends_with("yaml") {
        Some(Format::Yaml)
    } else if m.ends_with("toml") {
        Some(Format::Toml)
    } else if m.ends_with("xml") {
        Some(Format::Xml)
    } else {
        None
    }
}

// ───────────────────────────── list model ─────────────────────────────

/// What a row shows: a node, or a group of the children of a big container.
#[derive(Debug, Clone, Copy)]
enum Entry {
    Node(u32),
    Group { parent: u32, start: u32, len: u32 },
}

#[derive(Clone)]
enum Source {
    /// Children `start..start+len` of `parent`, grouped when there are more than `CHUNK`.
    Range { parent: u32, start: u32, len: u32 },
    /// Search results, or a scalar root.
    Ids(Rc<[u32]>),
}

/// Size of the groups a run of `len` children is split into (1 = no groups).
fn group_step(len: u32) -> u64 {
    if len <= CHUNK {
        return 1;
    }
    let mut step = CHUNK as u64;
    while len as u64 > step * CHUNK as u64 {
        step *= CHUNK as u64;
    }
    step
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct NodeList {
        pub(super) doc: OnceCell<Arc<Doc>>,
        pub(super) source: OnceCell<Source>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NodeList {
        const NAME: &'static str = "SbirciaNodeList";
        type Type = super::NodeList;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for NodeList {}

    impl ListModelImpl for NodeList {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            match self.source.get() {
                Some(Source::Range { len, .. }) => {
                    let step = group_step(*len);
                    (*len as u64).div_ceil(step) as u32
                }
                Some(Source::Ids(ids)) => ids.len() as u32,
                None => 0,
            }
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let entry = match self.source.get()? {
                &Source::Range { parent, start, len } => {
                    let step = group_step(len);
                    if step == 1 {
                        let children = self.doc.get()?.children_of(parent);
                        Entry::Node(*children.get((start + position) as usize)?)
                    } else {
                        let offset = position as u64 * step;
                        if offset >= len as u64 {
                            return None;
                        }
                        let n = step.min(len as u64 - offset) as u32;
                        Entry::Group { parent, start: start + offset as u32, len: n }
                    }
                }
                Source::Ids(ids) => Entry::Node(*ids.get(position as usize)?),
            };
            Some(glib::BoxedAnyObject::new(entry).upcast())
        }
    }
}

glib::wrapper! {
    pub struct NodeList(ObjectSubclass<imp::NodeList>) @implements gio::ListModel;
}

impl NodeList {
    fn new(doc: &Arc<Doc>, source: Source) -> Self {
        let list: Self = glib::Object::new();
        let _ = list.imp().doc.set(doc.clone());
        let _ = list.imp().source.set(source);
        list
    }

    fn children(doc: &Arc<Doc>, entry: Entry) -> Option<Self> {
        match entry {
            Entry::Node(id) => {
                let n = doc.child_count(id);
                (n > 0).then(|| Self::new(doc, Source::Range { parent: id, start: 0, len: n }))
            }
            Entry::Group { parent, start, len } => Some(Self::new(doc, Source::Range { parent, start, len })),
        }
    }
}

fn entry_of(obj: &glib::Object) -> Option<Entry> {
    let item = match obj.downcast_ref::<gtk::TreeListRow>() {
        Some(row) => row.item()?,
        None => obj.clone(),
    };
    let boxed = item.downcast_ref::<glib::BoxedAnyObject>()?;
    let entry = *boxed.borrow::<Entry>();
    Some(entry)
}

/// Rows an entry expands into (what the auto-expansion budget counts).
fn expanded_rows(doc: &Doc, entry: Entry) -> u32 {
    let len = match entry {
        Entry::Node(id) => doc.child_count(id),
        Entry::Group { len, .. } => len,
    };
    (len as u64).div_ceil(group_step(len)) as u32
}

// ───────────────────────────── view ─────────────────────────────

struct Inner {
    meta: FileMeta,
    host: Host,
    format: Format,
    doc: Option<Arc<Doc>>,
    error: Option<parse::SyntaxError>,
    root: gtk::Box,
    stack: gtk::Stack,
    /// The tree page: search bar + list (or "no results").
    tree_stack: gtk::Stack,
    search: gtk::SearchEntry,
    results_note: gtk::Label,
    list: gtk::ListView,
    selection: gtk::SingleSelection,
    tree_button: gtk::ToggleButton,
    text_button: gtk::ToggleButton,
    switcher: gtk::Box,
    /// The text page, built the first time it is shown.
    text_built: Cell<bool>,
    source_view: RefCell<Option<sourceview5::View>>,
    search_mode: Cell<bool>,
    /// Discards the results of a search that is no longer the latest.
    search_generation: Cell<u64>,
}

#[derive(Clone)]
struct StructuredView(Rc<Inner>);

impl StructuredView {
    fn new(meta: FileMeta, host: Host, format: Format, parsed: Result<Arc<Doc>, parse::SyntaxError>) -> Self {
        install_css();
        let (doc, error) = match parsed {
            Ok(d) => (Some(d), None),
            Err(e) => (None, Some(e)),
        };

        let search = gtk::SearchEntry::builder().placeholder_text(gettext("Search keys and values (Ctrl+F)")).hexpand(true).build();
        let results_note = gtk::Label::builder().visible(false).build();
        results_note.add_css_class("caption");
        results_note.add_css_class("dim-label");
        let search_bar = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).build();
        search_bar.append(&search);
        search_bar.append(&results_note);

        let selection = gtk::SingleSelection::builder().autoselect(false).can_unselect(true).build();
        let list = gtk::ListView::builder().model(&selection).build();
        list.add_css_class("sbircia-tree");
        let scroller = gtk::ScrolledWindow::builder().child(&list).hexpand(true).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();

        let tree_stack = gtk::Stack::new();
        tree_stack.add_named(&scroller, Some("list"));
        tree_stack.add_named(&adw::StatusPage::builder().icon_name("system-search-symbolic").title(gettext("No results")).build(), Some("no-results"));
        let tree_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tree_page.append(&search_bar);
        tree_page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        tree_page.append(&tree_stack);

        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(120).vexpand(true).build();
        stack.add_named(&tree_page, Some("tree"));

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if let Some(e) = &error {
            let banner = // Translators: {format} is JSON, YAML, TOML or XML; {error} says what is wrong and where.
            adw::Banner::new(&gettext_f("Invalid {format} — {error}", &[("format", format.name()), ("error", &e.to_string())]));
            banner.set_revealed(true);
            root.append(&banner);
        }
        root.append(&stack);

        let tree_button = gtk::ToggleButton::builder().icon_name("view-list-symbolic").tooltip_text(gettext("Tree")).active(true).build();
        let text_button = gtk::ToggleButton::builder().icon_name("text-x-generic-symbolic").tooltip_text(gettext("Text")).group(&tree_button).build();
        let switcher = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switcher.add_css_class("linked");
        switcher.append(&tree_button);
        switcher.append(&text_button);

        let this = Self(Rc::new(Inner {
            meta,
            host,
            format,
            doc,
            error,
            root,
            stack,
            tree_stack,
            search,
            results_note,
            list,
            selection,
            tree_button,
            text_button,
            switcher,
            text_built: Cell::new(false),
            source_view: RefCell::new(None),
            search_mode: Cell::new(false),
            search_generation: Cell::new(0),
        }));
        this.setup_factory();
        this.setup_actions();
        this.setup_signals();
        if this.0.doc.is_some() {
            this.show_tree();
        } else {
            this.0.tree_button.set_sensitive(false);
            this.0.text_button.set_active(true);
        }
        this
    }

    fn weak(&self) -> std::rc::Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    // ── model ──

    fn tree_model(&self, top: NodeList) -> gtk::TreeListModel {
        let doc = self.0.doc.clone().expect("tree without document");
        gtk::TreeListModel::new(top, false, false, move |obj| {
            let entry = entry_of(obj)?;
            NodeList::children(&doc, entry).map(|l| l.upcast())
        })
    }

    fn show_tree(&self) {
        let Some(doc) = self.0.doc.clone() else { return };
        self.0.search_mode.set(false);
        self.0.results_note.set_visible(false);
        let top = if doc.node(doc.root).kind.is_container() {
            NodeList::new(&doc, Source::Range { parent: doc.root, start: 0, len: doc.child_count(doc.root) })
        } else {
            NodeList::new(&doc, Source::Ids(Rc::from([doc.root])))
        };
        let model = self.tree_model(top);
        self.0.selection.set_model(Some(&model));
        self.0.tree_stack.set_visible_child_name("list");

        // Open the first levels while they are small; a single top row always.
        if model.n_items() == 1 {
            if let Some(row) = model.item(0).and_downcast::<gtk::TreeListRow>() {
                row.set_expanded(true);
            }
        }
        let mut i = 0;
        while i < model.n_items().min(AUTO_EXPAND_ROWS) {
            if let Some(row) = model.item(i).and_downcast::<gtk::TreeListRow>() {
                if row.is_expandable() && !row.is_expanded() {
                    let extra = row.item().and_then(|o| entry_of(&o)).map_or(u32::MAX, |e| expanded_rows(&doc, e));
                    if model.n_items().saturating_add(extra) <= AUTO_EXPAND_ROWS {
                        row.set_expanded(true);
                    }
                }
            }
            i += 1;
        }
    }

    fn run_search(&self, query: String) {
        let Some(doc) = self.0.doc.clone() else { return };
        if query.is_empty() {
            self.0.search_generation.set(self.0.search_generation.get() + 1);
            self.show_tree();
            return;
        }
        let generation = self.0.search_generation.get() + 1;
        self.0.search_generation.set(generation);
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let d = doc.clone();
            let Ok((found, more)) = gio::spawn_blocking(move || d.search(&query, MAX_RESULTS)).await else { return };
            let Some(this) = weak.upgrade().map(StructuredView) else { return };
            if this.0.search_generation.get() != generation {
                return;
            }
            this.0.search_mode.set(true);
            let note = &this.0.results_note;
            note.set_label(&if more {
                gettext_f("first {n} results", &[("n", &grouped(MAX_RESULTS as u64))])
            } else {
                ngettext_n("{n} result", "{n} results", found.len() as u64)
            });
            note.set_visible(!found.is_empty());
            let empty = found.is_empty();
            let model = this.tree_model(NodeList::new(&doc, Source::Ids(Rc::from(found))));
            this.0.selection.set_model(Some(&model));
            this.0.tree_stack.set_visible_child_name(if empty { "no-results" } else { "list" });
        });
    }

    fn selected_node(&self) -> Option<u32> {
        match entry_of(&self.0.selection.selected_item()?)? {
            Entry::Node(id) => Some(id),
            Entry::Group { .. } => None,
        }
    }

    // ── rows ──

    fn setup_factory(&self) {
        let factory = gtk::SignalListItemFactory::new();
        let weak = self.weak();
        factory.connect_setup(move |_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let key = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::Middle).build();
            let chip = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).single_line_mode(true).build();
            let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            hbox.append(&key);
            hbox.append(&chip);
            let expander = gtk::TreeExpander::builder().child(&hbox).indent_for_icon(true).build();

            // Right click: copy menu.
            let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            let weak = weak.clone();
            let list_item = item.downgrade();
            click.connect_pressed(move |gesture, _, x, y| {
                let (Some(inner), Some(item)) = (weak.upgrade(), list_item.upgrade()) else { return };
                let Some(Entry::Node(id)) = item.item().and_then(|o| entry_of(&o)) else { return };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                inner.selection.set_selected(item.position());
                let menu = gio::Menu::new();
                for (label, action) in [(gettext("Copy value"), "tree.copy-value"), (gettext("Copy path"), "tree.copy-path")] {
                    let mi = gio::MenuItem::new(Some(&label), None);
                    mi.set_action_and_target_value(Some(action), Some(&id.to_variant()));
                    menu.append_item(&mi);
                }
                let widget = gesture.widget().unwrap();
                let popover = gtk::PopoverMenu::from_model(Some(&menu));
                popover.set_parent(&widget);
                popover.set_has_arrow(false);
                popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popover.connect_closed(|p| {
                    let p = p.clone();
                    glib::idle_add_local_once(move || p.unparent());
                });
                popover.popup();
            });
            expander.add_controller(click);
            item.set_child(Some(&expander));
        });

        let weak = self.weak();
        factory.connect_bind(move |_, obj| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(doc) = inner.doc.as_ref() else { return };
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(row) = item.item().and_downcast::<gtk::TreeListRow>() else { return };
            let Some(entry) = entry_of(row.upcast_ref()) else { return };
            let expander = item.child().and_downcast::<gtk::TreeExpander>().unwrap();
            expander.set_list_row(Some(&row));
            let hbox = expander.child().unwrap();
            let key = hbox.first_child().and_downcast::<gtk::Label>().unwrap();
            let chip = key.next_sibling().and_downcast::<gtk::Label>().unwrap();
            let as_path = inner.search_mode.get() && row.depth() == 0;
            bind_row(doc, entry, as_path, &key, &chip);
        });
        self.0.list.set_factory(Some(&factory));
    }

    // ── actions ──

    fn setup_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        for (name, path) in [("copy-value", false), ("copy-path", true)] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::UINT32));
            let weak = self.weak();
            action.connect_activate(move |_, param| {
                let (Some(inner), Some(id)) = (weak.upgrade(), param.and_then(|p| p.get::<u32>())) else { return };
                StructuredView(inner).copy(id, path);
            });
            group.add_action(&action);
        }
        self.0.root.insert_action_group("tree", Some(&group));
    }

    fn copy(&self, id: u32, path: bool) {
        let Some(doc) = self.0.doc.as_ref() else { return };
        let text = if path { doc.path(id) } else { doc.copy_text(id) };
        self.0.root.clipboard().set_text(&text);
        self.0.host.notify(&if path { gettext("Path copied") } else { gettext("Value copied") });
    }

    fn setup_signals(&self) {
        let weak = self.weak();
        self.0.list.connect_activate(move |_, position| {
            let Some(inner) = weak.upgrade() else { return };
            if let Some(row) = inner.selection.item(position).and_downcast::<gtk::TreeListRow>() {
                row.set_expanded(!row.is_expanded());
            }
        });

        let weak = self.weak();
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Default::default();
        self.0.search.connect_changed(move |entry| {
            if let Some(id) = pending.take() {
                id.remove();
            }
            let weak = weak.clone();
            let pending2 = pending.clone();
            let query = entry.text().to_string();
            let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                pending2.take();
                if let Some(inner) = weak.upgrade() {
                    StructuredView(inner).run_search(query);
                }
            });
            pending.replace(Some(id));
        });

        let weak = self.weak();
        self.0.text_button.connect_toggled(move |b| {
            let Some(this) = weak.upgrade().map(StructuredView) else { return };
            if b.is_active() {
                this.show_text();
            } else {
                this.0.stack.set_visible_child_name("tree");
            }
        });
    }

    // ── text ──

    fn show_text(&self) {
        if self.0.text_built.replace(true) {
            self.0.stack.set_visible_child_name("text");
            return;
        }
        let loading = crate::render::status_widget(&gettext("Loading the text…"), &self.0.meta.name);
        self.0.stack.add_named(&loading, Some("loading"));
        self.0.stack.set_visible_child_name("loading");

        let path = self.0.meta.path.clone();
        let doc = self.0.doc.clone();
        let format = self.0.format;
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || -> std::io::Result<(String, Option<String>)> {
                let text = crate::render::read_text(&path)?;
                let limit = glib::format_size(crate::render::TEXT_LIMIT);
                // A minified JSON is one huge line: unreadable, and slow for a text view.
                let longest = text.lines().map(str::len).max().unwrap_or(0);
                if let (Format::Json, Some(doc), true) = (format, doc.as_ref(), longest > 4000) {
                    let mut pretty = String::new();
                    let complete = doc.write_json(doc.root, &mut pretty, crate::render::TEXT_LIMIT as usize);
                    let note = if complete {
                        gettext("JSON on a single line: shown reformatted")
                    } else {
                        gettext_f("JSON on a single line: the first {size} shown reformatted", &[("size", &limit)])
                    };
                    return Ok((pretty, Some(note)));
                }
                let truncated = std::fs::metadata(&path).is_ok_and(|m| m.len() > crate::render::TEXT_LIMIT);
                Ok((text, truncated.then(|| gettext_f("Showing the first {size} of the file", &[("size", &limit)]))))
            })
            .await;
            let Some(this) = weak.upgrade().map(StructuredView) else { return };
            let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
            match result {
                Ok(Ok((content, note))) => {
                    if let Some(note) = note {
                        let note = gtk::Label::builder().label(&note).margin_top(6).margin_bottom(6).build();
                        note.add_css_class("caption");
                        note.add_css_class("dim-label");
                        page.append(&note);
                        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                    }
                    let (widget, view) = crate::render::text_view(&content, None, &this.0.meta);
                    page.append(&widget);
                    if let Some(line) = this.0.error.as_ref().and_then(|e| e.line) {
                        go_to_line(&view, line, this.0.error.as_ref().and_then(|e| e.column).unwrap_or(1));
                    }
                    this.0.source_view.replace(Some(view));
                }
                _ => page.append(&crate::render::status_widget(&gettext("Cannot read the file"), &this.0.meta.name)),
            }
            this.0.stack.add_named(&page, Some("text"));
            if this.0.text_button.is_active() {
                this.0.stack.set_visible_child_name("text");
            }
            this.0.stack.remove(&loading);
        });
    }

    // ── keyboard ──

    fn collapse_or_parent(&self) {
        let Some(row) = self.0.selection.selected_item().and_downcast::<gtk::TreeListRow>() else { return };
        if row.is_expanded() {
            row.set_expanded(false);
        } else if let Some(parent) = row.parent() {
            self.focus_row(parent.position());
        }
    }

    fn expand_or_child(&self) {
        let pos = self.0.selection.selected();
        let Some(row) = self.0.selection.item(pos).and_downcast::<gtk::TreeListRow>() else { return };
        if !row.is_expandable() {
            return;
        }
        if row.is_expanded() {
            self.focus_row(pos + 1);
        } else {
            row.set_expanded(true);
        }
    }

    fn focus_row(&self, position: u32) {
        self.0.list.scroll_to(position, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
    }

    fn focus_list(&self) {
        if self.0.selection.n_items() == 0 {
            return;
        }
        let pos = match self.0.selection.selected() {
            gtk::INVALID_LIST_POSITION => 0,
            p => p,
        };
        self.focus_row(pos);
    }

    fn tree_shown(&self) -> bool {
        self.0.tree_button.is_active()
    }
}

/// Fill a row: key (name, index, attribute, or the path in search results) and value chip.
fn bind_row(doc: &Doc, entry: Entry, as_path: bool, key: &gtk::Label, chip: &gtk::Label) {
    let (id, n) = match entry {
        Entry::Group { start, len, .. } => {
            key.set_label(&format!("[{} … {}]", start, start + len - 1));
            key.set_css_classes(&["sbircia-index"]);
            key.set_visible(true);
            chip.set_label(&ngettext_n("{n} item", "{n} items", len as u64));
            chip.set_css_classes(&["sbircia-chip", "sbircia-array"]);
            chip.set_tooltip_text(None);
            return;
        }
        Entry::Node(id) => (id, doc.node(id)),
    };

    key.set_visible(true);
    if as_path {
        key.set_label(&doc.path(id));
        key.set_css_classes(&["sbircia-key", "sbircia-path"]);
    } else {
        match n.key_kind {
            KeyKind::Name if n.kind == Kind::Element || (doc.format == Format::Xml && n.kind == Kind::String) => {
                key.set_label(doc.key(id));
                key.set_css_classes(&["sbircia-element"]);
            }
            KeyKind::Name => {
                key.set_label(doc.key(id));
                key.set_css_classes(&["sbircia-key"]);
            }
            KeyKind::Attr => {
                key.set_label(&format!("@{}", doc.key(id)));
                key.set_css_classes(&["sbircia-attr"]);
            }
            KeyKind::Index => {
                key.set_label(&n.key.0.to_string());
                key.set_css_classes(&["sbircia-index"]);
            }
            KeyKind::None => key.set_visible(false),
        }
    }

    let count = doc.child_count(id) as usize;
    let (text, class) = match n.kind {
        // Translators: an object, an array or an XML element with nothing inside.
        Kind::Object => (if count == 0 { format!("{{ }} {}", gettext("empty")) } else { format!("{{ }} {}", ngettext_n("{n} key", "{n} keys", count as u64)) }, "sbircia-object"),
        Kind::Array => (if count == 0 { format!("[ ] {}", gettext("empty")) } else { format!("[ ] {}", ngettext_n("{n} item", "{n} items", count as u64)) }, "sbircia-array"),
        Kind::Element => (if count == 0 { gettext("empty") } else { ngettext_n("{n} node", "{n} nodes", count as u64) }, "sbircia-object"),
        // Translators: a string with no characters.
        Kind::String | Kind::Text if doc.value(id).is_empty() => (gettext("empty string"), "sbircia-null"),
        Kind::String => (shown(doc.value(id)), "sbircia-string"),
        Kind::Text => (shown(doc.value(id)), "sbircia-text"),
        Kind::Number => (doc.value(id).to_string(), "sbircia-number"),
        Kind::Bool => (doc.value(id).to_string(), "sbircia-bool"),
        Kind::Null => (doc.value(id).to_string(), "sbircia-null"),
        Kind::Date => (doc.value(id).to_string(), "sbircia-date"),
    };
    chip.set_label(&text);
    chip.set_css_classes(&["sbircia-chip", class]);
    let value = doc.value(id);
    if value.chars().count() > SHOWN_CHARS || value.contains('\n') {
        let mut tip: String = value.chars().take(TOOLTIP_CHARS).collect();
        if tip.len() < value.len() {
            tip.push('…');
        }
        chip.set_tooltip_text(Some(&tip));
    } else {
        chip.set_tooltip_text(None);
    }
}

/// One line, at most `SHOWN_CHARS` characters.
fn shown(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(SHOWN_CHARS * 4));
    for (i, c) in value.chars().enumerate() {
        if i == SHOWN_CHARS {
            out.push('…');
            break;
        }
        out.push(match c {
            '\n' => '⏎',
            '\t' | '\r' => ' ',
            c => c,
        });
    }
    out
}

fn go_to_line(view: &sourceview5::View, line: usize, column: usize) {
    let buffer = view.buffer();
    let Some(mut iter) = buffer.iter_at_line(line.saturating_sub(1) as i32) else { return };
    let mut end = iter;
    if !end.ends_line() {
        end.forward_to_line_end();
    }
    iter.forward_chars(column.saturating_sub(1).min(end.line_offset() as usize) as i32);
    buffer.place_cursor(&iter);
    // The line stays marked even without focus (the current-line highlight needs it).
    let line_start = buffer.iter_at_line(line.saturating_sub(1) as i32);
    if let Some(start) = line_start {
        let tag = buffer.create_tag(None, &[("paragraph-background-rgba", &gdk::RGBA::new(0.88, 0.11, 0.14, 0.16))]);
        if let Some(tag) = tag {
            let mut next = start;
            next.forward_line();
            buffer.apply_tag(&tag, &start, &next);
        }
    }
    let mark = buffer.create_mark(None, &iter, true);
    // Scroll once the view is on screen: before, it has no size to scroll in.
    let handler: Rc<Cell<Option<glib::SignalHandlerId>>> = Default::default();
    let h = handler.clone();
    let id = view.connect_map(move |view| {
        if let Some(id) = h.take() {
            view.disconnect(id);
        }
        let (view, mark) = (view.clone(), mark.clone());
        glib::idle_add_local_once(move || view.scroll_to_mark(&mark, 0.0, true, 0.0, 0.3));
    });
    handler.set(Some(id));
}

impl View for StructuredView {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.0.switcher.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        let name = self.0.format.name();
        Some(match &self.0.doc {
            Some(doc) => format!("{name} · {}", ngettext_n("{n} value", "{n} values", doc.value_count() as u64)),
            None => gettext_f("Invalid {format}", &[("format", name)]),
        })
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let host = &self.0.host;
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);

        if !self.tree_shown() {
            let in_text = self.0.source_view.borrow().as_ref().is_some_and(|v| host.has_focus_in(v));
            if in_text && ctrl && matches!(key, gdk::Key::c | gdk::Key::a) {
                return KeyResult::PassThrough;
            }
            if ctrl && key == gdk::Key::f && self.0.doc.is_some() {
                self.0.tree_button.set_active(true);
                self.0.search.grab_focus();
                return KeyResult::Handled;
            }
            return KeyResult::Ignored;
        }

        let in_search = host.has_focus_in(&self.0.search);
        let in_list = host.has_focus_in(&self.0.list);
        if (ctrl && key == gdk::Key::f) || (key == gdk::Key::slash && !in_search) {
            self.0.search.grab_focus();
            return KeyResult::Handled;
        }
        if in_search {
            return match key {
                gdk::Key::Escape if !self.0.search.text().is_empty() => {
                    self.0.search.set_text("");
                    KeyResult::Handled
                }
                gdk::Key::Escape => {
                    host.release_focus();
                    KeyResult::Handled
                }
                gdk::Key::Down | gdk::Key::Return | gdk::Key::KP_Enter => {
                    self.focus_list();
                    KeyResult::Handled
                }
                _ => KeyResult::PassThrough,
            };
        }
        if ctrl && matches!(key, gdk::Key::c | gdk::Key::C) {
            if let Some(id) = self.selected_node() {
                self.copy(id, shift);
                return KeyResult::Handled;
            }
        }
        if in_list {
            return match key {
                gdk::Key::Escape => {
                    host.release_focus();
                    KeyResult::Handled
                }
                gdk::Key::Left | gdk::Key::BackSpace => {
                    self.collapse_or_parent();
                    KeyResult::Handled
                }
                gdk::Key::Right => {
                    self.expand_or_child();
                    KeyResult::Handled
                }
                gdk::Key::Up
                | gdk::Key::Down
                | gdk::Key::Page_Up
                | gdk::Key::Page_Down
                | gdk::Key::Home
                | gdk::Key::End
                | gdk::Key::Return
                | gdk::Key::KP_Enter
                | gdk::Key::Tab
                | gdk::Key::ISO_Left_Tab
                | gdk::Key::Menu => KeyResult::PassThrough,
                _ => KeyResult::Ignored,
            };
        }
        KeyResult::Ignored
    }
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-tree { background: transparent; }
             .sbircia-tree > row { padding: 3px 10px; border-radius: 8px; margin: 0 6px; }
             .sbircia-key { font-weight: 600; }
             .sbircia-path { font-family: monospace; font-weight: normal; font-size: 0.92em; }
             .sbircia-index { font-feature-settings: 'tnum'; font-size: 0.9em; opacity: 0.55; }
             .sbircia-attr { color: mix(@purple_3, @window_fg_color, 0.45); }
             .sbircia-element { font-weight: 600; padding: 0 9px; border-radius: 6px;
                                background: alpha(@blue_3, 0.16); color: mix(@blue_4, @window_fg_color, 0.45); }
             .sbircia-chip { padding: 1px 9px; border-radius: 999px; font-size: 0.95em; }
             .sbircia-string { background: alpha(@green_3, 0.2); }
             .sbircia-text { background: alpha(@green_3, 0.12); font-style: italic; }
             .sbircia-number { background: alpha(@blue_3, 0.2); font-feature-settings: 'tnum'; }
             .sbircia-bool { background: alpha(@red_2, 0.2); }
             .sbircia-null { background: alpha(currentColor, 0.07); font-style: italic; opacity: 0.75; }
             .sbircia-date { background: alpha(@brown_2, 0.25); font-feature-settings: 'tnum'; }
             .sbircia-object { background: alpha(@orange_2, 0.22); font-size: 0.88em; }
             .sbircia-array { background: alpha(@yellow_3, 0.25); font-size: 0.88em; }",
        );
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::doc::{Format, Kind};
    use super::parse::parse;

    fn texts(doc: &super::Doc, id: u32) -> Vec<(String, String)> {
        doc.children_of(id).iter().map(|&c| (doc.key(c).to_string(), doc.value(c).to_string())).collect()
    }

    #[test]
    fn json_tree_and_paths() {
        let doc = parse(r#"{"a": {"b": [1, 2.5, {"c": "x"}]}, "weird key": null, "t": true}"#, Format::Json).unwrap();
        let root = doc.root;
        assert_eq!(doc.child_count(root), 3);
        let a = doc.children_of(root)[0];
        let b = doc.children_of(a)[0];
        assert_eq!(doc.node(b).kind, Kind::Array);
        let items = doc.children_of(b);
        assert_eq!(doc.value(items[0]), "1");
        assert_eq!(doc.value(items[1]), "2.5");
        let c = doc.children_of(items[2])[0];
        assert_eq!(doc.path(c), "a.b[2].c");
        assert_eq!(doc.path(doc.children_of(root)[1]), "[\"weird key\"]");
        assert_eq!(doc.value_count(), 8);
        let (found, more) = doc.search("X", 10);
        assert_eq!((found, more), (vec![c], false));
        let mut out = String::new();
        doc.write_json(items[2], &mut out, usize::MAX);
        assert_eq!(out, "{\n  \"c\": \"x\"\n}");
    }

    #[test]
    fn json_error_position() {
        let e = parse("{\n  \"a\": 1,\n  \"b\": }", Format::Json).unwrap_err();
        assert_eq!(e.line, Some(3));
        assert!(e.column.is_some());
    }

    #[test]
    fn toml_with_dates() {
        let doc = parse("title = \"x\"\n[owner]\nborn = 1979-05-27T07:32:00Z\nn = 3\n", Format::Toml).unwrap();
        let owner = doc.children_of(doc.root)[1];
        let born = doc.children_of(owner)[0];
        assert_eq!(doc.node(born).kind, Kind::Date);
        assert_eq!(doc.value(born), "1979-05-27T07:32:00Z");
        let e = parse("a = \nb = 2", Format::Toml).unwrap_err();
        assert_eq!(e.line, Some(1));
    }

    #[test]
    fn yaml_types_anchors_documents() {
        let doc = parse("base: &b {x: 1}\nother: *b\nlist: [yes, ~, 0x1F, 3.5, '12', 2024-05-01]\n", Format::Yaml).unwrap();
        let top = doc.children_of(doc.root);
        assert_eq!(doc.child_count(top[1]), 1, "alias shares the anchored mapping");
        let kinds: Vec<Kind> = doc.children_of(top[2]).iter().map(|&c| doc.node(c).kind).collect();
        assert_eq!(kinds, [Kind::String, Kind::Null, Kind::Number, Kind::Number, Kind::String, Kind::Date]);
        let multi = parse("a: 1\n---\nb: 2\n", Format::Yaml).unwrap();
        assert_eq!(multi.child_count(multi.root), 2);
        let e = parse("a: [1, 2\nb: 3", Format::Yaml).unwrap_err();
        assert!(e.line.is_some());
    }

    #[test]
    fn xml_elements_attributes_text() {
        let doc = parse(
            "<?xml version=\"1.0\"?>\n<catalog><book id=\"b1\"><title>A &amp; B</title><p>x <b>y</b> z</p></book><book id=\"b2\"/></catalog>",
            Format::Xml,
        )
        .unwrap();
        let catalog = doc.children_of(doc.root)[0];
        assert_eq!(doc.key(catalog), "catalog");
        let books = doc.children_of(catalog);
        assert_eq!(texts(&doc, books[0])[..2], [("id".into(), "b1".into()), ("title".into(), "A & B".into())]);
        let p = doc.children_of(books[0])[2];
        assert_eq!(doc.child_count(p), 3, "mixed content keeps its text runs");
        assert_eq!(doc.path(doc.children_of(books[1])[0]), "/catalog/book[2]/@id");
        let e = parse("<a>\n<b></a>", Format::Xml).unwrap_err();
        assert_eq!(e.line, Some(2));
    }

    #[test]
    fn big_arrays_are_grouped() {
        assert_eq!(super::group_step(1000), 1);
        assert_eq!(super::group_step(1001), 1000);
        assert_eq!(super::group_step(1_000_000), 1000);
        assert_eq!(super::group_step(1_000_001), 1_000_000);
    }
}
