//! Scripts: external executables that turn a file into an image or some text.
//!
//! A script is a folder with a `script.toml` and any executable (shell, Python, …).
//! sbircia runs it, reads its stdout and shows the result; the script cannot interact with
//! the window. For anything interactive, write a plugin (`crate::plugins`).
//!
//! Search path (first match of a name wins, so the user can override system scripts):
//!   $SBIRCIA_SCRIPT_PATH (dirs separated by ':')
//!   $XDG_DATA_HOME/sbircia/scripts        (~/.local/share/sbircia/scripts)
//!   $XDG_DATA_DIRS/sbircia/scripts        (/usr/share/sbircia/scripts, ...)
//!
//! Protocol: the script writes ONE line of JSON on stdout (the header), then the payload.
//!   {"kind":"image"}                    payload = PNG/JPEG/TIFF bytes
//!   {"kind":"text","lang":"json"}       payload = UTF-8 text (lang = GtkSourceView id, optional)
//!   {"kind":"markdown"}                 payload = Markdown text
//!   {"kind":"error","message":"..."}    no payload; sbircia tries the next previewer
//! A non-zero exit code, a timeout or invalid output also mean "try the next previewer".

use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::render::Preview;
use anyhow::{bail, Context};
use gtk::{gdk, gio, glib};
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Size hint passed to scripts as %s (pixels). Larger than the window so zooming stays sharp.
const SIZE_HINT: u32 = 2048;

/// Content of `script.toml`.
#[derive(Debug, Deserialize)]
struct ScriptToml {
    #[serde(flatten)]
    manifest: Manifest,
    /// Command and arguments. Relative paths start from the script folder.
    /// Placeholders: %i path, %u URI, %m MIME type, %s size hint.
    exec: Vec<String>,
    #[serde(default = "default_timeout")]
    timeout_ms: u64,
}

fn default_timeout() -> u64 {
    5000
}

#[derive(Debug)]
pub struct Script {
    pub dir: PathBuf,
    exec: Vec<String>,
    timeout_ms: u64,
}

/// Every script found on the search path, first occurrence of a name first.
pub fn discover() -> Vec<(Manifest, Script)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(env) = std::env::var("SBIRCIA_SCRIPT_PATH") {
        dirs.extend(env.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    }
    dirs.push(glib::user_data_dir().join("sbircia/scripts"));
    dirs.extend(glib::system_data_dirs().into_iter().map(|d| d.join("sbircia/scripts")));

    let old = glib::user_data_dir().join("sbircia/plugins");
    if old.is_dir() {
        eprintln!(
            "sbircia: {} is no longer read: move your scripts to {} and rename plugin.toml to script.toml",
            old.display(),
            glib::user_data_dir().join("sbircia/scripts").display()
        );
    }

    let mut found = Vec::new();
    for dir in dirs {
        // Absolute: the script runs with its own folder as working directory.
        let Ok(dir) = std::fs::canonicalize(&dir) else { continue };
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for script_dir in entries {
            let toml_path = script_dir.join("script.toml");
            if !toml_path.is_file() {
                continue;
            }
            match load_toml(&toml_path) {
                Ok(t) => found.push((
                    t.manifest,
                    Script { dir: script_dir, exec: t.exec, timeout_ms: t.timeout_ms },
                )),
                Err(e) => eprintln!("sbircia: {}: {e:#}", toml_path.display()),
            }
        }
    }
    found
}

fn load_toml(path: &Path) -> anyhow::Result<ScriptToml> {
    let text = std::fs::read_to_string(path)?;
    let t: ScriptToml = toml::from_str(&text)?;
    if t.exec.is_empty() {
        bail!("`exec` is empty");
    }
    if t.manifest.mime.is_empty() && t.manifest.extensions.is_empty() {
        bail!("set at least one of `mime` or `extensions`");
    }
    Ok(t)
}

impl Script {
    /// Run the script on `meta` and parse what it printed.
    pub async fn run(&self, meta: &FileMeta) -> anyhow::Result<Preview> {
        let (exec, dir, timeout_ms) = (&self.exec, &self.dir, self.timeout_ms);
        let argv: Vec<OsString> = exec
            .iter()
            .enumerate()
            .map(|(i, arg)| expand(dir, i, arg, meta))
            .collect();
        let argv_ref: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();

        let launcher =
            gio::SubprocessLauncher::new(gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE);
        launcher.set_cwd(dir);
        let proc = launcher
            .spawn(&argv_ref)
            .with_context(|| format!("cannot start {:?}", exec[0]))?;
        // If this future is dropped (user moved to another file) or times out, kill the process.
        let guard = KillOnDrop(proc.clone());

        let timeout = Duration::from_millis(timeout_ms);
        let (stdout, stderr) = glib::future_with_timeout(timeout, proc.communicate_future(None))
            .await
            .map_err(|_| anyhow::anyhow!("timeout after {} ms", timeout_ms))??;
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
}

fn expand(dir: &Path, index: usize, arg: &str, meta: &FileMeta) -> OsString {
    if arg == "%i" {
        return meta.path.clone().into_os_string();
    }
    let mut s = arg
        .replace("%u", &meta.uri)
        .replace("%m", &meta.mime)
        .replace("%s", &SIZE_HINT.to_string());
    // Program path relative to the script folder: "./script.sh" or "script.sh" if it exists there.
    if index == 0 && (s.starts_with("./") || dir.join(&s).is_file()) {
        s = dir.join(s.trim_start_matches("./")).to_string_lossy().into_owned();
    }
    s.into()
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
    let nl = out.iter().position(|&b| b == b'\n').context("no header line on stdout")?;
    let header: Header = serde_json::from_slice(&out[..nl]).context("invalid JSON header")?;
    let payload = &out[nl + 1..];

    match header.kind.as_str() {
        "image" => {
            let bytes = glib::Bytes::from(payload);
            let texture = gdk::Texture::from_bytes(&bytes).context("cannot decode image")?;
            Ok(Preview::Image(texture))
        }
        "text" => Ok(Preview::Text { content: String::from_utf8_lossy(payload).into_owned(), lang: header.lang }),
        "markdown" => Ok(Preview::Text {
            content: String::from_utf8_lossy(payload).into_owned(),
            lang: Some("markdown".into()),
        }),
        "error" => bail!(header.message.unwrap_or_else(|| "script reported an error".into())),
        other => bail!("unknown kind {other:?}"),
    }
}
