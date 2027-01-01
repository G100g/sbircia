//! Plugin: archive browser (zip, 7z, rar, tar.*, … through libarchive).
//!
//! A tree of the content in a `gtk::ColumnView` (name, size, date), sortable columns,
//! search. On every file: double click / Enter opens it with the default app (extracted
//! to a temporary folder), the ⋮ button or a right click offers Open, Open with…, Extract….
//! "Estrai tutto…" in the header bar extracts the whole archive.
//!
//! Keyboard: arrows move the selection in Nautilus until the list has focus (click on it,
//! or Ctrl+F / "/" to search). In the list: ↑ ↓ move, → expands, ← collapses or goes to
//! the parent, Enter opens; Esc gives the arrows back to Nautilus.

pub(super) mod libarchive;

use crate::i18n::{gettext, gettext_f, grouped, ngettext_n};
use super::{LocalBoxFuture, Plugin};
use crate::registry::Manifest;
use crate::meta::FileMeta;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use libarchive::{Entry, Kind};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// Above this many entries the list is cut (and says so).
const MAX_ENTRIES: usize = 200_000;
/// Temporary copies (opened files) older than this are deleted.
const CACHE_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

pub struct ArchivePlugin;

impl Plugin for ArchivePlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "archive",
            &[
                "application/zip",
                "application/x-tar",
                "application/x-compressed-tar",
                "application/x-bzip-compressed-tar",
                "application/x-bzip2-compressed-tar",
                "application/x-xz-compressed-tar",
                "application/x-lzma-compressed-tar",
                "application/x-zstd-compressed-tar",
                "application/x-lz4-compressed-tar",
                "application/x-7z-compressed",
                "application/vnd.rar",
                "application/x-rar",
                "application/x-cpio",
                "application/vnd.debian.binary-package",
                // Disc images: shared-mime-info has called them all of these over the years.
                "application/x-iso9660-image",
                "application/x-cd-image",
                "application/vnd.efi.iso",
                // Containers that are really archives (for developers), listed one by one.
                "application/java-archive",
                "application/vnd.android.package-archive",
            ],
            &["zip", "7z", "rar", "tar", "tgz", "tbz2", "txz", "tzst", "cpio", "iso", "jar", "apk"],
            20,
        )
        // Not the subtypes: ODT, DOCX, EPUB, Keynote… are zip files but documents: they get
        // their own previewer, or the system thumbnail.
        .exact_types()
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            clean_cache_once();
            let path = meta.path.clone();
            let (tree, truncated) = gio::spawn_blocking(move || -> anyhow::Result<_> {
                let (entries, truncated) = libarchive::list(&path, MAX_ENTRIES)?;
                Ok((Tree::build(entries), truncated))
            })
            .await
            .map_err(|_| anyhow::anyhow!("archive reader panicked"))??;
            Ok(Box::new(ArchiveView::new(meta, host, tree, truncated)) as Box<dyn View>)
        })
    }
}

// ───────────────────────────── tree ─────────────────────────────

pub struct Node {
    name: String,
    /// Path inside the archive ("dir/file.txt"), "" for the root.
    path: String,
    is_dir: bool,
    /// Folders: total of the files inside.
    size: u64,
    mtime: i64,
    encrypted: bool,
    collate: glib::FilenameCollationKey,
    children: Vec<Arc<Node>>,
}

struct Tree {
    root: Arc<Node>,
    files: usize,
    dirs: usize,
    size: u64,
}

