//! What a preview is, how to find one, and how to show it.
//!
//! Order: plugins and scripts (by priority) → built-in image → built-in text →
//! system thumbnail (see `thumbnail.rs`) → file info card.

use crate::meta::FileMeta;
use crate::registry::Registry;
use crate::view::{Host, View, WidgetView};
use crate::i18n::{gettext, gettext_f, ngettext_f};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use sourceview5::prelude::*;
use std::io::Read;

/// Max bytes read by the built-in text viewer.
pub const TEXT_LIMIT: u64 = 512 * 1024;

/// What a script (or a built-in renderer) produces: the static things the core knows how
/// to display. Plugins build their own `View` instead.
pub enum Preview {
    Image(gdk::Texture),
    Text { content: String, lang: Option<String> },
}

pub struct Resolved {
    pub view: Box<dyn View>,
    /// Who produced the preview ("plugin video", "script pdf", "built-in image", ...).
    pub source: String,
}

pub async fn resolve(registry: &Registry, meta: &FileMeta, host: &Host) -> Resolved {
    let mut errors = Vec::new();

    for previewer in registry.matching(meta) {
        match previewer.load(meta, host).await {
            Ok(view) => {
                return Resolved { view, source: format!("{} {}", previewer.kind_name(), previewer.manifest.name) }
            }
            Err(e) => {
                let msg = format!("{}: {e:#}", previewer.manifest.name);
                eprintln!("sbircia: {msg}");
                errors.push(msg);
            }
        }
    }

    if meta.mime.starts_with("image/") {
        let path = meta.path.clone();
        match gio::spawn_blocking(move || gdk::Texture::from_filename(path).map_err(|e| e.to_string())).await {
            Ok(Ok(tex)) => {
                return Resolved {
                    view: view_for_preview(Preview::Image(tex), meta),
                    source: "built-in image".into(),
                }
            }
            Ok(Err(e)) => errors.push(format!("built-in image: {e}")),
            Err(_) => errors.push("built-in image: loader panicked".into()),
        }
    }

    if gio::content_type_is_a(&meta.content_type, "text/plain") {
        let path = meta.path.clone();
        if let Ok(Ok(content)) = gio::spawn_blocking(move || read_text(&path)).await {
            return Resolved {
                view: view_for_preview(Preview::Text { content, lang: None }, meta),
                source: "built-in text".into(),
            };
        }
    }

    // Nobody knows the format: the thumbnail Nautilus would show, if a thumbnailer exists.
    let (uri, mime, mtime) = (meta.uri.clone(), meta.mime.clone(), meta.mtime);
    match gio::spawn_blocking(move || match crate::thumbnail::find_or_generate(&uri, &mime, mtime) {
        crate::thumbnail::Outcome::Found(path) => gdk::Texture::from_filename(&path).map(Some).map_err(|e| e.to_string()),
        crate::thumbnail::Outcome::Unavailable => Ok(None),
        crate::thumbnail::Outcome::Failed(msg) => Err(msg),
    })
    .await
    {
        Ok(Ok(Some(texture))) => {
            return Resolved { view: Box::new(WidgetView(thumbnail_widget(&texture, meta))), source: "thumbnail".into() }
        }
        Ok(Ok(None)) => {}
        Ok(Err(e)) => errors.push(format!("thumbnail: {e}")),
        Err(_) => errors.push("thumbnail: thumbnailer panicked".into()),
    }

    let view = Box::new(WidgetView(info_widget(meta, &errors)));
    Resolved { view, source: "file info".into() }
}

/// Type, size, date: what the info card and the thumbnail view say about any file.
fn file_details(meta: &FileMeta) -> Vec<String> {
    let mut lines = Vec::new();
    let description = gio::content_type_get_description(&meta.content_type);
    if description.as_str() != meta.mime {
        lines.push(format!("{description}  ({})", meta.mime));
    } else {
        lines.push(meta.mime.clone());
    }
    let bytes = meta.size.to_string();
    let bytes = ngettext_f("{n} byte", "{n} bytes", u32::try_from(meta.size).unwrap_or(u32::MAX), &[("n", &bytes)]);
    lines.push(format!("{}  ({bytes})", glib::format_size(meta.size)));
    if meta.mtime > 0 {
        let date = glib::DateTime::from_unix_local(meta.mtime)
            .ok()
            // Translators: date and time a file was modified, in strftime format (see `man date`).
            .and_then(|d| d.format(&gettext("%e %B %Y, %H:%M")).ok())
            .map(|s| s.trim().to_string());
        if let Some(date) = date {
            lines.push(gettext_f("modified on {date}", &[("date", &date)]));
        }
    }
    lines
}

/// The system thumbnail, as large as it is (never upscaled), with the file details.
fn thumbnail_widget(texture: &gdk::Texture, meta: &FileMeta) -> gtk::Widget {
    let picture = gtk::Picture::builder()
        .paintable(texture)
        .content_fit(gtk::ContentFit::ScaleDown)
        .can_shrink(true)
        .vexpand(true)
        .build();
    let details = gtk::Label::builder()
        .label(file_details(meta).join("\n"))
        .justify(gtk::Justification::Center)
        .wrap(true)
        .selectable(true)
        .build();
    details.add_css_class("dim-label");
    let note = gtk::Label::new(Some(&gettext("System thumbnail: no specific preview for this format")));
    note.add_css_class("caption");
    note.add_css_class("dim-label");
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    column.append(&picture);
    column.append(&details);
    column.append(&note);
    column.upcast()
}

