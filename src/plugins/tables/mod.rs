//! Plugin: tables. CSV/TSV, spreadsheets (xlsx, xlsm, xlsb, xls, ods) and SQLite databases,
//! all shown in the same grid (`grid.rs`) over a compact text table (`table.rs`).
//!
//! - CSV/TSV: encoding, delimiter and header guessed; the header switches to the text.
//! - Spreadsheets: one tab per sheet, each read when first shown.
//! - SQLite: tables and views on the side with their row counts, the first rows of the
//!   selected one, the schema in the header switch. Opened read-only and immutable.

mod delimited;
mod grid;
mod sheets;
mod sqlite;
mod table;

use crate::i18n::{gettext, gettext_f, grouped, ngettext_n};
use super::{LocalBoxFuture, Plugin};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use grid::Grid;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use table::Table;

/// Above this size a CSV goes to the text viewer (it is read whole into memory).
const MAX_CSV_BYTES: u64 = 512 * 1024 * 1024;

pub struct TablesPlugin;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Csv { tabs: bool },
    Sheets,
    Sqlite,
}

impl Plugin for TablesPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "tables",
            &[
                "text/csv",
                "text/x-csv",
                "application/csv",
                "text/tab-separated-values",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "application/vnd.ms-excel.sheet.macroEnabled.12",
                "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
                "application/vnd.ms-excel",
                "application/vnd.oasis.opendocument.spreadsheet",
                "application/vnd.sqlite3",
                "application/x-sqlite3",
            ],
            &["csv", "tsv", "tab", "xlsx", "xlsm", "xlsb", "xls", "ods", "sqlite", "sqlite3"],
            50,
        )
        .exact_types()
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let kind = kind_of(&meta).ok_or_else(|| anyhow::anyhow!("unknown format"))?;
            let path = meta.path.clone();
            let view: Box<dyn View> = match kind {
                Kind::Csv { tabs } => {
                    if meta.size > MAX_CSV_BYTES {
                        anyhow::bail!("file too large for the table ({})", glib::format_size(meta.size));
                    }
                    let csv = gio::spawn_blocking(move || delimited::read(&path, tabs)).await.map_err(|_| anyhow::anyhow!("the reader panicked"))??;
                    Box::new(TablesView::csv(meta, host, csv))
                }
                Kind::Sheets => {
                    let list = gio::spawn_blocking(move || sheets::list(&path)).await.map_err(|_| anyhow::anyhow!("the reader panicked"))??;
                    Box::new(TablesView::sheets(meta, host, list))
                }
                Kind::Sqlite => {
                    let db = gio::spawn_blocking(move || sqlite::read(&path)).await.map_err(|_| anyhow::anyhow!("the reader panicked"))??;
                    Box::new(TablesView::sqlite(meta, host, db))
                }
            };
            Ok(view)
        })
    }
}

fn kind_of(meta: &FileMeta) -> Option<Kind> {
    let ext = meta.extension.to_ascii_lowercase();
    let mime = meta.mime.as_str();
    Some(match (ext.as_str(), mime) {
        ("tsv" | "tab", _) | (_, "text/tab-separated-values") => Kind::Csv { tabs: true },
        ("csv", _) | (_, "text/csv" | "text/x-csv" | "application/csv") => Kind::Csv { tabs: false },
        ("sqlite" | "sqlite3", _) | (_, "application/vnd.sqlite3" | "application/x-sqlite3") => Kind::Sqlite,
        ("xlsx" | "xlsm" | "xlsb" | "xls" | "ods", _) => Kind::Sheets,
        (_, m) if m.contains("spreadsheet") || m.contains("ms-excel") => Kind::Sheets,
        _ => return None,
    })
}

fn rows_text(n: usize) -> String {
    ngettext_n("{n} row", "{n} rows", n as u64)
}

fn columns_text(n: usize) -> String {
    ngettext_n("{n} column", "{n} columns", n as u64)
}

/// "1,234 rows × 12 columns", "first 100,000 rows × 3 columns".
fn size_text(t: &Table) -> String {
    let args = [("rows", rows_text(t.rows())), ("columns", columns_text(t.columns.len()))];
    let args: Vec<(&str, &str)> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
    if t.truncated {
        // Translators: only part of the table was read, as in "first 100,000 rows × 3 columns".
        gettext_f("first {rows} × {columns}", &args)
    } else {
        gettext_f("{rows} × {columns}", &args)
    }
}