impl Tree {
    /// Archives often list "a/b/c.txt" without "a/" and "a/b/": folders are created as needed.
    fn build(entries: Vec<Entry>) -> Self {
        struct B {
            name: String,
            path: String,
            is_dir: bool,
            size: u64,
            mtime: i64,
            encrypted: bool,
            children: Vec<usize>,
        }
        let mut arena =
            vec![B { name: String::new(), path: String::new(), is_dir: true, size: 0, mtime: 0, encrypted: false, children: vec![] }];
        let mut index: HashMap<String, usize> = HashMap::new();

        let mut get_or_create = |arena: &mut Vec<B>, path: &str, is_dir: bool| -> usize {
            if let Some(&i) = index.get(path) {
                return i;
            }
            let mut parent = 0;
            let mut current = String::new();
            for (n, part) in path.split('/').enumerate() {
                if n > 0 {
                    current.push('/');
                }
                current.push_str(part);
                let last = current.len() == path.len();
                parent = match index.get(&current) {
                    Some(&i) => i,
                    None => {
                        let i = arena.len();
                        arena.push(B {
                            name: part.to_string(),
                            path: current.clone(),
                            is_dir: !last || is_dir,
                            size: 0,
                            mtime: 0,
                            encrypted: false,
                            children: vec![],
                        });
                        arena[parent].children.push(i);
                        index.insert(current.clone(), i);
                        i
                    }
                };
            }
            parent
        };

        for e in entries {
            let is_dir = e.kind == Kind::Dir;
            let i = get_or_create(&mut arena, &e.path, is_dir);
            let b = &mut arena[i];
            b.mtime = e.mtime;
            b.encrypted = e.encrypted;
            if !b.is_dir {
                b.size = e.size.unwrap_or(0);
            }
        }

        fn freeze(arena: &[B], i: usize, files: &mut usize, dirs: &mut usize) -> Arc<Node> {
            let b = &arena[i];
            let children: Vec<Arc<Node>> = b.children.iter().map(|&c| freeze(arena, c, files, dirs)).collect();
            if b.is_dir {
                *dirs += 1;
            } else {
                *files += 1;
            }
            let size = if b.is_dir { children.iter().map(|c| c.size).sum() } else { b.size };
            Arc::new(Node {
                name: b.name.clone(),
                path: b.path.clone(),
                is_dir: b.is_dir,
                size,
                mtime: b.mtime,
                encrypted: b.encrypted,
                collate: glib::FilenameCollationKey::from(b.name.as_str()),
                children,
            })
        }
        let (mut files, mut dirs) = (0, 0);
        let root = freeze(&arena, 0, &mut files, &mut dirs);
        let size = root.size;
        Tree { root, files, dirs: dirs - 1, size } // the root is not a folder of the archive
    }
}

fn node_of(obj: &glib::Object) -> Arc<Node> {
    let obj = match obj.downcast_ref::<gtk::TreeListRow>() {
        Some(row) => row.item().expect("tree row without item"),
        None => obj.clone(),
    };
    let boxed = obj.downcast_ref::<glib::BoxedAnyObject>().expect("archive list item");
    let node = boxed.borrow::<Arc<Node>>().clone();
    node
}

fn store_of<'a>(nodes: impl IntoIterator<Item = &'a Arc<Node>>) -> gio::ListStore {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let items: Vec<glib::BoxedAnyObject> = nodes.into_iter().map(|n| glib::BoxedAnyObject::new(n.clone())).collect();
    store.extend_from_slice(&items);
    store
}

// ───────────────────────────── view ─────────────────────────────

struct Inner {
    archive: PathBuf,
    archive_name: String,
    host: Host,
    tree: Tree,
    root: gtk::Box,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    column_view: gtk::ColumnView,
    selection: gtk::SingleSelection,
    sorter: gtk::TreeListRowSorter,
    extract_all: gtk::Button,
    /// The list shows search results (flat, full paths) instead of the tree.
    search_mode: Cell<bool>,
}

#[derive(Clone)]
struct ArchiveView(Rc<Inner>);

