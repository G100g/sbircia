//! Plugin: audio files.
//!
//! Cover art and tags (`lofty`), playback (`gtk::MediaFile`, like the video plugin), and a
//! waveform computed by decoding the file once (`analysis.rs`). The same pass measures the
//! loudness (EBU R128), shown only in the info popover.
//!
//! Keys (the arrows stay for Nautilus navigation), the same as the video plugin:
//!   k / p          play / pause            m    mute
//!   j / l          −10 s / +10 s           Shift+← / Shift+→   −5 s / +5 s
//!   Home           back to the start

mod analysis;
mod waveform;

use crate::i18n::{decimal, gettext, gettext_f, ngettext_f};
use super::{LocalBoxFuture, Plugin};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use analysis::{Loudness, Message, BUCKETS_PER_SECOND};
use gtk::{gdk, gio, glib};
use lofty::prelude::*;
use std::cell::RefCell;
use std::time::Duration;
use waveform::Waveform;

const SEC: i64 = 1_000_000; // GtkMediaStream timestamps are in µs
const COVER_SIZE: i32 = 200;
/// Above this true peak, lossy encoding or a DAC will likely clip.
const PEAK_WARNING_DBTP: f64 = -1.0;

pub struct AudioPlugin;

impl Plugin for AudioPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "audio",
            &["audio/*"],
            &["mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "aif", "aiff", "ape", "wv", "mka", "wma", "mpc", "dsf", "dff"],
            50,
        )
    }

    fn load(&self, meta: FileMeta, _host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let path = meta.path.clone();
            // Tags in a worker (big covers, slow disks); a file lofty does not know still plays.
            let info = gio::spawn_blocking(move || read_tags(&path)).await.unwrap_or_default();
            let stream = gtk::MediaFile::for_filename(&meta.path);
            stream.set_loop(false);
            super::video::wait_prepared(&stream).await?;
            if !stream.has_audio() {
                anyhow::bail!("no audio track");
            }
            let view = AudioView::new(meta, info, stream);
            Ok(Box::new(view) as Box<dyn View>)
        })
    }
}

// ---------------------------------------------------------------------------------------
// Tags

#[derive(Default)]
struct TagInfo {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    year: Option<String>,
    cover: Option<Vec<u8>>,
    /// "FLAC", "MP3"…
    format: Option<String>,
    /// "44,1 kHz · 24 bit · stereo · 1.015 kbps"
    technical: Option<String>,
    duration: Option<Duration>,
    /// Everything else, for the properties popover.
    rows: Vec<(String, String)>,
}

