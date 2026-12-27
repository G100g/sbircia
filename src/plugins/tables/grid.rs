//! The table widget: a `gtk::ColumnView` over a lazy model of row numbers (a GTK object exists
//! only for the rows on screen), fixed column widths guessed from the data (no measuring of
//! a million rows), and a selected cell that can be copied.
//!
//! Click selects a cell, double click or Ctrl+C copies it, Ctrl+Shift+C copies the row (tab
//! separated, as a spreadsheet pastes it), right click opens the copy menu. Arrows move the
//! selected cell, Escape clears it.

use crate::i18n::gettext;
use super::table::Table;
use crate::view::{Host, KeyResult};
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// Characters of a cell laid out (the tooltip has more).
const SHOWN_CHARS: usize = 400;
const TOOLTIP_CHARS: usize = 2000;
/// Pixels per character of the guessed widths.
const CHAR_PX: usize = 9;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct RowList {
        pub(super) rows: OnceCell<u32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RowList {
        const NAME: &'static str = "SbirciaRowList";
        type Type = super::RowList;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for RowList {}

    impl ListModelImpl for RowList {
        fn item_type(&self) -> glib::Type {
            glib::BoxedAnyObject::static_type()
        }

        fn n_items(&self) -> u32 {
            self.rows.get().copied().unwrap_or(0)
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            (position < self.n_items()).then(|| glib::BoxedAnyObject::new(position).upcast())
        }
    }
}

glib::wrapper! {
    /// The rows 0..n of a table, as list items.
    pub struct RowList(ObjectSubclass<imp::RowList>) @implements gio::ListModel;
}

impl RowList {
    fn new(rows: u32) -> Self {
        let list: Self = glib::Object::new();
        let _ = list.imp().rows.set(rows);
        list
    }
}

pub struct Inner {
    host: Host,
    pub(super) widget: gtk::ScrolledWindow,
    view: gtk::ColumnView,
    table: RefCell<Rc<Table>>,
    selected: Cell<Option<(u32, u32)>>,
    /// Labels on screen, by (row, column): where the selection is drawn.
    bound: RefCell<HashMap<(u32, u32), gtk::Label>>,
}

#[derive(Clone)]
pub struct Grid(pub Rc<Inner>);

impl Grid {
    pub fn new(host: Host) -> Self {
        let view = gtk::ColumnView::builder().reorderable(false).show_column_separators(true).show_row_separators(true).build();
        view.add_css_class("data-table");
        view.add_css_class("sbircia-grid");
        let widget = gtk::ScrolledWindow::builder().child(&view).hexpand(true).vexpand(true).build();
        let this = Self(Rc::new(Inner {
            host,
            widget,
            view,
            table: RefCell::new(Rc::new(Table::new())),
            selected: Cell::new(None),
            bound: RefCell::default(),
        }));
        this.setup_actions();
        this
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.0)
    }

    pub fn table(&self) -> Rc<Table> {
        self.0.table.borrow().clone()
    }

    pub fn widget(&self) -> gtk::Widget {
        self.0.widget.clone().upcast()
    }

    pub fn set_table(&self, table: Rc<Table>) {
        let view = &self.0.view;
        view.set_model(None::<&gtk::SelectionModel>);
        while let Some(col) = view.columns().item(0).and_downcast::<gtk::ColumnViewColumn>() {
            view.remove_column(&col);
        }
        self.0.selected.set(None);
        self.0.bound.borrow_mut().clear();

        // Row numbers.
        let last = table.first_row_number + table.rows();
        let digits = last.max(1).ilog10() as usize + 1;
        let first = table.first_row_number;
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let label = gtk::Label::builder().xalign(1.0).build();
            label.add_css_class("sbircia-row-number");
            cell.set_child(Some(&label));
        });
        factory.connect_bind(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let label = cell.child().and_downcast::<gtk::Label>().unwrap();
            label.set_label(&(first + cell.position() as usize).to_string());
        });
        let col = gtk::ColumnViewColumn::builder().factory(&factory).fixed_width((digits * CHAR_PX + 20) as i32).build();
        view.append_column(&col);

        for c in 0..table.columns.len() {
            view.append_column(&self.column(&table, c));
        }
        self.0.table.replace(table.clone());
        view.set_model(Some(&gtk::NoSelection::new(Some(RowList::new(table.rows() as u32)))));
        self.0.widget.vadjustment().set_value(0.0);
        self.0.widget.hadjustment().set_value(0.0);
    }

    fn column(&self, table: &Table, c: usize) -> gtk::ColumnViewColumn {
        let numeric = table.numeric[c];
        let factory = gtk::SignalListItemFactory::new();
        let weak = self.weak();
        factory.connect_setup(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let label = gtk::Label::builder().xalign(if numeric { 1.0 } else { 0.0 }).ellipsize(gtk::pango::EllipsizeMode::End).single_line_mode(true).build();
            label.add_css_class("sbircia-cell");
            if numeric {
                label.add_css_class("sbircia-cell-number");
            }
            let cell_ref = cell.downgrade();
            let click = gtk::GestureClick::builder().button(0).build();
            let w = weak.clone();
            click.connect_pressed(move |gesture, n_press, x, y| {
                let (Some(inner), Some(cell)) = (w.upgrade(), cell_ref.upgrade()) else { return };
                let grid = Grid(inner);
                let row = cell.position();
                grid.select(row, c as u32, false);
                match gesture.current_button() {
                    gdk::BUTTON_SECONDARY => {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                        grid.menu(&gesture.widget().unwrap(), x, y);
                    }
                    gdk::BUTTON_PRIMARY if n_press == 2 => grid.copy_cell(),
                    _ => {}
                }
            });
            label.add_controller(click);
            cell.set_child(Some(&label));
        });
        let weak = self.weak();
        factory.connect_bind(move |_, obj| {
            let Some(inner) = weak.upgrade() else { return };
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let label = cell.child().and_downcast::<gtk::Label>().unwrap();
            let row = cell.position();
            let table = inner.table.borrow();
            let text = table.cell(row as usize, c).unwrap_or_default();
            label.set_label(&shown(text));
            label.set_tooltip_text((text.chars().count() > 24 || text.contains('\n')).then(|| text.chars().take(TOOLTIP_CHARS).collect::<String>()).as_deref());
            if table.is_special(row as usize, c) {
                label.add_css_class("sbircia-cell-special");
            } else {
                label.remove_css_class("sbircia-cell-special");
            }
            if inner.selected.get() == Some((row, c as u32)) {
                label.add_css_class("sbircia-cell-selected");
            } else {
                label.remove_css_class("sbircia-cell-selected");
            }
            inner.bound.borrow_mut().insert((row, c as u32), label);
        });
        let weak = self.weak();
        factory.connect_unbind(move |_, obj| {
            let Some(inner) = weak.upgrade() else { return };
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let mut bound = inner.bound.borrow_mut();
            // The position may already be another row's: drop the entry only if it is ours.
            let key = (cell.position(), c as u32);
            if bound.get(&key).is_some_and(|l| Some(l.upcast_ref::<gtk::Widget>()) == cell.child().as_ref()) {
                bound.remove(&key);
            }
        });
        let title = &table.columns[c];
        let width = (table.widths[c] * CHAR_PX + 30).clamp(48, 460);
        gtk::ColumnViewColumn::builder().title(if title.is_empty() { " " } else { title.as_str() }).factory(&factory).fixed_width(width as i32).resizable(true).build()
    }

    fn select(&self, row: u32, col: u32, scroll: bool) {
        let old = self.0.selected.replace(Some((row, col)));
        let bound = self.0.bound.borrow();
        if let Some(l) = old.and_then(|k| bound.get(&k)) {
            l.remove_css_class("sbircia-cell-selected");
        }
        if let Some(l) = bound.get(&(row, col)) {
            l.add_css_class("sbircia-cell-selected");
        }
        drop(bound);
        if scroll {
            let column = self.0.view.columns().item(col + 1).and_downcast::<gtk::ColumnViewColumn>();
            self.0.view.scroll_to(row, column.as_ref(), gtk::ListScrollFlags::NONE, None);
        }
    }

    fn clear_selection(&self) -> bool {
        let Some(old) = self.0.selected.take() else { return false };
        if let Some(l) = self.0.bound.borrow().get(&old) {
            l.remove_css_class("sbircia-cell-selected");
        }
        true
    }

    fn copy_cell(&self) {
        let Some((r, c)) = self.0.selected.get() else { return };
        let text = self.0.table.borrow().cell(r as usize, c as usize).unwrap_or_default().to_string();
        self.0.widget.clipboard().set_text(&text);
        self.0.host.notify(&gettext("Value copied"));
    }

    fn copy_row(&self) {
        let Some((r, _)) = self.0.selected.get() else { return };
        let text = self.0.table.borrow().row_text(r as usize);
        self.0.widget.clipboard().set_text(&text);
        self.0.host.notify(&gettext("Row copied"));
    }

    fn setup_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        for (name, row) in [("copy-cell", false), ("copy-row", true)] {
            let action = gio::SimpleAction::new(name, None);
            let weak = self.weak();
            action.connect_activate(move |_, _| {
                let Some(inner) = weak.upgrade() else { return };
                if row {
                    Grid(inner).copy_row();
                } else {
                    Grid(inner).copy_cell();
                }
            });
            group.add_action(&action);
        }
        self.0.widget.insert_action_group("grid", Some(&group));
    }

    fn menu(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let menu = gio::Menu::new();
        menu.append(Some(&gettext("Copy value")), Some("grid.copy-cell"));
        menu.append(Some(&gettext("Copy row")), Some("grid.copy-row"));
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(widget);
        popover.set_has_arrow(false);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        popover.popup();
    }

    pub fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let Some((r, c)) = self.0.selected.get() else {
            return match key {
                gdk::Key::Page_Up | gdk::Key::Page_Down | gdk::Key::Up | gdk::Key::Down if self.0.host.has_focus_in(&self.0.view) => KeyResult::PassThrough,
                _ => KeyResult::Ignored,
            };
        };
        let (rows, cols) = (self.0.table.borrow().rows() as u32, self.0.table.borrow().columns.len() as u32);
        let page = ((self.0.widget.height() / 34).max(1)) as u32;
        let to = match key {
            gdk::Key::c | gdk::Key::C if ctrl => {
                if state.contains(gdk::ModifierType::SHIFT_MASK) {
                    self.copy_row();
                } else {
                    self.copy_cell();
                }
                return KeyResult::Handled;
            }
            gdk::Key::Escape => {
                self.clear_selection();
                return KeyResult::Handled;
            }
            gdk::Key::Up => (r.saturating_sub(1), c),
            gdk::Key::Down => ((r + 1).min(rows.saturating_sub(1)), c),
            gdk::Key::Left | gdk::Key::ISO_Left_Tab => (r, c.saturating_sub(1)),
            gdk::Key::Right | gdk::Key::Tab => (r, (c + 1).min(cols.saturating_sub(1))),
            gdk::Key::Page_Up => (r.saturating_sub(page), c),
            gdk::Key::Page_Down => ((r + page).min(rows.saturating_sub(1)), c),
            gdk::Key::Home if ctrl => (0, c),
            gdk::Key::End if ctrl => (rows.saturating_sub(1), c),
            gdk::Key::Home => (r, 0),
            gdk::Key::End => (r, cols.saturating_sub(1)),
            _ => return KeyResult::Ignored,
        };
        self.select(to.0, to.1, true);
        KeyResult::Handled
    }
}

/// One line, and not more than can be seen.
fn shown(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= SHOWN_CHARS && !text.contains(['\n', '\r', '\t']) {
        return text.into();
    }
    text.chars().take(SHOWN_CHARS).map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect::<String>().into()
}

pub fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-grid { background: transparent; }
             .sbircia-grid > listview > row > cell { padding: 0; }
             .sbircia-grid > header > button { font-weight: 600; }
             .sbircia-cell { padding: 3px 8px; border-radius: 5px; margin: 1px; }
             .sbircia-cell-number { font-feature-settings: 'tnum'; }
             .sbircia-cell-special { font-style: italic; opacity: 0.5; }
             .sbircia-cell-selected { background: alpha(@accent_bg_color, 0.22); box-shadow: inset 0 0 0 1px alpha(@accent_bg_color, 0.7); }
             .sbircia-row-number { padding: 3px 8px; font-size: 0.85em; font-feature-settings: 'tnum'; opacity: 0.45; }
             .sbircia-tab { padding: 2px 12px; }
             .sbircia-tab-hidden { font-style: italic; opacity: 0.6; }",
        );
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}
