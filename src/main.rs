//! sbircia — file previewer for GNOME Nautilus, extended with plugins and scripts.
//!
//! Two modes:
//!   sbircia            D-Bus service (org.gnome.NautilusPreviewer), started by Nautilus
//!   sbircia FILE       open one file directly (development / testing)

mod dbus;
mod i18n;
mod meta;
mod plugins;
mod registry;
mod render;
mod scripts;
#[cfg(debug_assertions)]
mod snapshot;
mod thumbnail;
mod view;
mod window;
mod zoom;

use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

const APP_ID: &str = "io.github.g100g.Sbircia";

fn main() -> glib::ExitCode {
    i18n::init();
    let args: Vec<String> = std::env::args().collect();
    let file_arg = args.get(1).cloned();

    match file_arg.as_deref() {
        Some("-h" | "--help") => {
            println!(
                "{}",
                i18n::gettext(
                    "Usage: sbircia [FILE]\n       sbircia --list   the plugins and scripts found\n\nWithout arguments it runs as the D-Bus service for Nautilus."
                )
            );
            return glib::ExitCode::SUCCESS;
        }
        Some("--list" | "--list-plugins") => {
            for p in registry::Registry::load().previewers() {
                println!("{:>4}  {:<7} {:<16} {}", p.manifest.priority, p.kind_name(), p.manifest.name, p.origin());
            }
            return glib::ExitCode::SUCCESS;
        }
        _ => {}
    }

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(move |app| {
        let registry = Rc::new(registry::Registry::load());
        let win = window::PreviewWindow::new(app, registry);

        match &file_arg {
            Some(path) => {
                // Development mode: one file, quit when the window closes.
                win.set_quit_on_hide(true);
                // Keep the window state alive: callbacks only hold weak references to it.
                let keep = win.clone();
                app.connect_shutdown(move |_| {
                    let _ = &keep;
                });
                win.show_file(gio::File::for_commandline_arg(path), None, None);
                #[cfg(debug_assertions)]
                snapshot::arm(app);
            }
            None => {
                // Service mode: stay alive with no visible window.
                std::mem::forget(app.hold());
                glib::spawn_future_local(dbus::serve(win));
            }
        }
    });

    // Do not pass FILE to GApplication: we handle it ourselves.
    app.run_with_args(&args[..1])
}
