//! Information about the file to preview.

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct FileMeta {
    pub path: PathBuf,
    pub uri: String,
    pub name: String,
    /// GIO content type (on Linux it is the MIME type, e.g. "text/x-python").
    pub content_type: String,
    pub mime: String,
    pub size: u64,
    /// Lowercase extension without the dot ("3mf"), or "".
    pub extension: String,
    /// Last modification, Unix seconds (0 if unknown).
    pub mtime: i64,
}

impl FileMeta {
    pub async fn query(file: &gio::File) -> anyhow::Result<Self> {
        let path = file
            .path()
            .ok_or_else(|| anyhow::anyhow!("only local files are supported"))?;

        let info = file
            .query_info_future(
                "standard::content-type,standard::display-name,standard::size,time::modified",
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await?;

        let content_type = info
            .content_type()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "application/octet-stream".into());
        let mime = gio::content_type_get_mime_type(&content_type)
            .map(|s| s.to_string())
            .unwrap_or_else(|| content_type.clone());
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        Ok(Self {
            uri: file.uri().to_string(),
            name: info.display_name().to_string(),
            size: info.size().max(0) as u64,
            mtime: info.modification_date_time().map(|d| d.to_unix()).unwrap_or(0),
            path,
            content_type,
            mime,
            extension,
        })
    }
}
