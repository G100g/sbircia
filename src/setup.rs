//! `sbircia --enable` / `--disable`: make sbircia Nautilus' previewer for the current user.
//!
//! D-Bus looks for `org.gnome.NautilusPreviewer.service` in the user data folder before the
//! system ones, so a file in `$XDG_DATA_HOME/dbus-1/services` wins over Sushi's in /usr/share.
//! Packages install sbircia system-wide without that file (it would conflict with Sushi's):
//! each user opts in, and Sushi stays installed.

use gtk::{gio, glib};
use std::path::PathBuf;

const NAME: &str = "org.gnome.NautilusPreviewer";

fn service_file() -> PathBuf {
    glib::user_data_dir().join("dbus-1/services").join(format!("{NAME}.service"))
}

/// Writes the user service file pointing at this executable.
pub fn enable() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let file = service_file();
    std::fs::create_dir_all(file.parent().unwrap())?;
    std::fs::write(&file, format!("[D-BUS Service]\nName={NAME}\nExec={}\n", exe.display()))?;
    restart_previewer();
    Ok(exe)
}

/// Removes the user service file, if it is ours. Returns false when there was none.
pub fn disable() -> anyhow::Result<bool> {
    let file = service_file();
    match std::fs::read_to_string(&file) {
        Ok(text) if text.contains("sbircia") => {
            std::fs::remove_file(&file)?;
            restart_previewer();
            Ok(true)
        }
        Ok(_) => anyhow::bail!("{} belongs to another previewer: left untouched", file.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Makes the bus read the new service file and stops the running previewer (Sushi or an older
/// sbircia), so that Nautilus' next request starts the right one. Best effort: without a
/// session bus (e.g. over SSH) the change applies at the next login.
fn restart_previewer() {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    let call = |method: &str, args: Option<&glib::Variant>| {
        bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            args,
            None,
            gio::DBusCallFlags::NONE,
            2000,
            gio::Cancellable::NONE,
        )
        .ok()
    };
    // dbus-broker does not notice new service directories by itself.
    call("ReloadConfig", None);
    let pid = call("GetConnectionUnixProcessID", Some(&(NAME,).into()))
        .and_then(|reply| reply.get::<(u32,)>())
        .map(|(pid,)| pid);
    if let Some(pid) = pid.filter(|&pid| pid != std::process::id()) {
        // SAFETY: kill() has no memory-safety requirements.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
}
