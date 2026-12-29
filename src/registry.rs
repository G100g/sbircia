//! Registry of previewers: plugins and scripts, chosen with the same rules.
//!
//! * **plugin** — Rust code compiled into sbircia (`crate::plugins`). It builds an interactive
//!   `View`: a video player, an archive browser.
//! * **script** — an external executable with a `script.toml` (`crate::scripts`). It runs,
//!   prints an image or some text, and exits. No compiling needed.
//!
//! For a file, previewers that accept it (MIME type or extension) are tried by priority,
//! highest first; the first that succeeds wins, a failure moves on to the next one.
//! A script with the same `name` as a plugin replaces it.
//!
//! `$XDG_CONFIG_HOME/sbircia/config.toml` can turn previewers off by name:
//!   disabled = ["video", "pdf"]

use crate::meta::FileMeta;
use crate::plugins::{self, Plugin};
use crate::scripts::{self, Script};
use crate::view::{Host, View};
use gtk::{gio, glib};
use serde::Deserialize;
use std::collections::HashSet;

/// What a previewer handles, and how much it wants it.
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
    /// Higher is tried first.
    #[serde(default = "default_priority")]
    pub priority: i32,
    /// Accept subtypes of the listed MIME types too (default). Off for previewers of a
    /// container format: ODT, DOCX, EPUB, JAR are subtypes of application/zip, but an
    /// archive browser is not a preview of a document.
    #[serde(default = "default_true")]
    pub subtypes: bool,
}

fn default_true() -> bool {
    true
}

fn default_priority() -> i32 {
    50
}

impl Manifest {
    pub fn new(name: &str, mime: &[&str], extensions: &[&str], priority: i32) -> Self {
        Self {
            name: name.into(),
            mime: mime.iter().map(|s| s.to_string()).collect(),
            extensions: extensions.iter().map(|s| s.to_string()).collect(),
            priority,
            subtypes: true,
        }
    }

    /// Only the listed MIME types, not their subtypes (see `subtypes`).
    pub fn exact_types(mut self) -> Self {
        self.subtypes = false;
        self
    }

    pub fn accepts(&self, meta: &FileMeta) -> bool {
        let ext_ok = self
            .extensions
            .iter()
            .any(|e| e.trim_start_matches('.').eq_ignore_ascii_case(&meta.extension));
        ext_ok || self.mime.iter().any(|pattern| mime_matches(pattern, meta, self.subtypes))
    }
}

pub enum Kind {
    Plugin(Box<dyn Plugin>),
    Script(Script),
}

pub struct Previewer {
    pub manifest: Manifest,
    pub kind: Kind,
}

impl Previewer {
    /// "plugin" or "script".
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            Kind::Plugin(_) => "plugin",
            Kind::Script(_) => "script",
        }
    }

    /// "(built in)" or the script folder.
    pub fn origin(&self) -> String {
        match &self.kind {
            Kind::Plugin(_) => "(built in)".into(),
            Kind::Script(s) => s.dir.display().to_string(),
        }
    }

    pub async fn load(&self, meta: &FileMeta, host: &Host) -> anyhow::Result<Box<dyn View>> {
        match &self.kind {
            Kind::Plugin(plugin) => plugin.load(meta.clone(), host.clone()).await,
            Kind::Script(script) => {
                let preview = script.run(meta).await?;
                Ok(crate::render::view_for_preview(preview, meta))
            }
        }
    }
}

#[derive(Default)]
pub struct Registry {
    previewers: Vec<Previewer>,
}

impl Registry {
    pub fn load() -> Self {
        let disabled = disabled_names();
        let mut seen: HashSet<String> = HashSet::new();
        let mut previewers = Vec::new();

        // Scripts first: a script can replace a plugin with the same name.
        for (manifest, script) in scripts::discover() {
            if seen.insert(manifest.name.clone()) {
                previewers.push(Previewer { manifest, kind: Kind::Script(script) });
            }
        }
        for plugin in plugins::all() {
            let manifest = plugin.manifest();
            if seen.insert(manifest.name.clone()) {
                previewers.push(Previewer { manifest, kind: Kind::Plugin(plugin) });
            }
        }
        previewers.retain(|p| !disabled.contains(&p.manifest.name));
        // Stable sort: same priority keeps the order above.
        previewers.sort_by(|a, b| b.manifest.priority.cmp(&a.manifest.priority));
        Self { previewers }
    }

    pub fn previewers(&self) -> &[Previewer] {
        &self.previewers
    }

    /// Previewers that accept this file, highest priority first.
    pub fn matching<'a>(&'a self, meta: &'a FileMeta) -> impl Iterator<Item = &'a Previewer> + 'a {
        self.previewers.iter().filter(move |p| p.manifest.accepts(meta))
    }
}

#[derive(Deserialize, Default)]
struct Config {
    #[serde(default)]
    disabled: Vec<String>,
}

fn disabled_names() -> HashSet<String> {
    let path = glib::user_config_dir().join("sbircia/config.toml");
    let Ok(text) = std::fs::read_to_string(&path) else { return HashSet::new() };
    match toml::from_str::<Config>(&text) {
        Ok(c) => c.disabled.into_iter().collect(),
        Err(e) => {
            eprintln!("sbircia: {}: {e}", path.display());
            HashSet::new()
        }
    }
}

fn mime_matches(pattern: &str, meta: &FileMeta, subtypes: bool) -> bool {
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return meta.mime.split('/').next() == Some(prefix);
    }
    if pattern == meta.mime || pattern == meta.content_type {
        return true;
    }
    if !subtypes {
        return false;
    }
    // Parent types: "text/plain" also matches "text/x-python".
    gio::content_type_from_mime_type(pattern)
        .map(|ct| gio::content_type_is_a(&meta.content_type, &ct))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(content_type: &str, extension: &str) -> FileMeta {
        FileMeta {
            path: "/x".into(),
            uri: "file:///x".into(),
            name: "x".into(),
            content_type: content_type.into(),
            mime: content_type.into(),
            size: 0,
            extension: extension.into(),
            mtime: 0,
        }
    }

    #[test]
    fn subtypes_can_be_excluded() {
        let odt = meta("application/vnd.oasis.opendocument.text", "odt");
        let zip = meta("application/zip", "zip");
        let loose = Manifest::new("a", &["application/zip"], &[], 50);
        let exact = Manifest::new("a", &["application/zip"], &[], 50).exact_types();
        // Parent types come from the system's shared-mime-info database; minimal build
        // containers (Fedora's, Copr's) may not have it complete.
        if !gio::content_type_is_a("application/vnd.oasis.opendocument.text", "application/zip") {
            eprintln!("skipped: this system's MIME database does not make ODT a subtype of zip");
            return;
        }
        assert!(loose.accepts(&odt), "ODT is a subtype of zip in shared-mime-info");
        assert!(!exact.accepts(&odt));
        assert!(exact.accepts(&zip));
        // Wildcards and extensions are not affected.
        assert!(Manifest::new("i", &["image/*"], &[], 50).exact_types().accepts(&meta("image/png", "png")));
        assert!(Manifest::new("e", &[], &["odt"], 50).exact_types().accepts(&odt));
    }
}
