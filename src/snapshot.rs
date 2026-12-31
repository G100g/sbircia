//! Development aid, compiled only in debug builds: with `SBIRCIA_SNAPSHOT=out.png`, `sbircia FILE`
//! waits until the preview is ready (the subtitle is set once a viewer is chosen), then
//! `SBIRCIA_DELAY` milliseconds more (default 700) for it to draw, saves a PNG of the window,
//! prints the window title and subtitle on stdout, and exits. Stops waiting for the preview after
//! 20 seconds and for the first frame after 30.
//! Used by samples/gallery.py.

use adw::prelude::*;
use gtk::glib;
use std::time::Duration;

pub fn arm(app: &adw::Application) {
    let Ok(out) = std::env::var("SBIRCIA_SNAPSHOT") else { return };
    let delay = std::env::var("SBIRCIA_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(700);
    let app = app.clone();
    let started = std::time::Instant::now();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let window = app.windows().into_iter().find(|w| w.is_visible());
        let ready = window.as_ref().and_then(|w| find_title(w.upcast_ref())).is_some_and(|t| !t.subtitle().is_empty());
        if !ready && started.elapsed() < Duration::from_secs(20) {
            return glib::ControlFlow::Continue;
        }
        let out = out.clone();
        // A big preview can keep the main loop busy before its first frame: retry until the
        // window has something to show.
        glib::timeout_add_local_once(Duration::from_millis(if ready { delay } else { 0 }), move || {
            let Some(window) = window else {
                eprintln!("sbircia: snapshot: no visible window");
                std::process::exit(1);
            };
            glib::timeout_add_local(Duration::from_millis(100), move || match save(window.upcast_ref(), &out) {
                Ok(()) => {
                    if let Some(title) = find_title(window.upcast_ref()) {
                        println!("{}\t{}", title.title(), title.subtitle());
                    }
                    std::process::exit(0);
                }
                Err(_) if started.elapsed() < Duration::from_secs(30) => glib::ControlFlow::Continue,
                Err(e) => {
                    eprintln!("sbircia: snapshot failed: {e}");
                    std::process::exit(1);
                }
            });
        });
        glib::ControlFlow::Break
    });
}

fn save(widget: &gtk::Widget, path: &str) -> Result<(), String> {
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, widget.width() as f64, widget.height() as f64);
    let node = snapshot.to_node().ok_or("empty window")?;
    let renderer = widget.native().and_then(|n| n.renderer()).ok_or("no renderer")?;
    renderer.render_texture(&node, None).save_to_png(path).map_err(|e| e.to_string())
}

fn find_title(root: &gtk::Widget) -> Option<adw::WindowTitle> {
    let mut stack = vec![root.clone()];
    while let Some(widget) = stack.pop() {
        if let Ok(title) = widget.clone().downcast::<adw::WindowTitle>() {
            return Some(title);
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            stack.push(c);
        }
    }
    None
}