impl ArchiveView {
    fn new(meta: FileMeta, host: Host, tree: Tree, truncated: bool) -> Self {
        let search = gtk::SearchEntry::builder()
            .placeholder_text(gettext("Search the archive (Ctrl+F)"))
            .hexpand(true)
            .build();
        let search_bar = gtk::Box::builder()
            .margin_start(12)
            .margin_end(12)
            .margin_top(6)
            .margin_bottom(6)
            .build();
        search_bar.append(&search);

        let column_view = gtk::ColumnView::builder().reorderable(false).build();
        column_view.add_css_class("sbircia-archive");
        let selection = gtk::SingleSelection::builder().autoselect(false).can_unselect(true).build();
        column_view.set_model(Some(&selection));
        let sorter = gtk::TreeListRowSorter::new(column_view.sorter());

        let scroller = gtk::ScrolledWindow::builder()
            .child(&column_view)
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();

        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("list"));
        stack.add_named(
            &adw::StatusPage::builder()
                .icon_name("system-search-symbolic")
                .title(gettext("No results"))
                .build(),
            Some("no-results"),
        );
        stack.add_named(
            &adw::StatusPage::builder()
                .icon_name("package-x-generic-symbolic")
                .title(gettext("Empty archive"))
                .build(),
            Some("empty"),
        );

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        if truncated {
            let banner = adw::Banner::new(&gettext_f("The archive is very large: only the first {n} items are shown", &[("n", &grouped(MAX_ENTRIES as u64))]));
            banner.set_revealed(true);
            root.append(&banner);
        }
        root.append(&search_bar);
        root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        root.append(&stack);

        let extract_all = gtk::Button::builder()
            .label(gettext("Extract All…"))
            .action_name("archive.extract-all")
            .tooltip_text(gettext("Extract the whole archive to a folder"))
            .build();

