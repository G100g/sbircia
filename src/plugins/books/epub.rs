//! EPUB 2 and 3: cover, title, authors, series, publisher, subjects, description, table of
//! contents and the first page of text. No web engine: chapters are shown as plain text.
//!
//! Two passes over the zip (cheap: libarchive seeks through it): first the container, the
//! package document (OPF), the NCX and `encryption.xml`; then the cover, the navigation
//! document and the first chapters. A cover given as an XHTML page costs a third pass.

use super::super::archive::libarchive;
use super::super::{LocalBoxFuture, Plugin};
use super::{collapse_spaces, html_to_text, info_button, parse_xml, Element, MAX_READ};
use crate::i18n::{gettext, language_name, ngettext_f};
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, KeyResult, View};
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::collections::HashMap;
use std::path::Path;

const COVER_WIDTH: i32 = 220;
/// Characters of the first chapters shown.
const EXCERPT_CHARS: usize = 6000;
/// Spine documents read for the excerpt.
const EXCERPT_DOCS: usize = 8;
/// Table of contents entries shown.
pub(super) const MAX_TOC: usize = 400;
const MAX_ENTRIES: usize = 50_000;

pub struct EpubPlugin;

impl Plugin for EpubPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new("epub", &["application/epub+zip"], &["epub"], 50)
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let path = meta.path.clone();
            let book = gio::spawn_blocking(move || read_book(&path)).await.map_err(|_| anyhow::anyhow!("the reader panicked"))??;
            Ok(Box::new(BookView::new(meta, host, book)) as Box<dyn View>)
        })
    }
}

// ───────────────────────────── model ─────────────────────────────

/// What the e-book plugins know about a book; shown by [`BookView`].
#[derive(Debug, Default)]
pub(super) struct Book {
    pub(super) title: Option<String>,
    pub(super) authors: Vec<String>,
    pub(super) contributors: Vec<String>,
    pub(super) publisher: Option<String>,
    pub(super) language: Option<String>,
    pub(super) date: Option<String>,
    pub(super) modified: Option<String>,
    pub(super) description: Option<String>,
    pub(super) subjects: Vec<String>,
    pub(super) identifier: Option<String>,
    pub(super) rights: Option<String>,
    pub(super) series: Option<String>,
    pub(super) series_index: Option<String>,
    /// Shown in the subtitle and the popover: "EPUB 3.0", "MOBI", "KF8".
    pub(super) format: String,
    pub(super) chapters: usize,
    pub(super) toc: Vec<(usize, String)>,
    pub(super) excerpt: String,
    pub(super) drm: bool,
    pub(super) cover: Option<gdk::Texture>,
}

struct Item {
    href: String,
    media_type: String,
    properties: String,
}

