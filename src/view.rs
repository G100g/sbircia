//! What the window shows: a `View`.
//!
//! Every preview — an image produced by an external plugin, a video player, an archive
//! browser — ends up as a `View`. The window owns exactly one at a time and tells it when
//! it goes away (`unload`), so a view can stop playback, kill workers, free memory.

use adw::prelude::*;
use gtk::gdk;

/// Answer of a view to a key press (see `View::key_pressed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyResult {
    /// The view did something with the key: nobody else sees it.
    Handled,
    /// Let GTK deliver the key to the focused widget (a list, a text entry…),
    /// skipping the window shortcuts (arrows = next file, Enter = open, f = fullscreen…).
    PassThrough,
    /// Not interested: the window shortcuts apply.
    Ignored,
}

pub trait View {
    /// The content of the window, below the header bar.
    fn widget(&self) -> gtk::Widget;

    /// Extra widgets for the header bar (packed at the end, before the Open button).
    fn header_widgets(&self) -> Vec<gtk::Widget> {
        Vec::new()
    }

    /// Short text for the window subtitle ("3:24 · 1920×1080", "128 file · 34 MB").
    fn description(&self) -> Option<String> {
        None
    }

    /// Called for every key press *before* the window shortcuts.
    fn key_pressed(&self, _key: gdk::Key, _state: gdk::ModifierType) -> KeyResult {
        KeyResult::Ignored
    }

    /// The view leaves the window (another file, window hidden). Stop what is running.
    fn unload(&self) {}
}

/// A view that is just a widget (image, text, info card, loading page).
pub struct WidgetView(pub gtk::Widget);

impl View for WidgetView {
    fn widget(&self) -> gtk::Widget {
        self.0.clone()
    }
}

/// What a view may ask of the window that hosts it.
#[derive(Clone)]
pub struct Host {
    window: gtk::Window,
    toasts: adw::ToastOverlay,
}

impl Host {
    pub fn new(window: gtk::Window, toasts: adw::ToastOverlay) -> Self {
        Self { window, toasts }
    }

    /// Parent for dialogs (file chooser, "open with").
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    pub fn toast(&self, toast: adw::Toast) {
        self.toasts.add_toast(toast);
    }

    pub fn notify(&self, message: &str) {
        self.toast(adw::Toast::new(message));
    }

    /// Is the keyboard focus inside `widget`?
    pub fn has_focus_in(&self, widget: &impl IsA<gtk::Widget>) -> bool {
        GtkWindowExt::focus(&self.window).is_some_and(|f| f.is_ancestor(widget) || &f == widget.as_ref())
    }

    /// Give the keyboard back to the window shortcuts (arrows navigate files again).
    pub fn release_focus(&self) {
        GtkWindowExt::set_focus(&self.window, gtk::Widget::NONE);
    }
}