        let this = Self(Rc::new(Inner {
            archive: meta.path.clone(),
            archive_name: meta.name.clone(),
            host,
            tree,
            root,
            stack,
            search,
            column_view,
            selection,
            sorter,
            extract_all,
            search_mode: Cell::new(false),
        }));
        this.setup_columns();
        this.setup_actions();
        this.setup_signals();
        this.show_tree();
        this
    }

    fn weak(&self) -> std::rc::Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    // ── model ──

    fn set_rows(&self, model: gtk::TreeListModel) {
        let sorted = gtk::SortListModel::new(Some(model), Some(self.0.sorter.clone()));
        self.0.selection.set_model(Some(&sorted));
    }

    fn show_tree(&self) {
        self.0.search_mode.set(false);
        let model = gtk::TreeListModel::new(store_of(&self.0.tree.root.children), false, false, |obj| {
            let node = node_of(obj);
            (node.is_dir && !node.children.is_empty()).then(|| store_of(&node.children).upcast())
        });
        self.set_rows(model);
        let empty = self.0.tree.root.children.is_empty();
        self.0.stack.set_visible_child_name(if empty { "empty" } else { "list" });
    }

    fn show_search(&self, query: &str) {
        let query = query.to_lowercase();
        let mut found = Vec::new();
        fn walk(node: &Arc<Node>, query: &str, found: &mut Vec<Arc<Node>>) {
            for c in &node.children {
                if c.name.to_lowercase().contains(query) {
                    found.push(c.clone());
                }
                walk(c, query, found);
            }
        }
        walk(&self.0.tree.root, &query, &mut found);
        self.0.search_mode.set(true);
        let model = gtk::TreeListModel::new(store_of(&found), false, false, |_| None);
        self.set_rows(model);
        self.0.stack.set_visible_child_name(if found.is_empty() { "no-results" } else { "list" });
    }

    fn row_at(&self, position: u32) -> Option<gtk::TreeListRow> {
        self.0.selection.item(position).and_downcast::<gtk::TreeListRow>()
    }

    fn position_of(&self, row: &gtk::TreeListRow) -> Option<u32> {
        let model = &self.0.selection;
        (0..model.n_items()).find(|&i| model.item(i).as_ref() == Some(row.upcast_ref()))
    }

    fn focus_row(&self, position: u32) {
        self.0
            .column_view
            .scroll_to(position, None, gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT, None);
    }

    // ── columns ──

    fn setup_columns(&self) {
        let cv = &self.0.column_view;

        let name = gtk::ColumnViewColumn::new(Some(&gettext("Name")), Some(self.name_factory()));
        name.set_expand(true);
        name.set_resizable(true);
        name.set_sorter(Some(&sorter(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| a.collate.cmp(&b.collate))
        })));
        cv.append_column(&name);

        let size = gtk::ColumnViewColumn::new(Some(&gettext("Size")), Some(label_factory(1.0, |n| {
            if n.is_dir {
                ngettext_n("{n} item", "{n} items", n.children.len() as u64)
            } else {
                glib::format_size(n.size).to_string()
            }
        })));
        size.set_fixed_width(110);
        size.set_resizable(true);
        size.set_sorter(Some(&sorter(|a, b| a.size.cmp(&b.size))));
        cv.append_column(&size);

        let date = gtk::ColumnViewColumn::new(Some(&gettext("Modified")), Some(label_factory(0.0, |n| format_date(n.mtime))));
        date.set_fixed_width(170);
        date.set_resizable(true);
        date.set_sorter(Some(&sorter(|a, b| a.mtime.cmp(&b.mtime))));
        cv.append_column(&date);

        let actions = gtk::ColumnViewColumn::new(None, Some(menu_factory()));
        actions.set_fixed_width(52);
        cv.append_column(&actions);

        cv.sort_by_column(Some(&name), gtk::SortType::Ascending);
    }

    fn name_factory(&self) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = self.weak();
        factory.connect_setup(move |_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let icon = gtk::Image::builder().pixel_size(24).build();
            let label = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build();
            let lock = gtk::Image::builder()
                .icon_name("channel-secure-symbolic")
                .tooltip_text(gettext("Encrypted"))
                .visible(false)
                .build();
            let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            hbox.append(&icon);
            hbox.append(&label);
            hbox.append(&lock);
            let expander = gtk::TreeExpander::builder().child(&hbox).build();

            // Right click: same menu as the ⋮ button.
            let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            let weak = weak.clone();
            let list_item = item.downgrade();
            click.connect_pressed(move |gesture, _, x, y| {
                let (Some(inner), Some(item)) = (weak.upgrade(), list_item.upgrade()) else { return };
                let Some(row) = item.item().and_downcast::<gtk::TreeListRow>() else { return };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                ArchiveView(inner.clone()).0.selection.set_selected(item.position());
                let widget = gesture.widget().unwrap();
                let popover = gtk::PopoverMenu::from_model(Some(&entry_menu(&node_of(row.upcast_ref()))));
                popover.set_parent(&widget);
                popover.set_has_arrow(false);
                popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                popover.connect_closed(|p| {
                    // Unparent after the menu action ran.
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
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(row) = item.item().and_downcast::<gtk::TreeListRow>() else { return };
            let node = node_of(row.upcast_ref());
            let expander = item.child().and_downcast::<gtk::TreeExpander>().unwrap();
            expander.set_list_row(Some(&row));
            let hbox = expander.child().unwrap();
            let icon = hbox.first_child().and_downcast::<gtk::Image>().unwrap();
            let label = icon.next_sibling().and_downcast::<gtk::Label>().unwrap();
            let lock = label.next_sibling().unwrap();

            icon.set_from_gicon(&icon_for(&node));
            let search_mode = weak.upgrade().is_some_and(|i| i.search_mode.get());
            label.set_label(if search_mode { &node.path } else { &node.name });
            label.set_tooltip_text(Some(&node.path));
            lock.set_visible(node.encrypted);
        });
        factory
    }

    // ── actions ──

    fn setup_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        let string = Some(glib::VariantTy::STRING);

        for (name, always_ask) in [("open", false), ("open-with", true)] {
            let action = gio::SimpleAction::new(name, string);
            let weak = self.weak();
            action.connect_activate(move |_, param| {
                let (Some(inner), Some(path)) = (weak.upgrade(), param.and_then(|p| p.str())) else { return };
                ArchiveView(inner).open_entry(path.to_string(), always_ask);
            });
            group.add_action(&action);
        }

        let action = gio::SimpleAction::new("extract", string);
        let weak = self.weak();
        action.connect_activate(move |_, param| {
            let (Some(inner), Some(path)) = (weak.upgrade(), param.and_then(|p| p.str())) else { return };
            ArchiveView(inner).extract_to_folder(Some(path.to_string()));
        });
        group.add_action(&action);

        let action = gio::SimpleAction::new("extract-all", None);
        let weak = self.weak();
        action.connect_activate(move |_, _| {
            if let Some(inner) = weak.upgrade() {
                ArchiveView(inner).extract_to_folder(None);
            }
        });
        group.add_action(&action);

        // On both: the content and the header button live in different widget trees.
        self.0.root.insert_action_group("archive", Some(&group));
        self.0.extract_all.insert_action_group("archive", Some(&group));
    }

    /// Extract one file to a private temporary folder and open it.
    fn open_entry(&self, path: String, always_ask: bool) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let archive = this.0.archive.clone();
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let result = gio::spawn_blocking(move || -> anyhow::Result<PathBuf> {
                let dest = temp_dir()?.join(&name);
                libarchive::extract(&archive, &path, &dest)?;
                Ok(dest)
            })
            .await;
            let dest = match result {
                Ok(Ok(dest)) => dest,
                Ok(Err(e)) => return this.0.host.notify(&gettext_f("Cannot extract: {error}", &[("error", &format!("{e:#}"))])),
                Err(_) => return,
            };
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&dest)));
            launcher.set_always_ask(always_ask);
            match launcher.launch_future(Some(this.0.host.window())).await {
                Ok(()) => {}
                Err(e) if e.matches(gtk::DialogError::Dismissed) => {}
                Err(e) => this.0.host.notify(&gettext_f("Cannot open: {error}", &[("error", &e.to_string())])),
            }
        });
    }

    /// Ask for a folder, then extract `path` (None = the whole archive) into it.
    fn extract_to_folder(&self, path: Option<String>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let host = &this.0.host;
            let dialog = gtk::FileDialog::builder()
                .title(if path.is_some() { gettext("Extract To…") } else { gettext("Extract the Archive To…") })
                .accept_label(gettext("Extract Here"))
                .modal(true)
                .build();
            if let Some(parent) = this.0.archive.parent() {
                dialog.set_initial_folder(Some(&gio::File::for_path(parent)));
            }
            let Ok(folder) = dialog.select_folder_future(Some(host.window())).await else { return };
            let Some(folder) = folder.path() else {
                return host.notify(&gettext("Choose a local folder"));
            };

            let (target, top_name) = match &path {
                Some(p) => (p.clone(), p.rsplit('/').next().unwrap_or(p).to_string()),
                None => (String::new(), archive_stem(&this.0.archive_name)),
            };
            let dest = unique_path(&folder.join(&top_name));
            let shown = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

            let progress = adw::Toast::builder().title(gettext_f("Extracting {name}…", &[("name", &shown)])).timeout(0).build();
            host.toast(progress.clone());
            let archive = this.0.archive.clone();
            let dest2 = dest.clone();
            let result = gio::spawn_blocking(move || libarchive::extract(&archive, &target, &dest2)).await;
            progress.dismiss();

            match result {
                Ok(Ok(_)) => {
                    let toast = adw::Toast::builder()
                        .title(gettext_f("Extracted: {name}", &[("name", &shown)]))
                        .button_label(gettext("Show"))
                        .timeout(6)
                        .build();
                    let window = host.window().clone();
                    toast.connect_button_clicked(move |_| {
                        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&dest)));
                        launcher.open_containing_folder(Some(&window), gio::Cancellable::NONE, |_| {});
                    });
                    host.toast(toast);
                }
                Ok(Err(e)) => host.notify(&gettext_f("Extraction failed: {error}", &[("error", &format!("{e:#}"))])),
                Err(_) => {}
            }
        });
    }

    // ── signals and keys ──

    fn setup_signals(&self) {
        let weak = self.weak();
        self.0.column_view.connect_activate(move |_, position| {
            let Some(this) = weak.upgrade().map(ArchiveView) else { return };
            let Some(row) = this.row_at(position) else { return };
            let node = node_of(row.upcast_ref());
            if !node.is_dir {
                this.open_entry(node.path.clone(), false);
            } else if this.0.search_mode.get() {
                // A folder among the results: back to the tree.
                this.0.search.set_text("");
            } else {
                row.set_expanded(!row.is_expanded());
            }
        });

        // `changed` + our own delay: `search-changed` is not emitted when the text is set
        // from code (clearing the search after activating a folder among the results).
        let weak = self.weak();
        let pending: Rc<std::cell::RefCell<Option<glib::SourceId>>> = Default::default();
        self.0.search.connect_changed(move |_| {
            if let Some(id) = pending.take() {
                id.remove();
            }
            let weak = weak.clone();
            let pending2 = pending.clone();
            let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                pending2.take();
                let Some(this) = weak.upgrade().map(ArchiveView) else { return };
                let text = this.0.search.text();
                if text.trim().is_empty() {
                    this.show_tree();
                } else {
                    this.show_search(text.trim());
                }
            });
            pending.replace(Some(id));
        });
    }

    fn collapse_or_parent(&self) {
        let Some(row) = self.0.selection.selected_item().and_downcast::<gtk::TreeListRow>() else { return };
        if row.is_expanded() {
            row.set_expanded(false);
        } else if let Some(pos) = row.parent().and_then(|p| self.position_of(&p)) {
            self.focus_row(pos);
        }
    }

    fn expand_or_child(&self) {
        let pos = self.0.selection.selected();
        let Some(row) = self.row_at(pos) else { return };
        if !row.is_expandable() {
            return;
        }
        if row.is_expanded() {
            self.focus_row(pos + 1);
        } else {
            row.set_expanded(true);
        }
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
}

