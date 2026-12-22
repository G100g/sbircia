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

pub struct Inner {
    window: adw::Window,
    title: adw::WindowTitle,
    toolbar: adw::ToolbarView,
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
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);

        let window = adw::Window::builder()
            .application(app)
            .default_width(900)
            .default_height(650)
            .content(&toolbar)
            .hide_on_close(true)
            .build();

        let this = Self(Rc::new(Inner {
            window,
            title,
            toolbar,
            registry,
            job: RefCell::new(None),
            quit_on_hide: Cell::new(false),
            on_navigate: RefCell::new(None),
            on_visible: RefCell::new(None),
        }));
        this.setup_keys();
        this.setup_visibility();
        this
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

    pub fn show_file(&self, file: gio::File, activation_token: Option<String>) {
        // Cancel the previous preview (also kills its plugin process).
        if let Some(job) = self.0.job.take() {
            job.abort();
        }

        let name = file
            .basename()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.uri().to_string());
        self.0.title.set_title(&name);
        self.0.title.set_subtitle("");
        self.0.toolbar.set_content(Some(&render::status_widget("Caricamento…", &name)));

        if let Some(token) = activation_token.filter(|t| !t.is_empty()) {
            self.0.window.set_startup_id(&token);
        }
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
            let resolved = render::resolve(&this.0.registry, &meta).await;
            this.0.title.set_subtitle(&format!("{} · {}", meta.mime, resolved.source));
            this.0.toolbar.set_content(Some(&render::widget_for(&resolved, &meta)));
        });
        self.0.job.replace(Some(handle));
    }
}
