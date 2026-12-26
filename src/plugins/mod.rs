//! Plugins: Rust code compiled into sbircia that builds an interactive `View`.
//!
//! To add one: write a type implementing `Plugin` in this folder and list it in `all()`.
//! Plugins and scripts are matched with the same rules (see `crate::registry`).

mod archive;
mod audio;
mod books;
mod markdown;
mod model3d;
mod pdf;
mod structured;
mod tables;
mod video;

use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, View};
use std::future::Future;
use std::pin::Pin;

pub type LocalBoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

pub trait Plugin {
    /// Name, MIME types, extensions, priority.
    fn manifest(&self) -> Manifest;

    /// Build the view for `meta`. An error means "try the next previewer" (and is shown
    /// in the info card if nobody succeeds), exactly like a failing script.
    /// This runs on the GTK thread: heavy work belongs in `gio::spawn_blocking`.
    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>>;
}

/// Every plugin compiled into sbircia.
pub fn all() -> Vec<Box<dyn Plugin>> {
    vec![Box::new(video::VideoPlugin), Box::new(audio::AudioPlugin), Box::new(pdf::PdfPlugin), Box::new(model3d::Model3dPlugin), Box::new(books::EpubPlugin), Box::new(books::MobiPlugin), Box::new(books::ComicsPlugin), Box::new(markdown::MarkdownPlugin), Box::new(structured::StructuredPlugin), Box::new(tables::TablesPlugin), Box::new(archive::ArchivePlugin)]
}

const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž',
    'Ÿ',
];

/// Windows-1252 (the usual "ANSI" of old Windows files) to text.
pub(crate) fn cp1252(b: &[u8]) -> String {
    b.iter().map(|&c| if (0x80..0xA0).contains(&c) { CP1252[(c - 0x80) as usize] } else { c as char }).collect()
}