/// The sheet tabs in a strip without a scrollbar (it would cover them): when they do not fit,
/// arrow buttons at the sides scroll them, and so does the mouse wheel.
fn scrolling_tabs(tabs: &gtk::Box) -> gtk::Widget {
    let scroller = gtk::ScrolledWindow::builder()
        .child(tabs)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .propagate_natural_height(true)
        .build();
    let adj = scroller.hadjustment();
    let animation = adw::TimedAnimation::new(&scroller, 0.0, 0.0, 200, adw::PropertyAnimationTarget::new(&adj, "value"));
    animation.set_easing(adw::Easing::EaseOutCubic);

    let arrow = |icon: &str, tooltip: &str, step: f64| {
        let b = gtk::Button::builder().icon_name(icon).tooltip_text(tooltip).valign(gtk::Align::Center).build();
        b.add_css_class("flat");
        b.add_css_class("circular");
        let (adj, animation) = (adj.clone(), animation.clone());
        b.connect_clicked(move |_| {
            // From where a running animation is heading, so quick clicks add up.
            let from = if animation.state() == adw::AnimationState::Playing { animation.value_to() } else { adj.value() };
            let to = (from + step * adj.page_size() * 0.7).clamp(0.0, (adj.upper() - adj.page_size()).max(0.0));
            animation.set_value_from(adj.value());
            animation.set_value_to(to);
            animation.play();
        });
        b
    };
    let left = arrow("go-previous-symbolic", &gettext("Previous sheets"), -1.0);
    let right = arrow("go-next-symbolic", &gettext("Next sheets"), 1.0);

    // Arrows only when the tabs overflow, each disabled at its end.
    let update = {
        let (left, right) = (left.clone(), right.clone());
        move |adj: &gtk::Adjustment| {
            let overflow = adj.upper() > adj.page_size() + 1.0;
            left.set_visible(overflow);
            right.set_visible(overflow);
            left.set_sensitive(adj.value() > 0.5);
            right.set_sensitive(adj.value() < adj.upper() - adj.page_size() - 0.5);
        }
    };
    update(&adj);
    adj.connect_changed(update.clone());
    adj.connect_value_changed(update);

    // The active tab is always in view: when it is chosen, and when the strip changes size
    // (the status text beside it changes as a sheet loads).
    let active: Rc<RefCell<Option<gtk::ToggleButton>>> = Rc::default();
    let reveal = {
        let (adj, tabs, animation, active) = (adj.clone(), tabs.clone(), animation.clone(), active.clone());
        move |animate: bool| {
            let Some(b) = active.borrow().clone() else { return };
            let Some(p) = b.compute_point(&tabs, &gtk::graphene::Point::new(0.0, 0.0)) else { return };
            let (x, w) = (p.x() as f64, b.width() as f64);
            let (value, page) = (adj.value(), adj.page_size());
            if w <= 0.0 || page <= 0.0 {
                return;
            }
            let to = if x < value {
                x - 24.0
            } else if x + w > value + page {
                x + w - page + 24.0
            } else {
                return;
            };
            let to = to.clamp(0.0, (adj.upper() - page).max(0.0));
            if animate {
                animation.set_value_from(value);
                animation.set_value_to(to);
                animation.play();
            } else {
                animation.skip();
                adj.set_value(to);
            }
        }
    };
    let mut child = tabs.first_child();
    while let Some(c) = child {
        if let Some(b) = c.downcast_ref::<gtk::ToggleButton>() {
            let (active, reveal) = (active.clone(), reveal.clone());
            b.connect_toggled(move |b| {
                if b.is_active() {
                    active.replace(Some(b.clone()));
                    // After layout: a new strip has no sizes yet.
                    let reveal = reveal.clone();
                    glib::idle_add_local_once(move || reveal(true));
                }
            });
        }
        child = c.next_sibling();
    }
    // `changed`: the visible width or the length of the strip (tabs reach their final width
    // only after the first layouts).
    // Deferred: a value set during the layout that emits `changed` would not move the tabs.
    let pending = Rc::new(Cell::new(false));
    adj.connect_changed(move |_| {
        if pending.replace(true) {
            return;
        }
        let (reveal, pending) = (reveal.clone(), pending.clone());
        glib::idle_add_local_once(move || {
            pending.set(false);
            reveal(false);
        });
    });

    // A vertical wheel scrolls the tabs sideways.
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let a = adj.clone();
    wheel.connect_scroll(move |c, dx, dy| {
        let delta = if dx.abs() > dy.abs() { dx } else { dy };
        // A wheel notch is 1, a touchpad gives pixels.
        let px = if c.unit() == gdk::ScrollUnit::Wheel { delta * 40.0 } else { delta };
        a.set_value((a.value() + px).clamp(0.0, (a.upper() - a.page_size()).max(0.0)));
        glib::Propagation::Stop
    });
    scroller.add_controller(wheel);

    let strip = gtk::Box::builder().spacing(2).hexpand(true).build();
    strip.append(&left);
    strip.append(&scroller);
    strip.append(&right);
    strip.upcast()
}

