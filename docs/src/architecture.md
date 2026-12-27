# Architecture

```
Nautilus ──D-Bus──> dbus.rs       org.gnome.NautilusPreviewer2: ShowFile, Close, Visible, SelectionEvent
                       │
                   window.rs      adw window, hidden instead of destroyed; cancels the previous job;
                       │          one View at a time, unload() when it changes; keys go to the view first
                     view.rs      View trait, KeyResult, Host
                       │
                   render.rs      resolve(): previewers by priority → built-ins → thumbnail → info card
                       │          thumbnail.rs  system thumbnails (libgnome-desktop-4, loaded at run time)
                       │
                 registry.rs      previewers = plugins + scripts; matching, overrides, config.toml
                  │        │
       plugins/mod.rs    scripts.rs     script discovery, process (gio::Subprocess), timeout,
       ├ video.rs                       stopped when the user moves on, output parsing
       ├ audio/       view and tags, decoding, waveform widget
       ├ pdf.rs
       ├ books/       shared XML and HTML helpers, epub.rs, mobi.rs, comics.rs
       ├ markdown/    view, links and table of contents; render.rs: Markdown to text tags
       ├ tables/      views, grid widget, compact table, CSV, spreadsheets, SQLite
       ├ structured/  tree view, flat arena, JSON / YAML / TOML / XML parsers
       ├ model3d/     view and camera, parsers and statistics, OpenGL renderer
       └ archive/     tree view, libarchive bindings
                     zoom.rs      zoomable image view (images from scripts and the built-in view)
```

## Talking to Nautilus

sbircia is a D-Bus service with the name Nautilus looks for, `org.gnome.NautilusPreviewer`;
D-Bus starts it the first time it is needed. The interface follows Nautilus'
`src/nautilus-previewer.c`:
`ShowFile(s uri, s window_handle, b close_if_already_visible, s activation_token)`.
Very old Nautilus versions use `ShowFile(ssb)` and are not supported.

The window handle lets the preview attach to the Nautilus window that opened it (through
xdg-foreign on Wayland). When the user moves with the arrows, Nautilus calls `ShowFile`
again; sbircia emits `SelectionEvent` when the arrows are pressed in its own window.

## One file at a time

Each `ShowFile` cancels whatever the previous one was still loading. The window keeps one
view at a time and calls its `unload()` when it changes, so a video stops, workers end and
memory goes back.

## Dependencies

GTK 4 and libadwaita through gtk-rs; GtkSourceView; GStreamer; poppler; libarchive (through a
small binding written for sbircia); `lofty` and `ebur128` for audio; `glow` for OpenGL;
`csv`, `calamine` and `rusqlite` for tables; `serde_json`, `toml`, `saphyr-parser` and
`quick-xml` for structured data; `pulldown-cmark` for Markdown.
