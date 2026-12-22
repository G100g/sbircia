//! What a preview is, how to find one (plugins first, then built-ins), and how to show it.

use crate::meta::FileMeta;
use crate::plugins::Registry;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use sourceview5::prelude::*;
use std::io::Read;

/// Max bytes read by the built-in text viewer.
const TEXT_LIMIT: u64 = 512 * 1024;

/// The small set of things the core knows how to display.
/// Plugins convert any file into one of these.
pub enum Preview {
    Image(gdk::Texture),
    Text { content: String, lang: Option<String> },
}

pub struct Resolved {
    pub preview: Option<Preview>,
    /// Who produced the preview ("plugin 3mf", "built-in image", ...).
    pub source: String,
    /// Errors from plugins that were tried and failed.
    pub errors: Vec<String>,
}

pub async fn resolve(registry: &Registry, meta: &FileMeta) -> Resolved {
    let mut errors = Vec::new();

    for plugin in registry.matching(meta) {
        match plugin.run(meta).await {
            Ok(preview) => {
                return Resolved { preview: Some(preview), source: format!("plugin {}", plugin.manifest.name), errors }
            }
            Err(e) => {
                let msg = format!("{}: {e:#}", plugin.manifest.name);
                eprintln!("sbircia: {msg}");
                errors.push(msg);
            }
        }
    }

    if meta.mime.starts_with("image/") {
        let path = meta.path.clone();
        match gio::spawn_blocking(move || gdk::Texture::from_filename(path).map_err(|e| e.to_string())).await {
            Ok(Ok(tex)) => {
                return Resolved { preview: Some(Preview::Image(tex)), source: "built-in image".into(), errors }
            }
            Ok(Err(e)) => errors.push(format!("built-in image: {e}")),
            Err(_) => errors.push("built-in image: loader panicked".into()),
        }
    }

    if gio::content_type_is_a(&meta.content_type, "text/plain") {
        let path = meta.path.clone();
        if let Ok(Ok(content)) = gio::spawn_blocking(move || read_text(&path)).await {
            return Resolved {
                preview: Some(Preview::Text { content, lang: None }),
                source: "built-in text".into(),
                errors,
            };
        }
    }

    Resolved { preview: None, source: "file info".into(), errors }
}

fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?.take(TEXT_LIMIT).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub fn widget_for(resolved: &Resolved, meta: &FileMeta) -> gtk::Widget {
    match &resolved.preview {
        Some(Preview::Image(texture)) => image_widget(texture),
        Some(Preview::Text { content, lang }) => text_widget(content, lang.as_deref(), meta),
        None => info_widget(meta, &resolved.errors),
    }
}

fn image_widget(texture: &gdk::Texture) -> gtk::Widget {
    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::ScaleDown);
    picture.set_can_shrink(true);
    picture.set_margin_top(12);
    picture.set_margin_bottom(12);
    picture.set_margin_start(12);
    picture.set_margin_end(12);
    picture.upcast()
}

fn text_widget(content: &str, lang: Option<&str>, meta: &FileMeta) -> gtk::Widget {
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
    scroller.upcast()
}

fn info_widget(meta: &FileMeta, errors: &[String]) -> gtk::Widget {
    let icon = gio::content_type_get_generic_icon_name(&meta.content_type)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "text-x-generic".into());

    let mut description = format!(
        "{}\n{}",
        glib::markup_escape_text(&meta.mime),
        glib::format_size(meta.size)
    );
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