impl View for ArchiveView {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.0.extract_all.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        let t = &self.0.tree;
        let mut parts = vec![ngettext_n("{n} file", "{n} files", t.files as u64)];
        if t.dirs > 0 {
            parts.push(ngettext_n("{n} folder", "{n} folders", t.dirs as u64));
        }
        // Translators: the total size of the files once extracted.
        parts.push(gettext_f("{size} uncompressed", &[("size", &glib::format_size(t.size))]));
        Some(parts.join(" · "))
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let host = &self.0.host;
        let in_search = host.has_focus_in(&self.0.search);
        let in_list = host.has_focus_in(&self.0.column_view);
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);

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
                // Typing: every letter goes to the entry (no "f" = fullscreen here).
                _ => KeyResult::PassThrough,
            };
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

// ───────────────────────────── helpers ─────────────────────────────

fn sorter(cmp: impl Fn(&Node, &Node) -> std::cmp::Ordering + 'static) -> gtk::CustomSorter {
    gtk::CustomSorter::new(move |a, b| cmp(&node_of(a), &node_of(b)).into())
}

/// A column with one label, text computed from the node.
fn label_factory(xalign: f32, text: impl Fn(&Node) -> String + 'static) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let label = gtk::Label::builder().xalign(xalign).build();
        label.add_css_class("dim-label");
        label.add_css_class("numeric");
        item.set_child(Some(&label));
    });
    factory.connect_bind(move |_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(row) = item.item() else { return };
        let label = item.child().and_downcast::<gtk::Label>().unwrap();
        label.set_label(&text(&node_of(&row)));
    });
    factory
}