/// `base` is the folder of the document the link is in ("OEBPS/Text"); `href` is relative,
/// percent-encoded, maybe with a fragment.
fn resolve(base: &str, href: &str) -> String {
    let href = href.split('#').next().unwrap_or("");
    let href = percent_decode(href);
    let mut parts: Vec<&str> = if href.starts_with('/') { Vec::new() } else { base.split('/').filter(|s| !s.is_empty()).collect() };
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn read_book(path: &Path) -> anyhow::Result<Book> {
    // Pass 1: the small XML files.
    let (_, files) = libarchive::scan(
        path,
        |p| {
            let l = p.to_ascii_lowercase();
            l == "meta-inf/container.xml" || l == "meta-inf/encryption.xml" || l.ends_with(".opf") || l.ends_with(".ncx")
        },
        MAX_ENTRIES,
        MAX_READ,
    )?;
    let text_of = |name: &str| files.get(name).map(|d| String::from_utf8_lossy(d).into_owned());
    let find_ci = |name: &str| files.keys().find(|k| k.eq_ignore_ascii_case(name)).cloned();

    let opf_path = find_ci("META-INF/container.xml")
        .and_then(|k| text_of(&k))
        .and_then(|t| parse_xml(&t))
        .and_then(|root| root.find(&|e| e.name == "rootfile" && e.attr("media-type").is_none_or(|m| m == "application/oebps-package+xml")).and_then(|e| e.attr("full-path")).map(|p| resolve("", p)))
        .or_else(|| files.keys().find(|k| k.to_ascii_lowercase().ends_with(".opf")).cloned())
        .ok_or_else(|| anyhow::anyhow!("EPUB without a package document (OPF)"))?;
    let opf = text_of(&opf_path).and_then(|t| parse_xml(&t)).ok_or_else(|| anyhow::anyhow!("OPF illeggibile: {opf_path}"))?;
    let base = dir_of(&opf_path).to_string();

    let mut book = Book { format: format!("EPUB {}", opf.attr("version").unwrap_or("2.0")), ..Default::default() };
    let empty = Element::default();
    let metadata = opf.child("metadata").unwrap_or(&empty);
    read_metadata(metadata, &mut book);

    // Manifest, spine, guide.
    let mut items: HashMap<String, Item> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    if let Some(manifest) = opf.child("manifest") {
        for it in manifest.children_named("item") {
            let (Some(id), Some(href)) = (it.attr("id"), it.attr("href")) else { continue };
            items.insert(
                id.to_string(),
                Item {
                    href: resolve(&base, href),
                    media_type: it.attr("media-type").unwrap_or("").to_string(),
                    properties: it.attr("properties").unwrap_or("").to_string(),
                },
            );
            order.push(id.to_string());
        }
    }
    let spine = opf.child("spine");
    let spine_docs: Vec<String> = spine
        .map(|s| s.children_named("itemref").filter(|r| r.attr("linear") != Some("no")).filter_map(|r| r.attr("idref")).filter_map(|id| items.get(id)).map(|i| i.href.clone()).collect())
        .unwrap_or_default();
    book.chapters = spine.map_or(0, |s| s.children_named("itemref").count());

    // Encrypted content (DRM); obfuscated fonts are fine.
    if let Some(enc) = find_ci("META-INF/encryption.xml").and_then(|k| text_of(&k)).and_then(|t| parse_xml(&t)) {
        fn walk(e: &Element, drm: &mut bool) {
            if e.name == "EncryptedData" {
                let font = e.child("EncryptionMethod").and_then(|m| m.attr("Algorithm")).is_some_and(|a| a.contains("idpf.org/2008/embedding") || a.contains("ns.adobe.com/pdf/enc#RC"));
                if !font {
                    *drm = true;
                }
            }
            for c in &e.children {
                walk(c, drm);
            }
        }
        walk(&enc, &mut book.drm);
    }

    let is_image = |i: &Item| i.media_type.starts_with("image/");
    let meta_cover = metadata.children_named("meta").find(|m| m.attr("name") == Some("cover")).and_then(|m| m.attr("content")).and_then(|id| items.get(id));
    let guide_cover = opf
        .child("guide")
        .and_then(|g| g.children_named("reference").find(|r| r.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("cover"))))
        .and_then(|r| r.attr("href"))
        .map(|h| resolve(&base, h));
    let cover_image: Option<String> = order
        .iter()
        .filter_map(|id| items.get(id))
        .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
        .or(meta_cover.filter(|i| is_image(i)))
        .map(|i| i.href.clone())
        .or_else(|| order.iter().filter_map(|id| items.get(id).map(|i| (id, i))).find(|(id, i)| is_image(i) && (id.to_ascii_lowercase().contains("cover") || i.href.to_ascii_lowercase().contains("cover"))).map(|(_, i)| i.href.clone()));
    let cover_page: Option<String> = if cover_image.is_none() { meta_cover.map(|i| i.href.clone()).or(guide_cover) } else { None };

    let nav = order.iter().filter_map(|id| items.get(id)).find(|i| i.properties.split_whitespace().any(|p| p == "nav")).map(|i| i.href.clone());
    let ncx = spine
        .and_then(|s| s.attr("toc"))
        .and_then(|id| items.get(id))
        .map(|i| i.href.clone())
        .or_else(|| items.values().find(|i| i.media_type == "application/x-dtbncx+xml").map(|i| i.href.clone()));

    // Pass 2: cover, navigation, first chapters.
    let excerpt_docs: Vec<&String> = if book.drm { Vec::new() } else { spine_docs.iter().take(EXCERPT_DOCS).collect() };
    let mut wanted: Vec<&str> = excerpt_docs.iter().map(|s| s.as_str()).collect();
    wanted.extend(cover_image.as_deref());
    wanted.extend(cover_page.as_deref());
    wanted.extend(nav.as_deref());
    let mut more = libarchive::read_files(path, |p| wanted.contains(&p), MAX_READ)?;

    // Cover given as a page: the image it shows.
    let mut cover_path = cover_image;
    if let Some(page) = &cover_page {
        if let Some(html) = more.get(page).map(|d| String::from_utf8_lossy(d).into_owned()) {
            cover_path = first_image_src(&html).map(|src| resolve(dir_of(page), &src));
            if let Some(p) = cover_path.as_deref() {
                if !more.contains_key(p) {
                    more.extend(libarchive::read_files(path, |q| q == p, MAX_READ)?);
                }
            }
        }
    }
    book.cover = cover_path.and_then(|p| more.get(&p)).and_then(|d| gdk::Texture::from_bytes(&glib::Bytes::from(d)).ok());

    // Table of contents: the EPUB 3 nav, else the NCX.
    if let Some(root) = nav.as_ref().and_then(|p| more.get(p)).and_then(|d| parse_xml(&String::from_utf8_lossy(d))) {
        if let Some(toc) = root.find(&|e| e.name == "nav" && e.attr("type").is_some_and(|t| t.split_whitespace().any(|t| t == "toc"))) {
            if let Some(ol) = toc.child("ol") {
                nav_entries(ol, 0, &mut book.toc);
            }
        }
    }
    if book.toc.is_empty() {
        if let Some(root) = ncx.as_ref().and_then(|p| text_of(p)).and_then(|t| parse_xml(&t)) {
            if let Some(map) = root.child("navMap") {
                ncx_entries(map, 0, &mut book.toc);
            }
        }
    }

    let excerpt = build_excerpt(excerpt_docs.into_iter().filter_map(|doc| more.get(doc)).map(|d| String::from_utf8_lossy(d).into_owned()));
    book.excerpt = excerpt;
    Ok(book)
}

