//! Zoomable image view: fit to window by default, zoom with buttons, keys,
//! Ctrl+wheel, pinch or double click; drag to pan.
//!
//! Exposes the actions `zoom.in`, `zoom.out`, `zoom.fit` and `zoom.original`
//! on the widget itself, so the window can bind keys to them.

use crate::i18n::gettext;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const STEP: f64 = 1.25;
const MIN_SCALE: f64 = 0.05;
const MAX_SCALE: f64 = 16.0;

struct State {
    /// Whole view (overlay). Redrawn explicitly: GTK does not always propagate
    /// the redraw of the scrolled picture up to it, and the old frame stays on screen.
    view: gtk::Overlay,
    scroller: gtk::ScrolledWindow,
    picture: gtk::Picture,
    label: gtk::Label,
    /// Texture size in pixels.
    tex_width: f64,
    tex_height: f64,
    /// None = fit to window.
    scale: Cell<Option<f64>>,
}

impl State {
    /// Texture size in logical pixels: at 100% one texture pixel = one device pixel.
    fn size(&self) -> (f64, f64) {
        let device = self.picture.scale_factor().max(1) as f64;
        (self.tex_width / device, self.tex_height / device)
    }

    /// Scale currently on screen, also in fit mode.
    fn effective_scale(&self) -> f64 {
        if let Some(s) = self.scale.get() {
            return s;
        }
        let w = self.scroller.width() as f64;
        let h = self.scroller.height() as f64;
        if w <= 0.0 || h <= 0.0 {
            return 1.0;
        }
        let (iw, ih) = self.size();
        (w / iw).min(h / ih).min(1.0)
    }

    fn set_scale(&self, scale: Option<f64>) {
        let scale = scale.map(|s| s.clamp(MIN_SCALE, MAX_SCALE));

        // Keep the point at the center of the view where it is.
        let (hadj, vadj) = (self.scroller.hadjustment(), self.scroller.vadjustment());
        let ratio = |a: &gtk::Adjustment| {
            if a.upper() > 0.0 { (a.value() + a.page_size() / 2.0) / a.upper() } else { 0.5 }
        };
        let (rx, ry) = (ratio(&hadj), ratio(&vadj));

        self.scale.set(scale);
        match scale {
            None => {
                self.scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Never);
                self.picture.set_content_fit(gtk::ContentFit::ScaleDown);
                self.picture.set_size_request(-1, -1);
            }
            Some(s) => {
                self.scroller.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
                let (w, h) = self.size();
                self.picture.set_content_fit(gtk::ContentFit::Contain);
                self.picture.set_size_request((w * s).round() as i32, (h * s).round() as i32);
            }
        }
        self.update_label();
        self.view.queue_draw();

        if scale.is_some() {
            // The adjustments know the new size only after the next layout.
            let view = self.view.downgrade();
            glib::idle_add_local_once(move || {
                for (a, r) in [(hadj, rx), (vadj, ry)] {
                    a.set_value(r * a.upper() - a.page_size() / 2.0);
                }
                if let Some(v) = view.upgrade() {
                    v.queue_draw();
                }
            });
        }
    }

    fn zoom_by(&self, factor: f64) {
        self.set_scale(Some(self.effective_scale() * factor));
    }

    fn update_label(&self) {
        let text = match self.scale.get() {
            // Translators: zoom level when the image fits the window.
            None => gettext("Fit"),
            Some(s) => format!("{:.0}%", s * 100.0),
        };
        self.label.set_text(&text);
    }
}

pub fn image_view(texture: &gdk::Texture) -> gtk::Widget {
    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::ScaleDown);
    picture.set_can_shrink(true);
    picture.set_halign(gtk::Align::Center);
    picture.set_valign(gtk::Align::Center);

    let scroller = gtk::ScrolledWindow::builder()
        .child(&picture)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();

    let label = gtk::Label::new(Some(&gettext("Fit")));
    label.set_width_chars(6);

    let overlay = gtk::Overlay::new();
    let state = Rc::new(State {
        view: overlay.clone(),
        scroller: scroller.clone(),
        picture: picture.clone(),
        label: label.clone(),
        tex_width: texture.width() as f64,
        tex_height: texture.height() as f64,
        scale: Cell::new(None),
    });

    overlay.set_child(Some(&scroller));
    let revealer = controls(&label);
    overlay.add_overlay(&revealer);
    autohide(&overlay, &revealer);

    install_actions(&overlay, &state);
    install_gestures(&scroller, &state);

    // Same redraw problem when scrolling (drag, wheel, scrollbars).
    for adj in [scroller.hadjustment(), scroller.vadjustment()] {
        let view = overlay.downgrade();
        adj.connect_value_changed(move |_| {
            if let Some(v) = view.upgrade() {
                v.queue_draw();
            }
        });
    }
    overlay.upcast()
}

