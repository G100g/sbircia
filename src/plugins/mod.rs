//! Plugin registry.
//!
//! Two kinds of plugins, chosen with the same rules (MIME / extension / priority):
//!
//! * **external** — a folder with a `plugin.toml` and any executable. The program converts the
//!   file into an image or text (protocol in `external.rs`). Easy to write, no compiling.
//! * **native** — Rust code inside sbircia (`NativePlugin`). It builds an interactive `View`:
//!   a video player, an archive browser.
//!
//! Search path for external plugins (first match of a name wins, so the user can override):
//!   $SBIRCIA_PLUGIN_PATH (dirs separated by ':')
//!   $XDG_DATA_HOME/sbircia/plugins        (~/.local/share/sbircia/plugins)
//!   $XDG_DATA_DIRS/sbircia/plugins        (/usr/share/sbircia/plugins, ...)
//!
//! An external plugin with the same `name` as a native one replaces it. A `plugin.toml` with
//! only `name = "video"` and `disabled = true` turns a plugin off (native or system-wide).

mod archive;
mod external;
mod video;

use crate::meta::FileMeta;
use crate::view::{Host, View};
use anyhow::bail;
use gtk::{gio, glib};
use serde::Deserialize;
use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

pub type LocalBoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub name: String,
    /// MIME types. Exact ("text/markdown"), parent types work too ("text/plain"
    /// matches "text/x-python"), or a prefix wildcard ("image/*").
    #[serde(default)]
    pub mime: Vec<String>,
    /// Extensions without the dot, case-insensitive. Useful when the system
    /// does not know the MIME type (e.g. 3MF is often seen as application/zip).
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: i32,
    /// External plugins only. Command and arguments; relative paths start from the plugin folder.
    /// Placeholders: %i path, %u URI, %m MIME type, %s size hint.
    #[serde(default)]
    pub exec: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
    /// Turn off this plugin and any plugin with the same name found later (system, native).
    #[serde(default)]
    pub disabled: bool,
}

fn default_priority() -> i32 {
    50
}
fn default_timeout() -> u64 {
    5000
}

impl Manifest {
    /// Manifest for a native plugin.
    pub fn native(name: &str, mime: &[&str], extensions: &[&str], priority: i32) -> Self {
        Self {
            name: name.into(),
            mime: mime.iter().map(|s| s.to_string()).collect(),
            extensions: extensions.iter().map(|s| s.to_string()).collect(),
            priority,
            exec: Vec::new(),
            timeout_ms: default_timeout(),
            disabled: false,
        }
    }
}

/// A plugin compiled into sbircia.
pub trait NativePlugin {
    fn manifest(&self) -> Manifest;

    /// Build the view for `meta`. An error means "try the next plugin" (and is shown
    /// in the info card if nobody succeeds), exactly like a failing external plugin.
    /// Heavy work belongs in `gio::spawn_blocking`: this runs on the GTK thread.
    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>>;
}

fn natives() -> Vec<Box<dyn NativePlugin>> {
    vec![Box::new(video::VideoPlugin), Box::new(archive::ArchivePlugin)]
}

pub enum Backend {
    /// Folder of the plugin.
    External(PathBuf),
    Native(Box<dyn NativePlugin>),
}

pub struct Plugin {
    pub manifest: Manifest,
    pub backend: Backend,
}

#[derive(Default)]
pub struct Registry {
    plugins: Vec<Plugin>,
}

impl Registry {
    pub fn load() -> Self {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Ok(env) = std::env::var("SBIRCIA_PLUGIN_PATH") {
            dirs.extend(env.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        }
        dirs.push(glib::user_data_dir().join("sbircia/plugins"));
        dirs.extend(glib::system_data_dirs().into_iter().map(|d| d.join("sbircia/plugins")));

        let mut seen = HashSet::new();
        let mut plugins = Vec::new();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            entries.sort();
            for plugin_dir in entries {
                let manifest_path = plugin_dir.join("plugin.toml");
                if !manifest_path.is_file() {
                    continue;
                }
                match load_manifest(&manifest_path) {
                    Ok(m) if seen.insert(m.name.clone()) && !m.disabled => {
                        plugins.push(Plugin { manifest: m, backend: Backend::External(plugin_dir) })
                    }
                    Ok(_) => {} // disabled, or overridden by an earlier directory
                    Err(e) => eprintln!("sbircia: {}: {e:#}", manifest_path.display()),
                }
            }
        }
        for native in natives() {
            let manifest = native.manifest();
            if seen.insert(manifest.name.clone()) {
                plugins.push(Plugin { manifest, backend: Backend::Native(native) });
            }
        }
        // Stable sort: same priority keeps the search-path order.
        plugins.sort_by(|a, b| b.manifest.priority.cmp(&a.manifest.priority));
        Self { plugins }
    }

    pub fn plugins(&self) -> &[Plugin] {
        &self.plugins
    }

    /// Plugins that accept this file, highest priority first.
    pub fn matching<'a>(&'a self, meta: &'a FileMeta) -> impl Iterator<Item = &'a Plugin> + 'a {
        self.plugins.iter().filter(move |p| p.accepts(meta))
    }
}

fn load_manifest(path: &Path) -> anyhow::Result<Manifest> {
    let text = std::fs::read_to_string(path)?;
    let m: Manifest = toml::from_str(&text)?;
    if m.disabled {
        return Ok(m);
    }
    if m.exec.is_empty() {
        bail!("`exec` is empty");
    }
    if m.mime.is_empty() && m.extensions.is_empty() {
        bail!("set at least one of `mime` or `extensions`");
    }
    Ok(m)
}

impl Plugin {
    pub fn accepts(&self, meta: &FileMeta) -> bool {
        let ext_ok = self
            .manifest
            .extensions
            .iter()
            .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(&meta.extension));
        ext_ok || self.manifest.mime.iter().any(|pattern| mime_matches(pattern, meta))
    }

    /// "native" or the plugin folder.
    pub fn origin(&self) -> String {
        match &self.backend {
            Backend::External(dir) => dir.display().to_string(),
            Backend::Native(_) => "(native)".into(),
        }
    }

    pub async fn load(&self, meta: &FileMeta, host: &Host) -> anyhow::Result<Box<dyn View>> {
        match &self.backend {
            Backend::External(dir) => {
                let preview = external::run(&self.manifest, dir, meta).await?;
                Ok(crate::render::view_for_preview(preview, meta))
            }
            Backend::Native(native) => native.load(meta.clone(), host.clone()).await,
        }
    }
}

fn mime_matches(pattern: &str, meta: &FileMeta) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return meta.mime.split('/').next() == Some(prefix);
    }
    if pattern == meta.mime || pattern == meta.content_type {
        return true;
    }
    // Parent types: "text/plain" also matches "text/x-python".
    gio::content_type_from_mime_type(pattern)
        .map(|ct| gio::content_type_is_a(&meta.content_type, &ct))
        .unwrap_or(false)
}
