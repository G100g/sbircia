//! External plugins: a program that converts the file into something the core can show.
//!
//! Protocol: the plugin writes ONE line of JSON on stdout (the header), then the payload.
//!   {"kind":"image"}                    payload = PNG/JPEG/TIFF bytes
//!   {"kind":"text","lang":"json"}       payload = UTF-8 text (lang = GtkSourceView id, optional)
//!   {"kind":"markdown"}                 payload = Markdown text
//!   {"kind":"error","message":"..."}    no payload; sbircia tries the next plugin
//! A non-zero exit code also means "try the next plugin".

use super::Manifest;
use crate::meta::FileMeta;
use crate::render::Preview;
use anyhow::{bail, Context};
use gtk::{gdk, gio, glib};
use serde::Deserialize;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

/// Size hint passed to plugins as %s (pixels). Larger than the window so zooming stays sharp.
const SIZE_HINT: u32 = 2048;

pub async fn run(manifest: &Manifest, dir: &Path, meta: &FileMeta) -> anyhow::Result<Preview> {
    let argv: Vec<OsString> = manifest
        .exec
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
        .with_context(|| format!("cannot start {:?}", manifest.exec[0]))?;
    // If this future is dropped (user moved to another file) or times out, kill the process.
    let guard = KillOnDrop(proc.clone());

    let timeout = Duration::from_millis(manifest.timeout_ms);
    let (stdout, stderr) = glib::future_with_timeout(timeout, proc.communicate_future(None))
        .await
        .map_err(|_| anyhow::anyhow!("timeout after {} ms", manifest.timeout_ms))??;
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

fn expand(dir: &Path, index: usize, arg: &str, meta: &FileMeta) -> OsString {
    if arg == "%i" {
        return meta.path.clone().into_os_string();
    }
    let mut s = arg
        .replace("%u", &meta.uri)
        .replace("%m", &meta.mime)
        .replace("%s", &SIZE_HINT.to_string());
    // Program path relative to the plugin folder: "./script.sh" or "script.sh" if it exists there.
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
        "error" => bail!(header.message.unwrap_or_else(|| "plugin reported an error".into())),
        other => bail!("unknown kind {other:?}"),
    }
}
