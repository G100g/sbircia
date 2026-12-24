//! The preview window. Hidden instead of destroyed, so the next preview opens instantly.

use crate::meta::FileMeta;
use crate::plugins::Registry;
use crate::render;
use adw::prelude::*;
use gtk::glib::translate::IntoGlib;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Callback<T> = RefCell<Option<Box<dyn Fn(T)>>>;

/// Size the window gets every time it is opened again.
const DEFAULT_WIDTH: i32 = 900;
const DEFAULT_HEIGHT: i32 = 650;

pub struct Inner {
    window: adw::Window,
    title: adw::WindowTitle,
    toolbar: adw::ToolbarView,
    open_button: adw::SplitButton,
    /// File currently shown (for the Open button).
    file: RefCell<Option<gio::File>>,
    /// Default application for the current file, once its type is known.
    app: RefCell<Option<gio::AppInfo>>,
    registry: Rc<Registry>,
    job: RefCell<Option<glib::JoinHandle<()>>>,
    quit_on_hide: Cell<bool>,
    on_navigate: Callback<u32>,
    on_visible: Callback<bool>,
}

#[derive(Clone)]
pub struct PreviewWindow(Rc<Inner>);

impl PreviewWindow {
    pub fn new(app: &adw::Application, registry: Rc<Registry>) -> Self {
        let title = adw::WindowTitle::new("", "");
        let open_button = adw::SplitButton::builder()
            .label("Apri")
            .action_name("preview.open")
            .tooltip_text("Apri con l'applicazione predefinita (Invio)")
            .dropdown_tooltip("Altre applicazioni")
            .menu_model(&{
                let menu = gio::Menu::new();
                menu.append(Some("Apri con un'altra applicazione…"), Some("preview.open-with"));
                menu
            })
            .build();
        open_button.add_css_class("suggested-action");

        let header = adw::HeaderBar::builder()
            .title_widget(&title)
            // Only the close button: no minimize / maximize.
            .decoration_layout(":close")
            .build();
        header.pack_end(&open_button);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);

        let window = adw::Window::builder()
            .application(app)
            .default_width(DEFAULT_WIDTH)
            .default_height(DEFAULT_HEIGHT)
            .content(&toolbar)
            .hide_on_close(true)
            .build();