// ───────────────────────────── view ─────────────────────────────

enum Source {
    /// The encoding found, for the text view.
    Csv { encoding: &'static str },
    /// Sheet names, and the ones already read.
    Sheets { names: Vec<String>, read: RefCell<HashMap<usize, Rc<Table>>> },
    /// Tables and views, and their row counts once known.
    Sqlite { objects: Vec<sqlite::Object>, schema: String, counts: RefCell<HashMap<usize, u64>>, read: RefCell<HashMap<usize, Rc<Table>>> },
}

struct Inner {
    meta: FileMeta,
    host: Host,
    source: Source,
    root: gtk::Box,
    /// "grid", "loading", "error", and "text" once built.
    stack: gtk::Stack,
    grid: Grid,
    error: adw::StatusPage,
    status: gtk::Label,
    /// Table / text (CSV) or data / schema (SQLite).
    switcher: Option<(gtk::Box, gtk::ToggleButton, gtk::ToggleButton)>,
    text_built: Cell<bool>,
    source_view: RefCell<Option<sourceview5::View>>,
    /// The page under the text: "grid", "loading" or "error".
    page: Cell<&'static str>,
    /// Which sheet or table a load is for: older loads are dropped.
    current: Cell<usize>,
    sidebar: Option<gtk::ListBox>,
    description: String,
}

#[derive(Clone)]
struct TablesView(Rc<Inner>);

impl TablesView {
    fn base(meta: FileMeta, host: Host, source: Source, description: String, switcher: Option<(&str, &str, &str, &str)>) -> Inner {
        grid::install_css();
        let grid = Grid::new(host.clone());
        let error = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").build();
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).transition_duration(100).vexpand(true).hexpand(true).build();
        stack.add_named(&grid.widget(), Some("grid"));
        stack.add_named(&gtk::Spinner::builder().spinning(true).width_request(32).height_request(32).halign(gtk::Align::Center).valign(gtk::Align::Center).build(), Some("loading"));
        stack.add_named(&error, Some("error"));
        let status = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        status.add_css_class("caption");
        status.add_css_class("dim-label");
        let switcher = switcher.map(|(icon_a, tip_a, icon_b, tip_b)| {
            let a = gtk::ToggleButton::builder().icon_name(icon_a).tooltip_text(tip_a).active(true).build();
            let b = gtk::ToggleButton::builder().icon_name(icon_b).tooltip_text(tip_b).group(&a).build();
            let bx = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            bx.add_css_class("linked");
            bx.append(&a);
            bx.append(&b);
            (bx, a, b)
        });
        Inner {
            meta,
            host,
            source,
            root: gtk::Box::new(gtk::Orientation::Vertical, 0),
            stack,
            grid,
            error,
            status,
            switcher,
            text_built: Cell::new(false),
            source_view: RefCell::new(None),
            page: Cell::new("grid"),
            current: Cell::new(0),
            sidebar: None,
            description,
        }
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    /// The bar under the table: `extra` (sheet tabs) then the status text.
    fn bottom_bar(&self, extra: Option<&gtk::Widget>) -> gtk::Box {
        let bar = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(4).margin_bottom(4).build();
        if let Some(w) = extra {
            bar.append(w);
        }
        self.0.status.set_hexpand(extra.is_none());
        bar.append(&self.0.status);
        bar
    }