/// The first text of a book from its documents (HTML) in reading order: the short pages at the
/// start (cover, title, copyright) are skipped.
pub(super) fn build_excerpt(docs: impl Iterator<Item = String>) -> String {
    let mut excerpt = String::new();
    for html in docs {
        let text = html_to_text(&html, EXCERPT_CHARS);
        if text.chars().count() < 400 && excerpt.is_empty() {
            continue;
        }
        if !excerpt.is_empty() {
            excerpt.push_str("\n\n");
        }
        excerpt.push_str(&text);
        if excerpt.chars().count() >= EXCERPT_CHARS {
            break;
        }
    }
    if excerpt.chars().count() > EXCERPT_CHARS {
        excerpt = excerpt.chars().take(EXCERPT_CHARS).collect::<String>() + "…";
    }
    excerpt
}

fn read_metadata(m: &Element, book: &mut Book) {
    let text = |e: &Element| {
        let t = collapse_spaces(&e.deep_text());
        (!t.is_empty()).then_some(t)
    };
    // EPUB 3 roles come as <meta refines="#id" property="role">aut</meta>.
    let refines = |id: Option<&str>, property: &str| -> Option<String> {
        let id = id?;
        m.children_named("meta")
            .find(|x| x.attr("property") == Some(property) && x.attr("refines").map(|r| r.trim_start_matches('#')) == Some(id))
            .and_then(|x| x.trimmed_text())
    };
    for e in &m.children {
        match e.name.as_str() {
            "title" if book.title.is_none() => book.title = text(e),
            "creator" | "contributor" => {
                let Some(name) = text(e) else { continue };
                let role = e.attr("role").map(str::to_string).or_else(|| refines(e.attr("id"), "role"));
                let author = match role.as_deref() {
                    Some(r) => r == "aut",
                    None => e.name == "creator",
                };
                if author {
                    book.authors.push(name);
                } else {
                    book.contributors.push(match role.as_deref().and_then(role_name) {
                        Some(r) => format!("{name} ({r})"),
                        None => name,
                    });
                }
            }
            "publisher" if book.publisher.is_none() => book.publisher = text(e),
            "language" if book.language.is_none() => book.language = text(e),
            "date" if book.date.is_none() => book.date = text(e),
            "description" if book.description.is_none() => {
                book.description = e.trimmed_text().or_else(|| text(e)).map(|d| html_to_text(&d, 4000)).filter(|d| !d.is_empty())
            }
            "subject" => book.subjects.extend(text(e)),
            "rights" if book.rights.is_none() => book.rights = text(e),
            "identifier" => {
                let Some(v) = text(e) else { continue };
                let isbn = e.attr("scheme").is_some_and(|s| s.eq_ignore_ascii_case("isbn")) || v.to_ascii_lowercase().starts_with("urn:isbn:");
                let clean = v.trim_start_matches("urn:isbn:").trim_start_matches("URN:ISBN:").to_string();
                if isbn {
                    book.identifier = Some(format!("ISBN {clean}"));
                } else if book.identifier.is_none() && !v.to_ascii_lowercase().starts_with("urn:uuid:") {
                    book.identifier = Some(v);
                }
            }
            "meta" => match (e.attr("name"), e.attr("property")) {
                (Some("calibre:series"), _) => book.series = e.attr("content").map(str::to_string),
                (Some("calibre:series_index"), _) => book.series_index = e.attr("content").map(|s| s.trim_end_matches(".0").to_string()),
                (_, Some("belongs-to-collection")) if book.series.is_none() => {
                    book.series = e.trimmed_text();
                    book.series_index = refines(e.attr("id"), "group-position");
                }
                (_, Some("dcterms:modified")) => book.modified = e.trimmed_text(),
                _ => {}
            },
            _ => {}
        }
    }
}