/// The ⋮ button of each row.
fn menu_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Actions"))
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        button.add_css_class("flat");
        item.set_child(Some(&button));
    });
    factory.connect_bind(|_, obj| {
        let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(row) = item.item() else { return };
        let button = item.child().and_downcast::<gtk::MenuButton>().unwrap();
        button.set_menu_model(Some(&entry_menu(&node_of(&row))));
    });
    factory
}

fn entry_menu(node: &Node) -> gio::Menu {
    let item = |label: &str, action: &str| {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(action), Some(&node.path.to_variant()));
        item
    };
    let menu = gio::Menu::new();
    if node.is_dir {
        menu.append_item(&item(&gettext("Extract Folder…"), "archive.extract"));
    } else {
        let open = gio::Menu::new();
        open.append_item(&item(&gettext("Open"), "archive.open"));
        open.append_item(&item(&gettext("Open With…"), "archive.open-with"));
        menu.append_section(None, &open);
        menu.append_item(&item(&gettext("Extract…"), "archive.extract"));
    }
    menu
}

fn icon_for(node: &Node) -> gio::Icon {
    if node.is_dir {
        return gio::ThemedIcon::new("folder").upcast();
    }
    let (content_type, _) = gio::content_type_guess(Some(node.name.as_str()), None::<&[u8]>);
    gio::content_type_get_icon(&content_type)
}