        let this = Self(Rc::new(Inner {
            window,
            title,
            toolbar,
            open_button,
            file: RefCell::new(None),
            app: RefCell::new(None),
            registry,
            job: RefCell::new(None),
            quit_on_hide: Cell::new(false),
            on_navigate: RefCell::new(None),
            on_visible: RefCell::new(None),
        }));
        this.setup_actions();
        this.setup_keys();
        this.setup_visibility();
        this
    }

    fn setup_actions(&self) {
        let group = gio::SimpleActionGroup::new();
        for (name, always_ask) in [("open", false), ("open-with", true)] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&self.0);
            action.connect_activate(move |_, _| {
                if let Some(inner) = weak.upgrade() {
                    PreviewWindow(inner).open_external(always_ask);
                }
            });
            group.add_action(&action);
        }
        self.0.window.insert_action_group("preview", Some(&group));
    }

    /// Open the current file in another application, then get out of the way.
    /// Directly with the default app; with the chooser if asked or if there is no default.
    fn open_external(&self, always_ask: bool) {
        let Some(file) = self.0.file.borrow().clone() else { return };
        if !always_ask {
            if let Some(app) = self.0.app.borrow().clone() {
                let context = WidgetExt::display(&self.0.window).app_launch_context();
                match app.launch(&[file.clone()], Some(&context)) {
                    Ok(()) => {
                        self.hide();
                        return;
                    }
                    Err(e) => eprintln!("sbircia: open with {}: {e}", app.name()),
                }
            }
        }
        let launcher = gtk::FileLauncher::new(Some(&file));
        launcher.set_always_ask(always_ask);
        let weak = Rc::downgrade(&self.0);
        launcher.launch(Some(&self.0.window), gio::Cancellable::NONE, move |result| {
            match result {
                Ok(()) => {
                    if let Some(inner) = weak.upgrade() {
                        PreviewWindow(inner).hide();
                    }
                }
                // Dismissing the "open with" dialog is not an error worth reporting.
                Err(e) if e.matches(gtk::DialogError::Dismissed) => {}
                Err(e) => eprintln!("sbircia: open: {e}"),
            }
        });
    }

    fn toggle_fullscreen(&self) {
        let w = &self.0.window;
        if w.is_fullscreen() {
            w.unfullscreen();
        } else {
            w.fullscreen();
        }
    }

    fn zoom(&self, action: &str) -> glib::Propagation {
        match self.0.toolbar.content() {
            Some(content) if content.activate_action(action, None).is_ok() => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        }
    }

    fn setup_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        // Capture phase: arrows navigate even when a text view has focus.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&self.0);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
            let this = PreviewWindow(inner);
            let direction = match key {
                gdk::Key::Escape | gdk::Key::space => {
                    this.hide();
                    return glib::Propagation::Stop;
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    this.open_external(false);
                    return glib::Propagation::Stop;
                }
                gdk::Key::F11 | gdk::Key::f => {
                    this.toggle_fullscreen();
                    return glib::Propagation::Stop;
                }
                // Zoom keys go to the content, if it supports zoom (see zoom.rs).
                gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => return this.zoom("zoom.in"),
                gdk::Key::minus | gdk::Key::KP_Subtract => return this.zoom("zoom.out"),
                gdk::Key::_0 | gdk::Key::KP_0 => return this.zoom("zoom.fit"),
                gdk::Key::_1 | gdk::Key::KP_1 => return this.zoom("zoom.original"),
                gdk::Key::Left => gtk::DirectionType::Left,
                gdk::Key::Right => gtk::DirectionType::Right,
                gdk::Key::Up => gtk::DirectionType::Up,
                gdk::Key::Down => gtk::DirectionType::Down,
                _ => return glib::Propagation::Proceed,
            };
            if let Some(cb) = this.0.on_navigate.borrow().as_ref() {
                cb(direction.into_glib() as u32);
            }
            glib::Propagation::Stop
        });
        self.0.window.add_controller(keys);
    }

    fn setup_visibility(&self) {
        let weak = Rc::downgrade(&self.0);
        self.0.window.connect_visible_notify(move |w| {
            let Some(inner) = weak.upgrade() else { return };
            let visible = w.is_visible();
            if let Some(cb) = inner.on_visible.borrow().as_ref() {
                cb(visible);
            }
            if !visible {
                // Next time it opens fresh: default size, not fullscreen / maximized.
                // (While navigating with the arrows it stays visible and keeps its size.)
                w.unfullscreen();
                w.unmaximize();
                w.set_default_size(DEFAULT_WIDTH, DEFAULT_HEIGHT);
                if let Some(job) = inner.job.take() {
                    job.abort();
                }
                if inner.quit_on_hide.get() {
                    if let Some(app) = w.application() {
                        app.quit();
                    }
                }
            }
        });
    }

    pub fn set_quit_on_hide(&self, quit: bool) {
        self.0.quit_on_hide.set(quit);
    }

    pub fn connect_navigate(&self, f: impl Fn(u32) + 'static) {
        self.0.on_navigate.replace(Some(Box::new(f)));
    }

    pub fn connect_visible(&self, f: impl Fn(bool) + 'static) {
        self.0.on_visible.replace(Some(Box::new(f)));
    }

    pub fn is_visible(&self) -> bool {
        self.0.window.is_visible()
    }

    pub fn hide(&self) {
        self.0.window.set_visible(false);
    }

    /// Make the preview a child of the Nautilus window that asked for it
    /// (`parent` is the exported handle Nautilus sends, "wayland:…").
    /// The compositor then keeps it above Nautilus, centers it on it,
    /// and treats it as a secondary window (not listed in Alt+Tab).
    fn attach_to_parent(&self, parent: Option<&str>) {
        let Some(handle) = parent.and_then(|p| p.strip_prefix("wayland:")).filter(|h| !h.is_empty()) else {
            return;
        };
        let window = &self.0.window;
        WidgetExt::realize(window);
        let Some(toplevel) = window.surface().and_downcast::<gdk_wayland::WaylandToplevel>() else { return };
        if !toplevel.set_transient_for_exported(handle) {
            eprintln!("sbircia: cannot attach to the Nautilus window ({handle})");
        }
    }

    pub fn show_file(&self, file: gio::File, activation_token: Option<String>, parent: Option<String>) {
        // Cancel the previous preview (also kills its plugin process).
        if let Some(job) = self.0.job.take() {
            job.abort();
        }

        let name = file
            .basename()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.uri().to_string());
        self.0.file.replace(Some(file.clone()));
        self.0.app.replace(None);
        self.0.open_button.set_label("Apri");
        self.0.title.set_title(&name);
        self.0.title.set_subtitle("");
        self.0.toolbar.set_content(Some(&render::status_widget("Caricamento…", &name)));

        if let Some(token) = activation_token.filter(|t| !t.is_empty()) {
            self.0.window.set_startup_id(&token);
        }
        self.attach_to_parent(parent.as_deref());
        self.0.window.present();

        let this = self.clone();
        let handle = glib::spawn_future_local(async move {
            let meta = match FileMeta::query(&file).await {
                Ok(m) => m,
                Err(e) => {
                    this.0.toolbar.set_content(Some(&render::status_widget("Impossibile leggere il file", &format!("{e:#}"))));
                    return;
                }
            };
            let app = gio::AppInfo::default_for_type(&meta.content_type, false);
            if let Some(app) = &app {
                this.0.open_button.set_label(&format!("Apri con {}", app.display_name()));
            }
            this.0.app.replace(app);
            let resolved = render::resolve(&this.0.registry, &meta).await;
            this.0.title.set_subtitle(&format!("{} · {}", meta.mime, resolved.source));
            this.0.toolbar.set_content(Some(&render::widget_for(&resolved, &meta)));
        });
        self.0.job.replace(Some(handle));
    }
}