/// The role of a contributor, from its MARC relator code.
fn role_name(code: &str) -> Option<String> {
    Some(match code {
        "edt" => gettext("editor"),
        "trl" => gettext("translator"),
        "ill" => gettext("illustrator"),
        // Translators: the author of the introduction of a book.
        "aui" => gettext("introduction"),
        // Translators: the author of the afterword of a book.
        "aft" => gettext("afterword"),
        // Translators: the narrator of an audiobook.
        "nrt" => gettext("narrator"),
        "bkp" => gettext("producer"),
        _ => return None,
    })
}

fn nav_entries(ol: &Element, depth: usize, out: &mut Vec<(usize, String)>) {
    for li in ol.children_named("li") {
        if out.len() >= MAX_TOC {
            return;
        }
        let label = li.children.iter().find(|c| c.name == "a" || c.name == "span").map(|a| a.deep_text()).unwrap_or_default();
        if !label.is_empty() {
            out.push((depth, label));
        }
        if let Some(sub) = li.child("ol") {
            nav_entries(sub, depth + 1, out);
        }
    }
}

fn ncx_entries(parent: &Element, depth: usize, out: &mut Vec<(usize, String)>) {
    for point in parent.children_named("navPoint") {
        if out.len() >= MAX_TOC {
            return;
        }
        let label = point.child("navLabel").and_then(|l| l.child("text")).map(|t| t.deep_text()).unwrap_or_default();
        if !label.is_empty() {
            out.push((depth, label));
        }
        ncx_entries(point, depth + 1, out);
    }
}