fn format_date(mtime: i64) -> String {
    if mtime <= 0 {
        return "—".into();
    }
    glib::DateTime::from_unix_local(mtime)
        .and_then(|d| d.format(&gettext("%e %b %Y, %H:%M")))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "—".into())
}

/// "foto.tar.gz" -> "foto".
fn archive_stem(name: &str) -> String {
    let lower = name.to_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz4", ".tar.lzma"] {
        if lower.ends_with(ext) {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        // Translators: the folder an archive without extension is extracted to.
        _ => gettext_f("{name} (extracted)", &[("name", name)]),
    }
}

/// `path`, or "name (2).ext", "name (3).ext"… if it already exists. Never overwrite.
fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !path.is_dir() => (s.to_string(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    (2..)
        .map(|n| parent.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

fn cache_root() -> PathBuf {
    glib::user_cache_dir().join("sbircia/extract")
}

/// A fresh private folder for one opened file (the app may keep it open after the preview closes).
fn temp_dir() -> anyhow::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = cache_root().join(format!("{}-{nanos}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Delete temporary copies older than a day, once per process, in the background.
fn clean_cache_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let Ok(entries) = std::fs::read_dir(cache_root()) else { return };
            for entry in entries.flatten() {
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > CACHE_MAX_AGE);
                if old {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem() {
        assert_eq!(archive_stem("foto.tar.gz"), "foto");
        assert_eq!(archive_stem("Foto.TAR.ZST"), "Foto");
        assert_eq!(archive_stem("a.b.zip"), "a.b");
        assert_eq!(archive_stem(".zip"), ".zip (extracted)");
    }

    #[test]
    fn unique_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("sbircia-unique-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("nota.txt");
        assert_eq!(unique_path(&f), f);
        std::fs::write(&f, "").unwrap();
        assert_eq!(unique_path(&f), dir.join("nota (2).txt"));
        std::fs::create_dir_all(dir.join("cartella.v2")).unwrap();
        assert_eq!(unique_path(&dir.join("cartella.v2")), dir.join("cartella.v2 (2)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_creates_missing_folders() {
        let e = |p: &str, kind, size| Entry { path: p.into(), kind, size: Some(size), mtime: 0, encrypted: false };
        let t = Tree::build(vec![e("a/b/c.txt", Kind::File, 10), e("a/d.txt", Kind::File, 5), e("a", Kind::Dir, 0)]);
        assert_eq!((t.files, t.dirs, t.size), (2, 2, 15));
        let a = &t.root.children[0];
        assert!(a.is_dir && a.name == "a" && a.size == 15 && a.children.len() == 2);
    }
}