/// The first `TEXT_LIMIT` bytes of a text file, decoded with `decode`.
pub fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?.take(TEXT_LIMIT).read_to_end(&mut buf)?;
    Ok(decode(trim_cut_char(buf, TEXT_LIMIT)).0)
}

/// Drops a UTF-8 character cut at the end of a read of `limit` bytes, so that it does not make
/// the text look like another encoding.
fn trim_cut_char(mut buf: Vec<u8>, limit: u64) -> Vec<u8> {
    if buf.len() as u64 == limit {
        if let Err(e) = std::str::from_utf8(&buf) {
            if e.error_len().is_none() {
                buf.truncate(e.valid_up_to());
            }
        }
    }
    buf
}

/// Text from a file of unknown encoding: UTF-16 with a BOM, UTF-8 (with or without BOM), else
/// Windows-1252, the usual encoding of old Western files (and a superset of Latin-1). Returns
/// the encoding too.
pub fn decode(bytes: Vec<u8>) -> (String, &'static str) {
    if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") {
        return (decode_as(&bytes, "UTF-16"), "UTF-16");
    }
    match std::str::from_utf8(&bytes) {
        Ok(_) => (decode_as(&bytes, "UTF-8"), "UTF-8"),
        Err(_) => (decode_as(&bytes, "Windows-1252"), "Windows-1252"),
    }
}

/// Bytes in an encoding `decode` found (the start of the file, for the text view: a cut
/// character at the end is only replaced). NUL bytes become "␀": GTK takes no NUL inside a
/// string.
pub fn decode_as(bytes: &[u8], encoding: &str) -> String {
    let text: String = match encoding {
        "UTF-16" => {
            let le = bytes.starts_with(b"\xFF\xFE");
            let units = bytes.get(2..).unwrap_or_default().as_chunks::<2>().0.iter().map(|&p| if le { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) });
            char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
        }
        "Windows-1252" => crate::plugins::cp1252(bytes),
        _ => String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).into_owned(),
    };
    if text.contains('\0') { text.replace('\0', "\u{2400}") } else { text }
}

pub fn view_for_preview(preview: Preview, meta: &FileMeta) -> Box<dyn View> {
    let widget = match preview {
        Preview::Image(texture) => crate::zoom::image_view(&texture),
        Preview::Text { content, lang } => text_widget(&content, lang.as_deref(), meta),
    };
    Box::new(WidgetView(widget))
}

fn text_widget(content: &str, lang: Option<&str>, meta: &FileMeta) -> gtk::Widget {
    text_view(content, lang, meta).0
}

/// The read-only source view of the built-in text viewer: (scrolled window, view).
pub fn text_view(content: &str, lang: Option<&str>, meta: &FileMeta) -> (gtk::Widget, sourceview5::View) {
    let buffer = sourceview5::Buffer::new(None);
    buffer.set_text(content);

    let lm = sourceview5::LanguageManager::default();
    let language = match lang {
        Some(id) => lm.language(id),
        None => lm.guess_language(Some(meta.name.as_str()), Some(meta.content_type.as_str())),
    };
    buffer.set_language(language.as_ref());
    buffer.set_highlight_syntax(true);

    let dark = adw::StyleManager::default().is_dark();
    let scheme = sourceview5::StyleSchemeManager::default().scheme(if dark { "Adwaita-dark" } else { "Adwaita" });
    buffer.set_style_scheme(scheme.as_ref());

    let view = sourceview5::View::with_buffer(&buffer);
    view.set_editable(false);
    view.set_monospace(true);
    view.set_show_line_numbers(true);
    view.set_top_margin(8);
    view.set_bottom_margin(8);
    view.set_left_margin(8);

    let scroller = gtk::ScrolledWindow::builder().child(&view).vexpand(true).hexpand(true).build();
    (scroller.upcast(), view)
}

fn info_widget(meta: &FileMeta, errors: &[String]) -> gtk::Widget {
    let icon = gio::content_type_get_generic_icon_name(&meta.content_type)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "text-x-generic".into());

    let mut description = file_details(meta)
        .iter()
        .map(|l| glib::markup_escape_text(l).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    if !errors.is_empty() {
        description.push_str("\n\n<small>");
        for e in errors {
            description.push_str(&glib::markup_escape_text(e));
            description.push('\n');
        }
        description.push_str("</small>");
    }

    adw::StatusPage::builder()
        .icon_name(icon)
        .title(meta.name.as_str())
        .description(description)
        .build()
        .upcast()
}

pub fn status_widget(title: &str, description: &str) -> gtk::Widget {
    adw::StatusPage::builder()
        .icon_name("content-loading-symbolic")
        .title(title)
        .description(glib::markup_escape_text(description).as_str())
        .build()
        .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode(b"\xEF\xBB\xBFa;b".to_vec()), ("a;b".into(), "UTF-8"));
        assert_eq!(decode(b"caff\xE8".to_vec()), ("caffè".into(), "Windows-1252"));
        assert_eq!(decode(b"\x93quoted\x94 \x80".to_vec()), ("“quoted” €".into(), "Windows-1252"));
        assert_eq!(decode(b"\xFF\xFEa\0;\0b\0".to_vec()), ("a;b".into(), "UTF-16"));
        // A UTF-8 character cut by the read limit does not make the whole text Windows-1252.
        let cut = "città".as_bytes()[..5].to_vec();
        assert_eq!(decode(trim_cut_char(cut.clone(), 5)), ("citt".into(), "UTF-8"));
        assert_eq!(decode(trim_cut_char(cut, 100)).1, "Windows-1252");
        // GTK takes no NUL inside a string.
        assert_eq!(decode(b"a\0b".to_vec()), ("a\u{2400}b".into(), "UTF-8"));
    }
}