/// `src` of the first <img>, or `href` of the first SVG <image>, in a page.
fn first_image_src(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    for (tag, attrs) in [("<img", &["src"][..]), ("<image", &["xlink:href", "href"][..])] {
        let Some(start) = lower.find(tag) else { continue };
        let end = lower[start..].find('>').map_or(lower.len(), |e| start + e);
        let chunk = &html[start..end];
        let chunk_lower = &lower[start..end];
        for attr in attrs {
            let mut from = 0;
            while let Some(pos) = chunk_lower[from..].find(attr) {
                let at = from + pos;
                from = at + attr.len();
                let before_ok = chunk_lower[..at].ends_with(|c: char| c.is_whitespace());
                let rest = chunk[at + attr.len()..].trim_start();
                if !before_ok || !rest.starts_with('=') {
                    continue;
                }
                let rest = rest[1..].trim_start();
                let quote = rest.chars().next()?;
                if quote == '"' || quote == '\'' {
                    return rest[1..].split(quote).next().map(str::to_string);
                }
            }
        }
    }
    None
}

// ───────────────────────────── view ─────────────────────────────

/// The page shared by the e-book plugins.
pub(super) struct BookView {
    root: gtk::Widget,
    info_button: gtk::MenuButton,
    description: String,
    scroller: gtk::ScrolledWindow,
}

impl BookView {
    pub(super) fn new(meta: FileMeta, _host: Host, book: Book) -> Self {
        install_css();

        // Cover.
        let cover: gtk::Widget = match &book.cover {
            Some(t) => {
                let h = (COVER_WIDTH as f64 * t.height() as f64 / t.width().max(1) as f64).round() as i32;
                let pic = gtk::Picture::builder().paintable(t).content_fit(gtk::ContentFit::Contain).can_shrink(true).width_request(COVER_WIDTH).height_request(h.min(COVER_WIDTH * 2)).build();
                let frame = gtk::Box::builder().valign(gtk::Align::Start).halign(gtk::Align::Center).build();
                frame.add_css_class("sbircia-book-cover");
                frame.set_overflow(gtk::Overflow::Hidden);
                frame.append(&pic);
                frame.upcast()
            }
            None => {
                let b = gtk::Box::builder().width_request(COVER_WIDTH).height_request(COVER_WIDTH * 3 / 2).valign(gtk::Align::Start).build();
                b.add_css_class("sbircia-book-cover");
                b.add_css_class("sbircia-book-cover-empty");
                let icon = gtk::Image::builder().icon_name("x-office-document-symbolic").pixel_size(80).hexpand(true).build();
                icon.add_css_class("dim-label");
                b.append(&icon);
                b.upcast()
            }
        };

        // Title block.
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).hexpand(true).valign(gtk::Align::Start).build();
        let title = gtk::Label::builder().label(book.title.clone().unwrap_or_else(|| meta.name.clone())).xalign(0.0).wrap(true).selectable(true).build();
        title.add_css_class("title-1");
        text.append(&title);
        if !book.authors.is_empty() {
            let l = gtk::Label::builder().label(book.authors.join(", ")).xalign(0.0).wrap(true).build();
            l.add_css_class("title-3");
            text.append(&l);
        }
        if let Some(s) = &book.series {
            let label = match &book.series_index {
                Some(i) => format!("{s} · n. {i}"),
                None => s.clone(),
            };
            let l = gtk::Label::builder().label(label).xalign(0.0).wrap(true).build();
            l.add_css_class("sbircia-book-series");
            text.append(&l);
        }
        let year = book.date.as_deref().map(|d| d.chars().take(4).collect::<String>());
        let line = [book.publisher.clone(), year, book.language.as_deref().map(language_name)].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        if !line.is_empty() {
            let l = gtk::Label::builder().label(&line).xalign(0.0).wrap(true).build();
            l.add_css_class("dim-label");
            text.append(&l);
        }
        if !book.subjects.is_empty() {
            let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(30).margin_top(6).build();
            for s in book.subjects.iter().take(12) {
                let chip = gtk::Label::new(Some(s));
                chip.add_css_class("sbircia-book-tag");
                let child = gtk::FlowBoxChild::builder().child(&chip).halign(gtk::Align::Start).focusable(false).build();
                flow.append(&child);
            }
            text.append(&flow);
        }
        if book.drm {
            let l = gtk::Label::builder().label(gettext("Protected by DRM: the text cannot be read")).xalign(0.0).margin_top(6).build();
            l.add_css_class("warning");
            text.append(&l);
        }
        if let Some(d) = &book.description {
            let l = gtk::Label::builder().label(d).xalign(0.0).wrap(true).selectable(true).margin_top(12).build();
            l.add_css_class("sbircia-book-description");
            text.append(&l);
        }

