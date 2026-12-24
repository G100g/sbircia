//! What a preview is, how to find one (plugins and scripts first, then built-ins), and how to show it.

use crate::meta::FileMeta;
use crate::registry::Registry;
use crate::view::{Host, View, WidgetView};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use sourceview5::prelude::*;
use std::io::Read;

/// Max bytes read by the built-in text viewer.
const TEXT_LIMIT: u64 = 512 * 1024;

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

    let view = Box::new(WidgetView(info_widget(meta, &errors)));
    Resolved { view, source: "file info".into() }
}

fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?.take(TEXT_LIMIT).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub fn view_for_preview(preview: Preview, meta: &FileMeta) -> Box<dyn View> {
    let widget = match preview {
        Preview::Image(texture) => crate::zoom::image_view(&texture),
        Preview::Text { content, lang } => text_widget(&content, lang.as_deref(), meta),
    };
    Box::new(WidgetView(widget))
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