/// Floating buttons, bottom right: (−) [percentage] (+), shown while the pointer moves.
fn controls(label: &gtk::Label) -> gtk::Revealer {
    let round = |icon: &str, action: &str, tooltip: &str| {
        let b = gtk::Button::builder().icon_name(icon).action_name(action).tooltip_text(tooltip).build();
        b.add_css_class("osd");
        b.add_css_class("circular");
        b
    };
    label.add_css_class("numeric");
    let level = gtk::Button::builder()
        .child(label)
        .action_name("zoom.toggle")
        .tooltip_text(gettext("Fit to window / actual size (0, 1, double click)"))
        .build();
    level.add_css_class("osd");
    level.add_css_class("pill");

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    bar.append(&round("zoom-out-symbolic", "zoom.out", &gettext("Zoom out (−, Ctrl+wheel)")));
    bar.append(&level);
    bar.append(&round("zoom-in-symbolic", "zoom.in", &gettext("Zoom in (+, Ctrl+wheel)")));

    gtk::Revealer::builder()
        .child(&bar)
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .margin_end(18)
        .margin_bottom(18)
        .build()
}

/// Show the controls on pointer motion; hide them after a moment of stillness
/// (not while the pointer is on them).
fn autohide(view: &impl IsA<gtk::Widget>, revealer: &gtk::Revealer) {
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let hovering = Rc::new(Cell::new(false));

    let hover = gtk::EventControllerMotion::new();
    {
        let hovering = hovering.clone();
        hover.connect_enter(move |_, _, _| hovering.set(true));
    }
    {
        let hovering = hovering.clone();
        hover.connect_leave(move |_| hovering.set(false));
    }
    revealer.add_controller(hover);

    let motion = gtk::EventControllerMotion::new();
    let revealer = revealer.clone();
    motion.connect_motion(move |_, _, _| {
        revealer.set_reveal_child(true);
        if let Some(id) = timer.take() {
            id.remove();
        }
        let (r, t, h) = (revealer.downgrade(), timer.clone(), hovering.clone());
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            t.take();
            if let Some(r) = r.upgrade() {
                if !h.get() {
                    r.set_reveal_child(false);
                }
            }
        });
        timer.replace(Some(id));
    });
    view.add_controller(motion);
}

fn install_actions(widget: &impl IsA<gtk::Widget>, state: &Rc<State>) {
    let group = gio::SimpleActionGroup::new();
    let add = |name: &str, f: fn(&State)| {
        let action = gio::SimpleAction::new(name, None);
        let state = Rc::downgrade(state);
        action.connect_activate(move |_, _| {
            if let Some(s) = state.upgrade() {
                f(&s);
            }
        });
        group.add_action(&action);
    };
    add("in", |s| s.zoom_by(STEP));
    add("out", |s| s.zoom_by(1.0 / STEP));
    add("fit", |s| s.set_scale(None));
    add("original", |s| s.set_scale(Some(1.0)));
    add("toggle", |s| s.set_scale(if s.scale.get().is_none() { Some(1.0) } else { None }));
    widget.insert_action_group("zoom", Some(&group));
}

fn install_gestures(scroller: &gtk::ScrolledWindow, state: &Rc<State>) {
    // Ctrl + wheel / touchpad scroll.
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    // Capture: run before the scrolled window, which would otherwise scroll instead of zooming.
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(state);
    scroll.connect_scroll(move |ctl, _, dy| {
        let Some(s) = weak.upgrade() else { return glib::Propagation::Proceed };
        if !ctl.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) || dy == 0.0 {
            return glib::Propagation::Proceed;
        }
        s.zoom_by(STEP.powf(-dy.clamp(-1.0, 1.0)));
        glib::Propagation::Stop
    });
    scroller.add_controller(scroll);

    // Touchpad / touchscreen pinch.
    let pinch = gtk::GestureZoom::new();
    let start = Rc::new(Cell::new(1.0));
    {
        let (weak, start) = (Rc::downgrade(state), start.clone());
        pinch.connect_begin(move |_, _| {
            if let Some(s) = weak.upgrade() {
                start.set(s.effective_scale());
            }
        });
    }
    let weak = Rc::downgrade(state);
    pinch.connect_scale_changed(move |_, factor| {
        if let Some(s) = weak.upgrade() {
            s.set_scale(Some(start.get() * factor));
        }
    });
    scroller.add_controller(pinch);

    // Double click: fit <-> 100%.
    let click = gtk::GestureClick::new();
    let weak = Rc::downgrade(state);
    click.connect_pressed(move |_, n, _, _| {
        if n == 2 {
            if let Some(s) = weak.upgrade() {
                s.set_scale(if s.scale.get().is_none() { Some(1.0) } else { None });
            }
        }
    });
    scroller.add_controller(click);

    // Drag to pan when zoomed in.
    let drag = gtk::GestureDrag::new();
    let origin = Rc::new(Cell::new((0.0, 0.0)));
    {
        let (scroller, origin) = (scroller.clone(), origin.clone());
        drag.connect_drag_begin(move |_, _, _| {
            origin.set((scroller.hadjustment().value(), scroller.vadjustment().value()));
        });
    }
    let scroller_c = scroller.clone();
    drag.connect_drag_update(move |_, dx, dy| {
        let (x, y) = origin.get();
        scroller_c.hadjustment().set_value(x - dx);
        scroller_c.vadjustment().set_value(y - dy);
    });
    scroller.add_controller(drag);
}