        let top = gtk::Box::new(gtk::Orientation::Horizontal, 28);
        top.append(&cover);
        top.append(&text);

        let column = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).build();
        column.append(&top);

        if !book.toc.is_empty() {
            let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).margin_top(8).build();
            for (depth, label) in &book.toc {
                let l = gtk::Label::builder().label(label).xalign(0.0).wrap(true).margin_start(12 + 18 * (*depth as i32).min(6)).build();
                if *depth > 0 {
                    l.add_css_class("dim-label");
                }
                list.append(&l);
            }
            let exp = gtk::Expander::builder().child(&list).expanded(book.toc.len() <= 25).build();
            exp.set_label_widget(Some(&section_title(&ngettext_f("Contents · {n} entry", "Contents · {n} entries", book.toc.len() as u32, &[("n", &book.toc.len().to_string())]))));
            column.append(&exp);
        }
        if !book.excerpt.is_empty() {
            let l = gtk::Label::builder().label(&book.excerpt).xalign(0.0).wrap(true).selectable(true).margin_top(8).build();
            l.add_css_class("sbircia-book-text");
            let exp = gtk::Expander::builder().child(&l).expanded(true).build();
            exp.set_label_widget(Some(&section_title(&gettext("Beginning of the book"))));
            column.append(&exp);
        }

        let clamp = adw::Clamp::builder().maximum_size(860).child(&column).margin_top(24).margin_bottom(32).margin_start(24).margin_end(24).build();
        let scroller = gtk::ScrolledWindow::builder().child(&clamp).hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).build();

        // Info popover.
        let mut rows: Vec<(String, String)> = Vec::new();
        if let Some(t) = &book.title {
            rows.push((gettext("Title"), t.clone()));
        }
        if !book.authors.is_empty() {
            rows.push((gettext("Authors"), book.authors.join(", ")));
        }
        if !book.contributors.is_empty() {
            rows.push((gettext("Contributors"), book.contributors.join(", ")));
        }
        for (label, v) in [
            (gettext("Publisher"), &book.publisher),
            (gettext("Published"), &book.date),
            (gettext("Identifier"), &book.identifier),
            (gettext("Rights"), &book.rights),
            (gettext("Modified"), &book.modified),
        ] {
            if let Some(v) = v {
                rows.push((label, v.clone()));
            }
        }
        if let Some(l) = &book.language {
            rows.push((gettext("Language"), language_name(l)));
        }
        rows.push((gettext("Format"), book.format.clone()));
        if book.chapters > 0 {
            rows.push((gettext("Chapters"), book.chapters.to_string()));
        }
        if book.drm {
            rows.push((gettext("Protection"), "DRM".into()));
        }
        let info_button = info_button(&rows, &gettext("About this book"));

        let description = [book.authors.first().cloned(), Some(book.format.clone()), (book.chapters > 0).then(|| ngettext_f("{n} chapter", "{n} chapters", book.chapters as u32, &[("n", &book.chapters.to_string())]))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");

        Self { root: scroller.clone().upcast(), info_button, description, scroller }
    }

    fn scroll_by(&self, pages: f64) {
        let adj = self.scroller.vadjustment();
        adj.set_value(adj.value() + pages * adj.page_increment());
    }
}