fn read_tags(path: &std::path::Path) -> TagInfo {
    let mut info = TagInfo::default();
    let file = match lofty::read_from_path(path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("sbircia: audio: tags: {e}");
            return info;
        }
    };
    let props = file.properties();
    info.format = Some(format_name(file.file_type()));
    let duration = props.duration();
    if !duration.is_zero() {
        info.duration = Some(duration);
    }
    let mut tech = Vec::new();
    if let Some(rate) = props.sample_rate() {
        tech.push(format_rate(rate));
    }
    if let Some(bits) = props.bit_depth() {
        tech.push(format!("{bits} bit"));
    }
    if let Some(ch) = props.channels() {
        tech.push(match ch {
            1 => gettext("mono"),
            2 => gettext("stereo"),
            n => ngettext_f("{n} channel", "{n} channels", n.into(), &[("n", &n.to_string())]),
        });
    }
    if let Some(kbps) = props.audio_bitrate().filter(|&b| b > 0) {
        tech.push(format!("{kbps} kbps"));
    }
    if !tech.is_empty() {
        info.technical = Some(tech.join(" · "));
    }

    let tag = file.primary_tag().or_else(|| file.first_tag());
    if let Some(tag) = tag {
        let clean = |s: Option<std::borrow::Cow<'_, str>>| s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        info.title = clean(tag.title());
        info.artist = clean(tag.artist());
        info.album = clean(tag.album());
        info.year = tag.date().map(|d| d.year.to_string());
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut add = |label: String, value: Option<String>| {
            if let Some(v) = value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                rows.push((label, v));
            }
        };
        add(gettext("Title"), info.title.clone());
        add(gettext("Artist"), info.artist.clone());
        add(gettext("Album artist"), tag.get_string(ItemKey::AlbumArtist).map(Into::into));
        add(gettext("Album"), info.album.clone());
        add(gettext("Date"), tag.date().map(|d| d.to_string()));
        let track = match (tag.track(), tag.track_total()) {
            // Translators: track number, as in "3 of 12".
            (Some(t), Some(n)) => Some(gettext_f("{n} of {total}", &[("n", &t.to_string()), ("total", &n.to_string())])),
            (Some(t), None) => Some(t.to_string()),
            _ => None,
        };
        add(gettext("Track"), track);
        let disc = match (tag.disk(), tag.disk_total()) {
            (Some(d), Some(n)) if n > 1 => Some(gettext_f("{n} of {total}", &[("n", &d.to_string()), ("total", &n.to_string())])),
            _ => None,
        };
        add(gettext("Disc"), disc);
        add(gettext("Genre"), clean(tag.genre()));
        add(gettext("Composer"), tag.get_string(ItemKey::Composer).map(Into::into));
        add(gettext("BPM"), tag.get_string(ItemKey::Bpm).or_else(|| tag.get_string(ItemKey::IntegerBpm)).map(Into::into));
        // Translators: the musical key of a song.
        add(gettext("Key"), tag.get_string(ItemKey::InitialKey).map(Into::into));
        // Translators: the record label.
        add(gettext("Label"), tag.get_string(ItemKey::Label).map(Into::into));
        add(gettext("ISRC"), tag.get_string(ItemKey::Isrc).map(Into::into));
        add(gettext("ReplayGain track"), tag.get_string(ItemKey::ReplayGainTrackGain).map(Into::into));
        add(gettext("ReplayGain album"), tag.get_string(ItemKey::ReplayGainAlbumGain).map(Into::into));
        add(gettext("Encoded with"), tag.get_string(ItemKey::EncoderSoftware).map(Into::into));
        add(gettext("Comment"), clean(tag.comment()));
        info.rows = rows;

        // Front cover first, any picture otherwise.
        let pictures = tag.pictures();
        let cover = pictures
            .iter()
            .find(|p| p.pic_type() == lofty::picture::PictureType::CoverFront)
            .or_else(|| pictures.first());
        info.cover = cover.map(|p| p.data().to_vec());
    }
    let tag_types: Vec<String> = file.tags().iter().map(|t| format!("{:?}", t.tag_type())).collect();
    if !tag_types.is_empty() {
        // Translators: the kinds of metadata in the file (ID3v2, Vorbis comments…).
        info.rows.push((gettext("Tags"), tag_types.join(", ")));
    }
    info
}

fn format_name(t: lofty::file::FileType) -> String {
    use lofty::file::FileType::*;
    match t {
        Aac => "AAC".into(),
        Aiff => "AIFF".into(),
        Ape => "Monkey's Audio".into(),
        Dff | Dsf => "DSD".into(),
        Flac => "FLAC".into(),
        Mpeg => "MP3".into(),
        Mp4 => "MP4 (AAC / ALAC)".into(),
        Mpc => "Musepack".into(),
        Opus => "Opus".into(),
        Vorbis => "Ogg Vorbis".into(),
        Speex => "Speex".into(),
        Wav => "WAV".into(),
        WavPack => "WavPack".into(),
        other => format!("{other:?}"),
    }
}

/// 44100 → "44.1 kHz" ("44,1 kHz" in Italian), 48000 → "48 kHz".
fn format_rate(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{} kHz", decimal(hz as f64 / 1000.0, 1))
    }
}

