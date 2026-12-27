//! Plugin: video player.
//!
//! `gtk::MediaFile` is GTK's media backend (GStreamer through GstPlay, built into GTK on
//! Arch): hardware decoding where GStreamer has it (VA-API), every codec of the installed
//! gst-plugins-* / gst-libav. `gtk::Video` adds the overlay controls (play, seek bar, volume)
//! and, with graphics offload, hands the frames to the compositor without copies.
//!
//! Keys (the arrows stay for Nautilus navigation):
//!   k / p          play / pause
//!   j / l          −10 s / +10 s       Shift+← / Shift+→   −5 s / +5 s
//!   Home           back to the start
//!   m              mute

use crate::i18n::gettext;
use super::{LocalBoxFuture, Plugin};
use crate::registry::Manifest;
use crate::meta::FileMeta;
use crate::view::{Host, KeyResult, View};
use anyhow::bail;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::time::Duration;

/// How long the stream may take to open before we give up and try the next plugin.
const PREPARE_TIMEOUT: Duration = Duration::from_secs(10);
const SEC: i64 = 1_000_000; // GtkMediaStream timestamps are in µs

pub struct VideoPlugin;

impl Plugin for VideoPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "video",
            &["video/*"],
            // When the system does not know the type. Not "ts": it is also TypeScript.
            &["mkv", "webm", "mp4", "m4v", "mov", "avi", "ogv", "wmv", "flv", "3gp", "mts", "m2ts"],
            50,
        )
    }

    fn load(&self, meta: FileMeta, _host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let stream = gtk::MediaFile::for_filename(&meta.path);
            stream.set_loop(false);
            wait_prepared(&stream).await?;
            if !stream.has_video() {
                bail!("no video track");
            }

            let video = gtk::Video::builder()
                .media_stream(&stream)
                .hexpand(true)
                .vexpand(true)
                .graphics_offload(gtk::GraphicsOffloadEnabled::Enabled)
                .build();
            // Black around the picture, like every player (and offload works best on black).
            video.add_css_class("sbircia-video");
            install_css();
            stream.play();
            Ok(Box::new(VideoView { video, stream }) as Box<dyn View>)
        })
    }
}

/// Resolve when the stream is ready to play, fail on error or timeout.
pub(super) async fn wait_prepared(stream: &gtk::MediaFile) -> anyhow::Result<()> {
    let (tx, rx) = async_channel::bounded::<()>(1);
    let tx2 = tx.clone();
    let h1 = stream.connect_prepared_notify(move |_| {
        let _ = tx.try_send(());
    });
    let h2 = stream.connect_error_notify(move |_| {
        let _ = tx2.try_send(());
    });
    if !stream.is_prepared() && stream.error().is_none() {
        let _ = glib::future_with_timeout(PREPARE_TIMEOUT, rx.recv()).await;
    }
    stream.disconnect(h1);
    stream.disconnect(h2);

    if let Some(err) = stream.error() {
        bail!("{err} (missing codec? install gst-libav and gst-plugins-ugly)");
    }
    if !stream.is_prepared() {
        stream.clear();
        bail!("the video did not open within {} s", PREPARE_TIMEOUT.as_secs());
    }
    Ok(())
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(".sbircia-video { background: black; }");
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

struct VideoView {
    video: gtk::Video,
    stream: gtk::MediaFile,
}

impl VideoView {
    fn seek_by(&self, delta: i64) {
        if !self.stream.is_seekable() {
            return;
        }
        let mut target = (self.stream.timestamp() + delta).max(0);
        let duration = self.stream.duration();
        if duration > 0 {
            target = target.min(duration);
        }
        self.stream.seek(target);
    }
}

impl View for VideoView {
    fn widget(&self) -> gtk::Widget {
        self.video.clone().upcast()
    }

    fn description(&self) -> Option<String> {
        let mut parts = Vec::new();
        let duration = self.stream.duration();
        if duration > 0 {
            parts.push(format_time(duration));
        }
        let (w, h) = (self.stream.intrinsic_width(), self.stream.intrinsic_height());
        if w > 0 && h > 0 {
            parts.push(format!("{w}×{h}"));
        }
        if !self.stream.has_audio() {
            parts.push(gettext("no sound"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        match key {
            gdk::Key::k | gdk::Key::p => self.stream.set_playing(!self.stream.is_playing()),
            gdk::Key::m => self.stream.set_muted(!self.stream.is_muted()),
            gdk::Key::j => self.seek_by(-10 * SEC),
            gdk::Key::l => self.seek_by(10 * SEC),
            gdk::Key::Left if shift => self.seek_by(-5 * SEC),
            gdk::Key::Right if shift => self.seek_by(5 * SEC),
            gdk::Key::Home => self.stream.seek(0),
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }

    fn unload(&self) {
        self.stream.pause();
        // Close the file and the GStreamer pipeline now, not when GTK drops the widget.
        self.stream.clear();
    }
}

fn format_time(us: i64) -> String {
    let s = us / SEC;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}