fn section_title(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("heading");
    l
}

impl View for BookView {
    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn header_widgets(&self) -> Vec<gtk::Widget> {
        vec![self.info_button.clone().upcast()]
    }

    fn description(&self) -> Option<String> {
        Some(self.description.clone())
    }

    fn key_pressed(&self, key: gdk::Key, _state: gdk::ModifierType) -> KeyResult {
        match key {
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => self.scroll_by(1.0),
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => self.scroll_by(-1.0),
            gdk::Key::Home => self.scroller.vadjustment().set_value(0.0),
            gdk::Key::End => {
                let adj = self.scroller.vadjustment();
                adj.set_value(adj.upper());
            }
            _ => return KeyResult::Ignored,
        }
        KeyResult::Handled
    }
}

fn install_css() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let css = gtk::CssProvider::new();
        css.load_from_string(
            ".sbircia-book-cover { border-radius: 6px; box-shadow: 0 3px 12px alpha(black, 0.35); }
             .sbircia-book-cover-empty { background: alpha(currentColor, 0.08); box-shadow: none; }
             .sbircia-book-series { color: mix(@purple_3, @window_fg_color, 0.45); font-weight: 600; }
             .sbircia-book-tag { padding: 1px 10px; border-radius: 999px; background: alpha(@blue_3, 0.18); font-size: 0.9em; }
             .sbircia-book-description { line-height: 1.4; }
             .sbircia-book-text { font-family: serif; font-size: 1.08em; line-height: 1.55; }",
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
    fn paths() {
        assert_eq!(resolve("OEBPS/Text", "../Images/c%20over.jpg#x"), "OEBPS/Images/c over.jpg");
        assert_eq!(resolve("", "OEBPS/content.opf"), "OEBPS/content.opf");
        assert_eq!(first_image_src("<div><img alt=\"x\" src=\"../Images/cover.jpg\"/></div>").as_deref(), Some("../Images/cover.jpg"));
        assert_eq!(first_image_src("<svg><image width=\"1\" xlink:href='c.png'/></svg>").as_deref(), Some("c.png"));
    }

    #[test]
    fn metadata() {
        let opf = parse_xml(
            r##"<package version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
                <dc:title>Il nome della rosa</dc:title>
                <dc:creator id="c1">Umberto Eco</dc:creator><meta refines="#c1" property="role">aut</meta>
                <dc:contributor id="c2">Mario Rossi</dc:contributor><meta refines="#c2" property="role">trl</meta>
                <dc:identifier>urn:isbn:9788845278655</dc:identifier>
                <dc:description>&lt;p&gt;Un giallo &lt;b&gt;medievale&lt;/b&gt;.&lt;/p&gt;</dc:description>
                <meta property="belongs-to-collection" id="s">Romanzi</meta><meta refines="#s" property="group-position">1</meta>
            </metadata></package>"##,
        )
        .unwrap();
        let mut book = Book::default();
        read_metadata(opf.child("metadata").unwrap(), &mut book);
        assert_eq!(book.title.as_deref(), Some("Il nome della rosa"));
        assert_eq!(book.authors, ["Umberto Eco"]);
        assert_eq!(book.contributors, ["Mario Rossi (translator)"]);
        assert_eq!(book.identifier.as_deref(), Some("ISBN 9788845278655"));
        assert_eq!(book.description.as_deref(), Some("Un giallo medievale."));
        assert_eq!((book.series.as_deref(), book.series_index.as_deref()), (Some("Romanzi"), Some("1")));
    }
}