fn format_time(us: i64) -> String {
    let s = us.max(0) / SEC;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Popover rows for the loudness: label, value, warning flag.
fn loudness_rows(l: &Loudness) -> [(String, String, bool); 3] {
    let n = |v: f64| decimal(v, 1);
    let peak = if l.true_peak.is_finite() { format!("{} dBTP", n(l.true_peak)) } else { gettext("silence") };
    [
        (gettext("Loudness"), gettext_f("{value} LUFS integrated", &[("value", &n(l.integrated))]), false),
        // Translators: loudness range, in LU.
        (gettext("Range"), format!("{} LU", n(l.range)), false),
        (gettext("True peak"), peak, l.true_peak > PEAK_WARNING_DBTP),
    ]
}

// ---------------------------------------------------------------------------------------
// View

struct AudioView {
    root: gtk::Widget,
    stream: gtk::MediaFile,
    info_button: gtk::MenuButton,
    description: String,
    /// Keeps the analysis thread running; dropping it stops the thread.
    analysis: RefCell<Option<analysis::Analysis>>,
}

impl AudioView {
    fn new(meta: FileMeta, info: TagInfo, stream: gtk::MediaFile) -> Self {
        install_css();

        // Cover, or a placeholder tile.
        let cover_box = gtk::Box::builder().width_request(COVER_SIZE).height_request(COVER_SIZE).valign(gtk::Align::Center).build();
        cover_box.add_css_class("sbircia-cover");
        cover_box.set_overflow(gtk::Overflow::Hidden);
        let texture = info.cover.as_ref().and_then(|data| gdk::Texture::from_bytes(&glib::Bytes::from(data)).ok());
        match &texture {
            Some(t) => {
                let picture = gtk::Picture::builder()
                    .paintable(t)
                    .content_fit(gtk::ContentFit::Cover)
                    .width_request(COVER_SIZE)
                    .height_request(COVER_SIZE)
                    .build();
                cover_box.append(&picture);
            }
            None => {
                let icon = gtk::Image::builder().icon_name("audio-x-generic-symbolic").pixel_size(96).hexpand(true).build();
                icon.add_css_class("dim-label");
                cover_box.add_css_class("sbircia-cover-empty");
                cover_box.append(&icon);
            }
        }

        // Title, artist, album, technical line.
        let title = gtk::Label::builder()
            .label(info.title.clone().unwrap_or_else(|| meta.name.clone()))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.add_css_class("title-1");
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).valign(gtk::Align::Center).hexpand(true).build();
        text.append(&title);
        if let Some(artist) = &info.artist {
            let l = gtk::Label::builder().label(artist).xalign(0.0).wrap(true).build();
            l.add_css_class("title-3");
            text.append(&l);
        }
        let album_line = match (&info.album, &info.year) {
            (Some(a), Some(y)) => Some(format!("{a} · {y}")),
            (Some(a), None) => Some(a.clone()),
            (None, Some(y)) => Some(y.clone()),
            _ => None,
        };
        if let Some(album) = album_line {
            let l = gtk::Label::builder().label(&album).xalign(0.0).wrap(true).build();
            l.add_css_class("dim-label");
            text.append(&l);
        }
        let tech_line = [info.format.clone(), info.technical.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        if !tech_line.is_empty() {
            let l = gtk::Label::builder().label(&tech_line).xalign(0.0).wrap(true).margin_top(6).build();
            l.add_css_class("caption");
            l.add_css_class("dim-label");
            l.add_css_class("numeric");
            text.append(&l);
        }
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        top.append(&cover_box);
        top.append(&text);

        // Waveform and transport.
        let wave = Waveform::default();
        let duration_us = info.duration.map(|d| d.as_micros() as i64).filter(|&d| d > 0).unwrap_or_else(|| stream.duration());
        if duration_us > 0 {
            wave.set_expected((duration_us as f64 / SEC as f64 * BUCKETS_PER_SECOND).ceil() as usize);
        }
        let play = gtk::Button::builder().icon_name("media-playback-pause-symbolic").tooltip_text(gettext("Play / pause (k)")).valign(gtk::Align::Center).build();
        play.add_css_class("circular");
        play.add_css_class("suggested-action");
        let time = gtk::Label::new(Some(&format!("0:00 / {}", format_time(duration_us))));
        time.add_css_class("numeric");
        time.add_css_class("dim-label");
        let transport = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        transport.append(&play);
        transport.append(&time);

        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(24).valign(gtk::Align::Center).build();
        column.append(&top);
        column.append(&wave);
        column.append(&transport);
        let clamp = adw::Clamp::builder()
            .maximum_size(900)
            .child(&column)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .vexpand(true)
            .build();

        // Properties popover.
        let mut rows: Vec<(String, String, bool)> = Vec::new();
        if let Some(f) = &info.format {
            rows.push((gettext("Format"), f.clone(), false));
        }
        if let Some(t) = &info.technical {
            rows.push((gettext("Audio"), t.clone(), false));
        }
        if duration_us > 0 {
            rows.push((gettext("Duration"), format_time(duration_us), false));
        }
        for (label, value) in &info.rows {
            rows.push((label.clone(), value.clone(), false));
        }
        let (info_button, props_grid) = properties_button(&rows);

        // Wiring: position, play button, seeking.
        let weak_wave = wave.downgrade();
        let weak_time = time.downgrade();
        stream.connect_timestamp_notify(move |s| {
            let d = s.duration();
            if let (Some(wave), Some(time)) = (weak_wave.upgrade(), weak_time.upgrade()) {
                if d > 0 {
                    wave.set_position(s.timestamp() as f64 / d as f64);
                }
                time.set_label(&format!("{} / {}", format_time(s.timestamp()), format_time(d)));
            }
        });
        let weak_play = play.downgrade();
        stream.connect_playing_notify(move |s| {
            if let Some(play) = weak_play.upgrade() {
                play.set_icon_name(if s.is_playing() { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
            }
        });
        let s = stream.clone();
        play.connect_clicked(move |_| {
            // At the end: start again.
            if s.is_ended() {
                s.seek(0);
            }
            s.set_playing(!s.is_playing());
        });
        let s = stream.downgrade();
        wave.connect_seek(move |fraction| {
            if let Some(s) = s.upgrade() {
                if s.is_seekable() && s.duration() > 0 {
                    s.seek((fraction * s.duration() as f64) as i64);
                }
            }
        });

        // Analysis: waveform as it arrives, loudness rows in the popover at the end.
        let analysis = analysis::start(meta.path.clone());
        let messages = analysis.messages.clone();
        let weak_wave = wave.downgrade();
        let weak_grid = props_grid.downgrade();
        glib::spawn_future_local(async move {
            while let Ok(msg) = messages.recv().await {
                let Some(wave) = weak_wave.upgrade() else { break };
                match msg {
                    Message::Peaks(p) => wave.append(&p),
                    Message::Done(Some(l)) => {
                        if let Some(grid) = weak_grid.upgrade() {
                            for (label, value, warn) in loudness_rows(&l) {
                                add_row(&grid, &label, &value, warn);
                            }
                        }
                    }
                    Message::Done(None) => {}
                    Message::Failed(e) => eprintln!("sbircia: audio: analysis: {e}"),
                }
            }
        });

        let description = [(duration_us > 0).then(|| format_time(duration_us)), info.format.clone(), info.technical.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");

        stream.play();
        Self { root: clamp.upcast(), stream, info_button, description, analysis: RefCell::new(Some(analysis)) }
    }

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

impl View for AudioView {
    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.info_button.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        (!self.description.is_empty()).then(|| self.description.clone())
    }

    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult {
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        match key {
            gdk::Key::k | gdk::Key::p => {
                if self.stream.is_ended() {
                    self.stream.seek(0);
                }
                self.stream.set_playing(!self.stream.is_playing());
            }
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
        self.stream.clear();
        self.analysis.take(); // stops the decoding thread
    }
}

fn add_row(grid: &gtk::Grid, label: &str, value: &str, warn: bool) {
    let mut row = 0;
    while grid.child_at(0, row).is_some() {
        row += 1;
    }
    let key = gtk::Label::builder().label(label).xalign(1.0).yalign(0.0).build();
    key.add_css_class("dim-label");
    let val = gtk::Label::builder()
        .label(value)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .max_width_chars(44)
        .build();
    if warn {
        val.add_css_class("warning");
    }
    grid.attach(&key, 0, row, 1, 1);
    grid.attach(&val, 1, row, 1, 1);
}

fn properties_button(rows: &[(String, String, bool)]) -> (gtk::MenuButton, gtk::Grid) {
    let grid = gtk::Grid::builder().row_spacing(4).column_spacing(12).build();
    for (label, value, warn) in rows {
        add_row(&grid, label, value, *warn);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(520)
        .child(&grid)
        .build();
    let popover = gtk::Popover::builder().child(&scroll).build();
    let button = gtk::MenuButton::builder()
        .icon_name("help-about-symbolic")
        .tooltip_text(gettext("About this song"))
        .popover(&popover)
        .build();
    (button, grid)
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-cover { border-radius: 12px; box-shadow: 0 2px 8px alpha(black, 0.3); }
             .sbircia-cover-empty { background: alpha(currentColor, 0.08); box-shadow: none; }",
        );
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(format_rate(44_100), "44.1 kHz");
        assert_eq!(format_rate(48_000), "48 kHz");
        assert_eq!(format_time(225 * SEC), "3:45");
        assert_eq!(format_time(3725 * SEC), "1:02:05");
        let l = Loudness { integrated: -9.84, range: 6.12, true_peak: -0.3 };
        let rows = loudness_rows(&l);
        assert_eq!(rows[0].1, "−9.8 LUFS integrated");
        assert_eq!(rows[1].1, "6.1 LU");
        assert_eq!(rows[2], ("True peak".to_string(), "−0.3 dBTP".to_string(), true));
    }
}