    fn csv(meta: FileMeta, host: Host, csv: delimited::Csv) -> Self {
        let t = &csv.table;
        let description = format!("{} · {}", if csv.delimiter == b'\t' { "TSV" } else { "CSV" }, size_text(t));
        let inner = Self::base(meta, host, Source::Csv { encoding: csv.encoding }, description, Some(("view-grid-symbolic", &gettext("Table"), "text-x-generic-symbolic", &gettext("Text"))));
        let this = Self(Rc::new(inner));
        let mut status = vec![size_text(t), gettext_f("separator {separator}", &[("separator", &delimited::delimiter_name(csv.delimiter))]), csv.encoding.to_string()];
        if !t.has_header {
            // Translators: the first row of the CSV file holds data, not column names.
            status.push(gettext("no header"));
        }
        this.0.status.set_label(&status.join(" · "));
        this.0.root.append(&this.0.stack);
        this.0.root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        this.0.root.append(&this.bottom_bar(None));
        this.0.grid.set_table(Rc::new(csv.table));
        this.connect_switcher();
        this
    }

    fn sheets(meta: FileMeta, host: Host, list: Vec<sheets::SheetInfo>) -> Self {
        let kind = match meta.extension.to_ascii_lowercase().as_str() {
            "ods" => "OpenDocument",
            _ => "Excel",
        };
        let description = format!("{kind} · {}", ngettext_n("{n} sheet", "{n} sheets", list.len() as u64));
        let names = list.iter().map(|s| s.name.clone()).collect();
        let inner = Self::base(meta, host, Source::Sheets { names, read: RefCell::default() }, description, None);
        let this = Self(Rc::new(inner));

        // Tabs, like a spreadsheet's, at the bottom.
        let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let mut first: Option<gtk::ToggleButton> = None;
        let mut start = None;
        for (i, sheet) in list.iter().enumerate() {
            let b = gtk::ToggleButton::builder().label(&sheet.name).build();
            b.add_css_class("flat");
            b.add_css_class("sbircia-tab");
            if sheet.hidden {
                b.add_css_class("sbircia-tab-hidden");
                b.set_tooltip_text(Some(&gettext("Hidden sheet")));
            } else if start.is_none() {
                start = Some((i, b.clone()));
            }
            match &first {
                Some(f) => b.set_group(Some(f)),
                None => first = Some(b.clone()),
            }
            let weak = this.weak();
            b.connect_toggled(move |b| {
                if let (true, Some(inner)) = (b.is_active(), weak.upgrade()) {
                    TablesView(inner).show_sheet(i);
                }
            });
            tabs.append(&b);
        }
        let tab_strip = scrolling_tabs(&tabs);
        this.0.root.append(&this.0.stack);
        this.0.root.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        this.0.root.append(&this.bottom_bar(Some(&tab_strip)));
        let (i, b) = start.unwrap_or_else(|| (0, first.clone().unwrap()));
        if b.is_active() {
            this.show_sheet(i);
        } else {
            b.set_active(true);
        }
        this
    }

    fn sqlite(meta: FileMeta, host: Host, db: sqlite::Database) -> Self {
        let (tables, views) = (db.objects.iter().filter(|o| !o.view).count(), db.objects.iter().filter(|o| o.view).count());
        let mut description = format!("SQLite · {}", ngettext_n("{n} table", "{n} tables", tables as u64));
        if views > 0 {
            description.push_str(&format!(" · {}", ngettext_n("{n} view", "{n} views", views as u64)));
        }
        let source = Source::Sqlite { objects: db.objects, schema: db.schema, counts: RefCell::default(), read: RefCell::default() };
        let mut inner = Self::base(meta, host, source, description, Some(("view-grid-symbolic", &gettext("Data"), "text-x-generic-symbolic", &gettext("Schema"))));

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Browse).build();
        list.add_css_class("navigation-sidebar");
        inner.sidebar = Some(list.clone());
        let this = Self(Rc::new(inner));
        let Source::Sqlite { objects, .. } = &this.0.source else { unreachable!() };
        for o in objects {
            let row = gtk::Box::builder().spacing(8).build();
            let icon = gtk::Image::from_icon_name(if o.view { "view-reveal-symbolic" } else { "view-grid-symbolic" });
            icon.add_css_class("dim-label");
            if o.view {
                // Translators: an SQL view.
                icon.set_tooltip_text(Some(&gettext("View")));
            }
            let name = gtk::Label::builder().label(&o.name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).tooltip_text(&o.name).build();
            let count = gtk::Label::builder().build();
            count.add_css_class("caption");
            count.add_css_class("dim-label");
            count.add_css_class("numeric");
            row.append(&icon);
            row.append(&name);
            row.append(&count);
            list.append(&row);
        }
        let weak = this.weak();
        list.connect_row_selected(move |_, row| {
            if let (Some(row), Some(inner)) = (row, weak.upgrade()) {
                TablesView(inner).show_object(row.index() as usize);
            }
        });
        let side = gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).width_request(220).build();
        let right = gtk::Box::new(gtk::Orientation::Vertical, 0);
        right.append(&this.0.stack);
        right.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        right.append(&this.bottom_bar(None));
        let paned = gtk::Paned::builder().orientation(gtk::Orientation::Horizontal).start_child(&side).end_child(&right).shrink_start_child(false).resize_start_child(false).vexpand(true).build();
        this.0.root.append(&paned);
        this.connect_switcher();

