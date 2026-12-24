//! Plugin registry and runner.
//!
//! A plugin is a folder with a `plugin.toml` and any executable (shell, Python, Rust, ...).
//! Search path (first match of a plugin name wins, so the user can override system plugins):
//!   $SBIRCIA_PLUGIN_PATH (dirs separated by ':')
//!   $XDG_DATA_HOME/sbircia/plugins        (~/.local/share/sbircia/plugins)
//!   $XDG_DATA_DIRS/sbircia/plugins        (/usr/share/sbircia/plugins, ...)
//!
//! Protocol: the plugin writes ONE line of JSON on stdout (the header), then the payload.
//!   {"kind":"image"}                    payload = PNG/JPEG/TIFF bytes
//!   {"kind":"text","lang":"json"}       payload = UTF-8 text (lang = GtkSourceView id, optional)
//!   {"kind":"markdown"}                 payload = Markdown text
//!   {"kind":"error","message":"..."}    no payload; sbircia tries the next plugin
//! A non-zero exit code also means "try the next plugin".

use crate::meta::FileMeta;
use crate::render::Preview;
use anyhow::{bail, Context};
use gtk::{gdk, gio, glib};
use serde::Deserialize;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Size hint passed to plugins as %s (pixels). Larger than the window so zooming stays sharp.
const SIZE_HINT: u32 = 2048;

#[derive(Debug, Deserialize)]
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
    /// Command and arguments. Relative paths start from the plugin folder.
    /// Placeholders: %i path, %u URI, %m MIME type, %s size hint.
    pub exec: Vec<String>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_priority() -> i32 {
    50
}
fn default_timeout() -> u64 {
    5000
}

#[derive(Debug)]
pub struct Plugin {
    pub manifest: Manifest,
    pub dir: PathBuf,
}

#[derive(Debug, Default)]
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
                    Ok(m) if seen.insert(m.name.clone()) => plugins.push(Plugin { manifest: m, dir: plugin_dir }),
                    Ok(_) => {} // overridden by an earlier directory
                    Err(e) => eprintln!("sbircia: {}: {e:#}", manifest_path.display()),
                }
            }
        }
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

    pub async fn run(&self, meta: &FileMeta) -> anyhow::Result<Preview> {
        let argv: Vec<OsString> = self
            .manifest
            .exec
            .iter()
            .enumerate()
            .map(|(i, arg)| self.expand(i, arg, meta))
            .collect();
        let argv_ref: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();

        let launcher = gio::SubprocessLauncher::new(
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
        );
        launcher.set_cwd(&self.dir);
        let proc = launcher
            .spawn(&argv_ref)
            .with_context(|| format!("cannot start {:?}", self.manifest.exec[0]))?;
        // If this future is dropped (user moved to another file) or times out, kill the process.
        let guard = KillOnDrop(proc.clone());

        let timeout = Duration::from_millis(self.manifest.timeout_ms);
        let (stdout, stderr) = glib::future_with_timeout(timeout, proc.communicate_future(None))
            .await
            .map_err(|_| anyhow::anyhow!("timeout after {} ms", self.manifest.timeout_ms))??;
        drop(guard);

        let stdout = stdout.map(|b| b.to_vec()).unwrap_or_default();
        let stderr = stderr.map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default();

        let parsed = parse_output(&stdout);
        if !proc.is_successful() {
            let mut msg = match parsed {
                Err(e) => format!("{e:#}"),
                Ok(_) => format!("exit status {}", proc.exit_status()),
            };
            if !stderr.is_empty() {
                msg = format!("{msg} — {stderr}");
            }
            bail!(msg);
        }
        parsed
    }

    fn expand(&self, index: usize, arg: &str, meta: &FileMeta) -> OsString {
        if arg == "%i" {
            return meta.path.clone().into_os_string();
        }
        let mut s = arg
            .replace("%u", &meta.uri)
            .replace("%m", &meta.mime)
            .replace("%s", &SIZE_HINT.to_string());
        // Program path relative to the plugin folder: "./script.sh" or "script.sh" if it exists there.
        if index == 0 && (s.starts_with("./") || self.dir.join(&s).is_file()) {
            s = self.dir.join(s.trim_start_matches("./")).to_string_lossy().into_owned();
        }
        s.into()
    }
}

struct KillOnDrop(gio::Subprocess);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // Does nothing if the process already exited.
        self.0.force_exit();
    }
}

#[derive(Debug, Deserialize)]
struct Header {
    kind: String,
    lang: Option<String>,
    message: Option<String>,
}

pub fn parse_output(out: &[u8]) -> anyhow::Result<Preview> {
    let nl = out
        .iter()
        .position(|&b| b == b'\n')
        .context("no header line on stdout")?;
    let header: Header = serde_json::from_slice(&out[..nl]).context("invalid JSON header")?;
    let payload = &out[nl + 1..];

    match header.kind.as_str() {
        "image" => {
            let bytes = glib::Bytes::from(payload);
            let texture = gdk::Texture::from_bytes(&bytes).context("cannot decode image")?;
            Ok(Preview::Image(texture))
        }
        "text" => Ok(Preview::Text {
            content: String::from_utf8_lossy(payload).into_owned(),
            lang: header.lang,
        }),
        "markdown" => Ok(Preview::Text {
            content: String::from_utf8_lossy(payload).into_owned(),
            lang: Some("markdown".into()),
        }),
        "error" => bail!(header.message.unwrap_or_else(|| "plugin reported an error".into())),
        other => bail!("unknown kind {other:?}"),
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
