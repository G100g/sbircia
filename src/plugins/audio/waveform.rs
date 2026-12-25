//! The waveform widget: bars of min/max amplitude, the played part brighter, a playhead.
//! Click or drag to seek. Draws whatever part of the analysis has arrived so far.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};
use std::cell::{Cell, RefCell};

/// Bar width and gap, logical pixels.
const BAR: f32 = 2.0;
const GAP: f32 = 1.0;

type SeekHandler = Box<dyn Fn(f64)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Waveform {
        pub peaks: RefCell<Vec<[f32; 2]>>,
        /// Buckets the whole file will have (from its duration), 0 if unknown.
        pub expected: Cell<usize>,
        /// Playback position, 0..1.
        pub position: Cell<f64>,
        /// Highest absolute amplitude so far: the drawing is normalized to it, so quiet
        /// recordings are readable (the loudness numbers tell the absolute level).
        pub peak: Cell<f32>,
        pub on_seek: RefCell<Option<SeekHandler>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Waveform {
        const NAME: &'static str = "SbirciaWaveform";
        type Type = super::Waveform;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("sbircia-waveform");
            klass.set_accessible_role(gtk::AccessibleRole::Slider);
        }
    }

    impl ObjectImpl for Waveform {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_cursor_from_name(Some("pointer"));
            obj.set_hexpand(true);

            let drag = gtk::GestureDrag::new();
            let start = std::rc::Rc::new(Cell::new(0.0f64));
            let (weak, s) = (obj.downgrade(), start.clone());
            drag.connect_drag_begin(move |_, x, _| {
                s.set(x);
                if let Some(w) = weak.upgrade() {
                    w.seek_to_x(x);
                }
            });
            let weak = obj.downgrade();
            drag.connect_drag_update(move |_, dx, _| {
                if let Some(w) = weak.upgrade() {
                    w.seek_to_x(start.get() + dx);
                }
            });
            obj.add_controller(drag);
        }
    }

    impl WidgetImpl for Waveform {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            match orientation {
                gtk::Orientation::Horizontal => (120, 600, -1, -1),
                _ => (64, 96, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            let peaks = self.peaks.borrow();
            let total = self.expected.get().max(peaks.len());
            if total == 0 || w <= 0.0 {
                return;
            }
            let fg = widget.color();
            let played = gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), 0.85);
            let rest = gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), 0.28);
            let position = self.position.get() as f32;
            let mid = h / 2.0;
            // Normalize, but do not blow up silence or noise.
            let scale = mid / self.peak.get().max(0.02);
            let columns = ((w + GAP) / (BAR + GAP)).floor().max(1.0) as usize;
            for c in 0..columns {
                let from = c * total / columns;
                let to = ((c + 1) * total / columns).max(from + 1);
                if from >= peaks.len() {
                    break; // not analysed yet
                }
                let (mut lo, mut hi) = (0.0f32, 0.0f32);
                for p in &peaks[from..to.min(peaks.len())] {
                    lo = lo.min(p[0]);
                    hi = hi.max(p[1]);
                }
                let top = (mid - hi * scale).max(0.0);
                let bottom = (mid - lo * scale).min(h);
                let height = (bottom - top).max(1.0);
                let x = c as f32 * (BAR + GAP);
                let color = if (x + BAR / 2.0) / w < position { &played } else { &rest };
                snapshot.append_color(color, &graphene::Rect::new(x, top.min(mid - 0.5), BAR, height));
            }
            // Playhead.
            let x = (position * w).clamp(0.0, w - 1.0);
            snapshot.append_color(&fg, &graphene::Rect::new(x, 0.0, 1.0, h));
        }
    }
}

glib::wrapper! {
    pub struct Waveform(ObjectSubclass<imp::Waveform>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Waveform {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Waveform {
    pub fn set_expected(&self, buckets: usize) {
        self.imp().expected.set(buckets);
        self.queue_draw();
    }

    pub fn append(&self, peaks: &[[f32; 2]]) {
        let peak = peaks.iter().fold(self.imp().peak.get(), |m, p| m.max(-p[0]).max(p[1]));
        self.imp().peak.set(peak);
        self.imp().peaks.borrow_mut().extend_from_slice(peaks);
        self.queue_draw();
    }

    pub fn set_position(&self, fraction: f64) {
        let f = fraction.clamp(0.0, 1.0);
        if (self.imp().position.replace(f) - f).abs() > 1e-4 {
            self.queue_draw();
        }
    }

    pub fn connect_seek(&self, f: impl Fn(f64) + 'static) {
        self.imp().on_seek.replace(Some(Box::new(f)));
    }

    fn seek_to_x(&self, x: f64) {
        let w = self.width().max(1) as f64;
        let fraction = (x / w).clamp(0.0, 1.0);
        self.set_position(fraction);
        if let Some(f) = self.imp().on_seek.borrow().as_ref() {
            f(fraction);
        }
    }
}