        if objects.is_empty() {
            this.show_error(&gettext("Empty database"), &gettext("No tables"));
        } else if let Some(row) = list.row_at_index(0) {
            list.select_row(Some(&row));
        }
        this.count_rows();
        this
    }

    // ── loading ──

    /// Shows a page of the stack, unless the text is shown: then it is shown on the way back.
    fn set_page(&self, name: &'static str) {
        self.0.page.set(name);
        if !self.text_shown() {
            self.0.stack.set_visible_child_name(name);
        }
    }

    fn show_error(&self, title: &str, message: &str) {
        self.0.error.set_title(title);
        self.0.error.set_description(Some(&glib::markup_escape_text(message)));
        self.0.status.set_label("");
        self.set_page("error");
    }

    /// Shows `table`, or reads it with `read` in a worker first (spinner meanwhile).
    fn show_table<F>(&self, index: usize, cached: Option<Rc<Table>>, read: F, store: fn(&Inner, usize, Rc<Table>))
    where
        F: FnOnce() -> anyhow::Result<Table> + Send + 'static,
    {
        self.0.current.set(index);
        if let Some(t) = cached {
            self.display(&t);
            self.0.grid.set_table(t);
            return;
        }
        self.set_page("loading");
        self.0.status.set_label(&gettext("Reading…"));
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(read).await;
            let Some(this) = weak.upgrade().map(TablesView) else { return };
            if this.0.current.get() != index {
                return;
            }
            match result {
                Ok(Ok(table)) => {
                    let t = Rc::new(table);
                    store(&this.0, index, t.clone());
                    this.display(&t);
                    this.0.grid.set_table(t);
                }
                Ok(Err(e)) => this.show_error(&gettext("Cannot read"), &e.to_string()),
                Err(_) => this.show_error(&gettext("Cannot read"), "the reader panicked"),
            }
        });
    }

    fn display(&self, t: &Table) {
        self.set_page("grid");
        let mut status = size_text(t);
        if let Source::Sqlite { counts, .. } = &self.0.source {
            if let (true, Some(n)) = (t.truncated, counts.borrow().get(&self.0.current.get())) {
                // Translators: as in "first 100,000 rows of 2,500,000 × 3 columns".
                status = gettext_f(
                    "first {rows} of {total} × {columns}",
                    &[("rows", &rows_text(t.rows())), ("total", &grouped(*n)), ("columns", &columns_text(t.columns.len()))],
                );
            }
        }
        self.0.status.set_label(&status);
    }

    fn show_sheet(&self, i: usize) {
        let Source::Sheets { names, read } = &self.0.source else { return };
        let cached = read.borrow().get(&i).cloned();
        let (path, name) = (self.0.meta.path.clone(), names[i].clone());
        self.show_table(i, cached, move || sheets::read(&path, &name), |inner, i, t| {
            if let Source::Sheets { read, .. } = &inner.source {
                read.borrow_mut().insert(i, t);
            }
        });
    }

    fn show_object(&self, i: usize) {
        let Source::Sqlite { objects, read, .. } = &self.0.source else { return };
        let cached = read.borrow().get(&i).cloned();
        let (path, name) = (self.0.meta.path.clone(), objects[i].name.clone());
        self.show_table(i, cached, move || sqlite::rows(&path, &name), |inner, i, t| {
            if let Source::Sqlite { read, .. } = &inner.source {
                read.borrow_mut().insert(i, t);
            }
        });
    }

    /// Row counts of the tables, one after the other in a worker (views are not counted: a
    /// view can be an expensive query).
    fn count_rows(&self) {
        let Source::Sqlite { objects, .. } = &self.0.source else { return };
        let todo: Vec<(usize, String)> = objects.iter().enumerate().filter(|(_, o)| !o.view).map(|(i, o)| (i, o.name.clone())).collect();
        let path = self.0.meta.path.clone();
        let weak = self.weak();
        glib::spawn_future_local(async move {
            for (i, name) in todo {
                let p = path.clone();
                let Ok(Ok(n)) = gio::spawn_blocking(move || sqlite::count(&p, &name)).await else { continue };
                let Some(this) = weak.upgrade().map(TablesView) else { return };
                let Source::Sqlite { counts, .. } = &this.0.source else { return };
                counts.borrow_mut().insert(i, n);
                if let Some(label) = this.0.sidebar.as_ref().and_then(|l| l.row_at_index(i as i32)).and_then(|r| r.child()).and_then(|b| b.last_child()).and_downcast::<gtk::Label>() {
                    label.set_label(&grouped(n));
                }
                if this.0.current.get() == i && this.0.page.get() == "grid" {
                    this.display(&this.0.grid.table());
                }
            }
        });
    }

    // ── text / schema ──

    fn connect_switcher(&self) {
        let Some((_, _, b)) = &self.0.switcher else { return };
        let weak = self.weak();
        b.connect_toggled(move |b| {
            let Some(this) = weak.upgrade().map(TablesView) else { return };
            if b.is_active() {
                this.show_text();
            } else {
                this.0.stack.set_visible_child_name(this.0.page.get());
            }
        });
    }

    fn show_text(&self) {
        if self.0.text_built.replace(true) {
            self.0.stack.set_visible_child_name("text");
            return;
        }
        if let Source::Sqlite { schema, .. } = &self.0.source {
            let (widget, view) = crate::render::text_view(schema, Some("sql"), &self.0.meta);
            view.set_wrap_mode(gtk::WrapMode::WordChar);
            self.0.stack.add_named(&widget, Some("text"));
            self.0.stack.set_visible_child_name("text");
            self.0.source_view.replace(Some(view));
            return;
        }
        self.0.stack.set_visible_child_name("loading");
        let path = self.0.meta.path.clone();
        let encoding = match self.0.source {
            Source::Csv { encoding } => encoding,
            _ => "UTF-8",
        };
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || -> std::io::Result<(String, bool)> {
                use std::io::Read;
                let mut bytes = Vec::new();
                std::fs::File::open(&path)?.take(crate::render::TEXT_LIMIT).read_to_end(&mut bytes)?;
                let text = crate::render::decode_as(&bytes, encoding);
                let truncated = std::fs::metadata(&path).is_ok_and(|m| m.len() > crate::render::TEXT_LIMIT);
                Ok((text, truncated))
            })
            .await;
            let Some(this) = weak.upgrade().map(TablesView) else { return };
            let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
            match result {
                Ok(Ok((content, truncated))) => {
                    if truncated {
                        let note = gtk::Label::builder().label(gettext_f("Showing the first {size} of the file", &[("size", &glib::format_size(crate::render::TEXT_LIMIT))])).margin_top(6).margin_bottom(6).build();
                        note.add_css_class("caption");
                        note.add_css_class("dim-label");
                        page.append(&note);
                        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                    }
                    let (widget, view) = crate::render::text_view(&content, None, &this.0.meta);
                    page.append(&widget);
                    this.0.source_view.replace(Some(view));
                }
                _ => page.append(&crate::render::status_widget(&gettext("Cannot read the file"), &this.0.meta.name)),
            }
            this.0.stack.add_named(&page, Some("text"));
            this.0.stack.set_visible_child_name(if this.text_shown() { "text" } else { this.0.page.get() });
        });
    }

    fn text_shown(&self) -> bool {
        self.0.switcher.as_ref().is_some_and(|(_, _, b)| b.is_active())
    }
}

impl View for TablesView {
    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        self.0.switcher.iter().map(|(b, _, _)| b.clone().upcast()).collect()
    }

    fn description(&self) -> Option<String> {
        Some(self.0.description.clone())
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        if self.text_shown() {
            let in_text = self.0.source_view.borrow().as_ref().is_some_and(|v| self.0.host.has_focus_in(v));
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            return if in_text && ctrl && matches!(key, gdk::Key::c | gdk::Key::a) { KeyResult::PassThrough } else { KeyResult::Ignored };
        }
        if self.0.sidebar.as_ref().is_some_and(|s| self.0.host.has_focus_in(s)) {
            return match key {
                gdk::Key::Up | gdk::Key::Down | gdk::Key::Home | gdk::Key::End | gdk::Key::Page_Up | gdk::Key::Page_Down => KeyResult::PassThrough,
                _ => KeyResult::Ignored,
            };
        }
        self.0.grid.key_pressed(key, state)
    }
}
