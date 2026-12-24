//! sbircia — file previewer for GNOME Nautilus, extended with plugins and scripts.
//!
//! Two modes:
//!   sbircia            D-Bus service (org.gnome.NautilusPreviewer), started by Nautilus
//!   sbircia FILE       open one file directly (development / testing)

mod dbus;
mod meta;
mod plugins;
mod registry;
mod render;
mod scripts;
mod thumbnail;
mod view;
mod window;
mod zoom;

use adw::prelude::*;
use gtk::{gio, glib};
use std::rc::Rc;

const APP_ID: &str = "io.github.g100g.Sbircia";

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let file_arg = args.get(1).cloned();

    match file_arg.as_deref() {
        Some("-h" | "--help") => {
            println!("Uso: sbircia [FILE]\n      sbircia --list   plugin e script trovati\n\nSenza argomenti parte come servizio D-Bus per Nautilus.");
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
