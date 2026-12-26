# sbircia

File previewer for GNOME Nautilus, written in Rust (GTK4 + libadwaita).
It replaces Sushi: select a file in Nautilus, press the **space bar**, and sbircia opens.

Every format is handled by a **previewer**. There are two kinds, chosen with the same rules
(MIME type, extension, priority):

| | Plugin | Script |
|---|---|---|
| What it is | Rust code compiled into sbircia | an external executable (shell, Python, …) with a `script.toml` |
| What it shows | an interactive view: video player, archive browser, … | one image or some text |
| How to add one | write it in `src/plugins/`, rebuild | drop a folder in `~/.local/share/sbircia/scripts/` |
| Examples | `video`, `audio`, `pdf`, `model3d`, `archive` | `3mf` |

Plugins are compiled in, not loaded at runtime: Rust has no stable ABI, so a `.so` plugin would
have to be built with the exact same compiler and gtk-rs versions as sbircia. Scripts cover the
other need: a quick converter for one format, no compiling.

## Requirements (CachyOS / Arch)

```sh
sudo pacman -S --needed rust gtk4 libadwaita gtksourceview5 libarchive \
    gst-plugins-good gst-plugins-bad gst-libav \
    poppler-glib unzip
```

- `gnome-desktop-4`: system thumbnails for formats without a previewer (installed with Nautilus)
- `libarchive`: `archive` plugin (already installed: pacman depends on it)
- `gst-*`: codecs for the `video` and `audio` plugins (add `gst-plugins-ugly` for a few more formats)
- `poppler-glib`: `pdf` plugin
- `unzip`: `3mf` script (now only a fallback for the `model3d` plugin)
- OpenGL (through GTK, nothing to install): `model3d` plugin

## Install

```sh
./install.sh             # build and install for the current user, no root needed
./install.sh uninstall   # remove everything: Sushi comes back
```

What `install.sh` does:

- copies the binary to `~/.local/bin/sbircia`
- copies the bundled scripts to `~/.local/share/sbircia/scripts/`
- creates `~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service`.
  The user D-Bus folder has priority over `/usr/share`: Sushi stays installed but is not used.
- stops the running previewer and Nautilus (`nautilus -q`)

If Nautilus still opens Sushi, log out and back in.

Upgrading from a version where scripts were called plugins: `install.sh` removes the copies it
had installed in `~/.local/share/sbircia/plugins/`. That folder is no longer read; move your own
scripts to `scripts/` and rename `plugin.toml` to `script.toml`.

The `pdf` script is gone (the `pdf` plugin replaced it): `install.sh` deletes the installed copy,
which would otherwise hide the plugin (a script wins over a plugin with the same name).

## Usage

| Key | Action |
|---|---|
| Space / Esc | close the preview |
| ← → ↑ ↓ | previous / next file in Nautilus (`SelectionEvent` signal) |
| Enter | open the file with the default app (**Open** button, top right; its arrow offers "Open with…") |
| F11 / f | fullscreen |
| + / − | zoom (also Ctrl+wheel, pinch, buttons bottom right) |
| 0 / 1 | fit to window / actual size (also double click); drag to pan |

The preview reopens at 900×650 every time, never fullscreen. While you move with the arrows it
keeps the size you gave it. The window is attached to the Nautilus window that opened it
(`window_handle`, through xdg-foreign).

A new preview never takes the keyboard focus: the arrows keep moving through Nautilus until
you click inside the content (a list, a search field). Esc gives them back.

### Video (`video` plugin)

Starts playing right away; the controls appear when you move the mouse.

| Key | Action |
|---|---|
| k / p | play / pause |
| j / l | −10 s / +10 s |
| Shift+← / Shift+→ | −5 s / +5 s |
| Home | back to the start |
| m | mute |

Plain arrows still navigate Nautilus. Playback stops when you move to another file or close
the preview. The window subtitle shows duration and resolution.

### Audio (`audio` plugin)

MP3, FLAC, Ogg Vorbis, Opus, AAC / ALAC, WAV, AIFF, Monkey's Audio, WavPack, DSD… whatever
GStreamer plays.

- Cover art, title, artist, album, year, and the format line (codec, sample rate, bit depth,
  channels, bitrate). The **info** button (ⓘ in the header bar) lists every tag (track, disc, genre, composer,
  BPM, key, label, ISRC, ReplayGain, encoder, comment) and the tag formats in the file.
- A waveform of the whole track, filled in while the file is decoded in a worker thread; click
  or drag on it to seek. It is normalized to the track's peak, so quiet recordings stay readable.
- Loudness (EBU R128), in the info popover only: integrated LUFS, loudness range, true peak. The
  true peak is highlighted above −1 dBTP (it will likely clip after lossy encoding).
- Playback starts at once, with the same keys as the video plugin: k / p play-pause, m mute,
  j / l −10 / +10 s, Shift+← / Shift+→ −5 / +5 s, Home back to the start.

Tags come from `lofty`; decoding for the waveform and the loudness uses GStreamer (the same
backend that plays the file) and `ebur128`. A 40-second FLAC is analysed in well under a second
(release build).

### Archives (`archive` plugin)

zip, 7z, rar, tar.\*, iso, deb, cpio, jar, apk: a tree of the content with size and date,
sortable columns, search.

Documents that are zip files inside (ODT, DOCX, EPUB, Keynote, OpenRaster…) are *not* opened
as archives: they get their own previewer or the system thumbnail (see below).

| Action | How |
|---|---|
| open a file with its default app | double click or Enter on the row |
| Open with… / Extract… | the ⋮ button on the row, or right click |
| extract a folder | ⋮ → Extract folder… |
| extract everything | **Estrai tutto…** in the header bar (creates a folder named after the archive) |
| search | Ctrl+F or `/`; Enter or ↓ moves to the results |
| keyboard in the list | click a row: ↑ ↓ move, → expands, ← collapses or goes to the parent folder, Esc gives the arrows back to Nautilus |

- Opened files are extracted to `~/.cache/sbircia/extract/`; copies older than 24 hours are deleted.
- Extraction never overwrites: if the name exists it uses `name (2)`.
- Entries with `..` or an absolute path inside the archive are skipped.
- Password-protected archives are not supported yet.

### PDF (`pdf` plugin)

Every page, one below the other, fit to the window width, rendered by poppler at the
screen's pixel density.

| Key | Action |
|---|---|
| PgDown / PgUp | next / previous page |
| Home / End | first / last page |
| Shift+↓ / Shift+↑ | scroll a little (the mouse wheel and touchpad scroll as usual) |

- The header bar shows the current page (with the document's own page label, if it has one)
  and an **info** button: title, author, creator app, dates, paper size (name, mm and pt),
  PDF version and PDF/A or PDF/X conformance, web optimization, security restrictions,
  JavaScript, attachments, digital signatures, and the fonts with whether they are embedded.
  Fonts that are not embedded are listed first and highlighted: they print differently elsewhere.
- Password-protected documents ask for the password in the window.
- Pages are rendered by a worker thread only when they come into view; pages far from the view
  are dropped, so a thousand-page document uses as much memory as a short one.
- No zoom yet (on hold, see below), no text selection or search.

### 3D models (`model3d` plugin)

STL, OBJ, PLY, glTF/GLB, 3MF: the model, shaded, that you can turn around, and its numbers.

| Action | How |
|---|---|
| rotate | drag, or Shift+← → ↑ ↓ |
| pan | Shift+drag, or drag with the right / middle button |
| zoom | wheel, pinch, + / − |
| reset the view | double click, `r` or Home |
| switch the up axis (Y / Z) | `u` |

- The subtitle shows the size and the triangle count; the **info** button adds volume,
  surface area, vertices, objects, and whether the mesh is **closed**: open edges (holes) and
  non-manifold edges are counted and highlighted, because such a mesh does not print well.
- Units: 3MF and glTF say what they use; STL, OBJ and PLY do not, and millimetres are assumed.
- STL, PLY and 3MF are shown Z-up (3D printing, CAD), OBJ and glTF Y-up.
- 3MF: components and objects in separate `.model` files (the production extension, as Bambu
  Studio and OrcaSlicer save them), transforms, colours of base materials and colour groups,
  title / designer / application metadata. Per-triangle painting is not shown.
- OBJ colours come from the `.mtl` file when it sits next to it; glTF uses the base colour of
  each material. Textures are not loaded.
- Loading runs in a worker thread: 2 million triangles take about a second, with about 300 MB at
  the peak. Meshes above 30 million triangles are refused.
- Without OpenGL the plugin shows the numbers instead of the model. If the plugin fails, the
  `3mf` script (the plate thumbnail saved by the slicer) is tried.

### E-books (`epub` plugin)

EPUB 2 and 3: the cover, title, authors, series, publisher, year and language, subjects as tags,
the description, the table of contents and the beginning of the text (as plain text: sbircia
has no web engine). The **info** button adds identifier (ISBN), contributors with their role,
dates, rights, EPUB version and the number of chapters. PgUp / PgDown scroll.

- Covers are found the EPUB 3 way (`cover-image`), the EPUB 2 way (`<meta name="cover">`), or
  as the image of a cover page; the table of contents comes from the navigation document or
  the NCX; series from `belongs-to-collection` or Calibre's metadata.
- Short pages at the start (cover, title page) are skipped for the excerpt. A book with DRM
  shows its metadata and says so; its text is not shown.
- Two passes over the zip with libarchive (no extra dependency): small files first, then the
  cover, the navigation document and the first chapters.

### Kindle books (`mobi` plugin)

MOBI, AZW and AZW3 (KF8), shown on the same page as an EPUB: cover, title, authors, publisher,
year, language, subjects, description, table of contents and the beginning of the text. The
**info** button adds ISBN, contributors, date, rights and the format (MOBI 6, KF8, or both in
one file).

- The file is a Palm database read directly, no dependency: only the headers, the cover
  record, the table of contents (the NCX index, or the contents page named by the MOBI 6
  guide) and the first 192 KB of text are read, a few milliseconds even for a long book.
- Text compressed with PalmDOC or HUFF/CDIC. DRM encrypts only the text: metadata, cover and
  table of contents are still shown. KFX and Topaz, Amazon's other formats, are not supported.

### Comics (`comics` plugin)

CBZ, CBR, CB7, CBT: one page at a time, with the series and issue number in the subtitle and
the ComicInfo.xml metadata (writer, artists, publisher, date, summary…) in the **info** button.

| Action | How |
|---|---|
| next / previous page | PgDown / PgUp, the buttons, a click on the right / left third of the page |
| first / last page | Home / End |
| jump to a page | the slider |

- Pages are image files in natural order (`p2` before `p10`), whatever their order in the
  archive. Manga marked right-to-left in ComicInfo.xml read from right to left.
- A worker thread reads the pages: a few at a time around the one asked for, so a solid RAR or
  7z is not decompressed from the start for every page; at most 96 MB of raw pages and three
  decoded pages are kept.

### Structured data (`structured` plugin)

JSON, YAML, TOML and XML as a tree you can fold, with every value in a coloured tag by type
(strings, numbers, booleans, null, dates; objects and arrays with their size). XML elements are
tags, attributes `@name` rows, an element with only text becomes a plain value.

| Action | How |
|---|---|
| expand / collapse | click the arrow, Enter, → / ← |
| search keys and values | Ctrl+F or `/` (results show their path) |
| copy the value / the path | right click, Ctrl+C / Ctrl+Shift+C |
| text of the file | the second button in the header bar |

- Paths are `a.b[3].c` (JSON, YAML, TOML) or `/catalog/book[2]/@id` (XML). Copying an object
  or an array gives it as pretty JSON.
- A file that does not parse opens in the text view at the line of the error, with the message
  above it.
- A minified JSON (one long line) is shown pretty-printed in the text view.
- Built for big files: the file is parsed once in a worker thread into a flat arena (24 bytes a
  value, repeated keys stored once); rows exist only on screen, and containers with more than
  1000 children are split into groups (`[0 … 999]`). A 48 MB JSON with 3.4 million values
  opens in about 0.35 s (release build) and takes about 115 MB; search takes about 50 ms.
  Above 64 MB the built-in text viewer is used.
- YAML: anchors and aliases (an alias shows the anchored value), several documents in a file,
  YAML 1.2 types. Parsers: `serde_json`, `toml`, `saphyr-parser`, `quick-xml`.

### Markdown (`markdown` plugin)

Markdown (GitHub flavour) rendered natively, without a web engine: headings, emphasis, links,
lists and task lists, quotes and GitHub alerts (`> [!NOTE]`), tables, footnotes, definition
lists, front matter. Code blocks are highlighted (GtkSourceView) and have a copy button; local
images are shown, remote ones are not fetched (a preview does not go online) and show their alt
text. The subtitle has the word count and the reading time.

| Action | How |
|---|---|
| jump to a heading | the list button in the header bar |
| follow a link | click (`#anchors` jump to the heading, other links open in their application) |
| text of the file | the third button in the header bar |

- The text is a `gtk::TextView` with tags, centred in a column of reading width; code blocks,
  tables, images and rules are widgets anchored in it. Past 150 of them blocks become styled
  text (a highlighted code view costs memory). A README renders in a few milliseconds; a
  2.5 MB file in about 0.6 s and 150 MB. Above 8 MB the built-in text viewer is used.
- HTML inside Markdown: `<img>` (with its `width`) and `<br>` are understood, other tags are
  dropped and their text kept. Parser: `pulldown-cmark`.

### Tables (`tables` plugin)

CSV and TSV, spreadsheets (xlsx, xlsm, xlsb, xls, ods) and SQLite databases in a table with
row numbers and column titles; numbers are right-aligned. The bar at the bottom says how many
rows and columns there are.

| Action | How |
|---|---|
| select a cell | click; arrows, Tab, Page Up / Down, Home / End move it; Escape clears it |
| copy the cell | double click, Ctrl+C, or right click → *Copia valore* |
| copy the row (tab separated) | Ctrl+Shift+C, or right click → *Copia riga* |
| text of a CSV / schema of a database | the second button in the header bar |

- CSV: the encoding (UTF-8, UTF-16 with BOM, else Windows-1252), the delimiter (`,` `;` tab
  `|`, chosen by how evenly it splits the first lines) and the header row (distinct titles over
  numbers, or shorter than the values) are guessed; the bar shows what was found. Up to 2
  million rows; a million rows of five columns open in about 0.2 s.
- Spreadsheets: one tab per sheet at the bottom (hidden sheets in italics), each read when it
  is first shown; when the tabs do not fit, arrows at their sides (or the mouse wheel) scroll
  them; values only, as the file stores them (formula results, dates as
  `2024-03-01`, errors dimmed). An xlsx sheet is streamed (calamine), so a huge one stops at
  the row limit without being loaded whole. Without a header row the columns are lettered
  like in the spreadsheet, and rows keep their numbers in the sheet.
- SQLite: tables and views on the side, with the row counts of the tables (counted in the
  background), the first 100,000 rows of the selected one, NULL and BLOB dimmed. The database
  is opened read-only with `immutable=1`: a preview never writes a WAL file, a journal or a
  lock. Uses the system `libsqlite3`.
- The table is one string with the cell offsets (4 bytes a cell beside the text) and rows
  exist only on screen, so a million rows scroll like ten.

## Commands

```sh
sbircia --list                 # plugins and scripts found, with priority and origin
sbircia file.3mf               # open one file directly, without Nautilus (development)
SBIRCIA_SCRIPT_PATH=./scripts cargo run -- file.3mf   # try the scripts of the repo
```

Service logs: `journalctl --user -f` (or stop the running one with `pkill -x sbircia` and start
`sbircia` from a terminal).

## Configuration

`~/.config/sbircia/config.toml` (optional):

```toml
# Turn previewers off by name (plugins or scripts).
disabled = ["video", "pdf"]
```

## How a previewer is chosen

1. All previewers that accept the file (MIME type or extension) are tried by priority, highest first.
2. The first that succeeds wins. An error, a timeout or invalid output moves on to the next one.
3. Then the built-in renderers: images (GdkTexture), text (GtkSourceView).
4. Then the **system thumbnail**, the same picture Nautilus shows in its grid (see below).
5. Last, an info card with the file type, size, date, and the errors of every previewer that failed.

A MIME type in a manifest also matches its subtypes ("text/plain" matches "text/x-python"),
unless the previewer sets `subtypes = false`: the `archive` plugin does, because ODT, DOCX and
EPUB are subtypes of `application/zip` but an archive browser is not a preview of a document.

### System thumbnails

When no previewer knows a format, sbircia shows its thumbnail, with type, size and date below.
It uses GNOME's thumbnail factory (`libgnome-desktop-4`, the library Nautilus uses), so:

- a thumbnail already in `~/.cache/thumbnails` is shown at once (the largest available, only if
  it matches the file's modification time);
- otherwise, if a thumbnailer is installed for the type (`/usr/share/thumbnailers/*.thumbnailer`:
  FreeCAD, f3d, LibreOffice / gsf-office, ffmpegthumbnailer, Papers, glycin…), it runs in the
  same `bwrap` sandbox Nautilus uses, and the result is saved in the shared cache, Nautilus
  included;
- a failed attempt is remembered (like Nautilus does) until the file changes.

So any format that has a thumbnailer gets a preview in sbircia, with no code in sbircia.
Without `libgnome-desktop-4` (it comes with Nautilus) this step is skipped.

Names are unique. A script with the same `name` as a plugin replaces it. A script in
`~/.local/share` replaces a system one with the same name.

## Writing a script

```
~/.local/share/sbircia/scripts/
└── myformat/
    ├── script.toml
    └── preview.sh
```

```toml
name = "myformat"                               # same name as a plugin = replaces it
mime = ["application/x-myformat", "text/*"]     # exact, parent types, or prefix/*
extensions = ["mfm"]                            # optional, useful when the MIME type is unknown
priority = 50                                   # higher = tried first (default 50)
subtypes = true                                 # false: only the listed MIME types, not subtypes
exec = ["./preview.sh", "%i", "%s"]             # %i path, %u URI, %m MIME type, %s size (px)
timeout_ms = 5000                               # default 5000
```

The script runs in its own folder. **Protocol:** it writes **one line of JSON** on stdout
(the header), then the data.

| Header | Data after the line |
|---|---|
| `{"kind":"image"}` | PNG, JPEG or TIFF bytes |
| `{"kind":"text","lang":"json"}` | UTF-8 text; `lang` = GtkSourceView language id, optional |
| `{"kind":"markdown"}` | Markdown text (shown with syntax highlighting for now) |
| `{"kind":"error","message":"..."}` | nothing; sbircia tries the next previewer |

A non-zero exit code, a timeout or invalid output have the same effect as `error`.
The process is killed if the user moves to another file before it finishes.

Minimal example (preview of a `.gcode` file: its first lines):

```sh
#!/bin/sh
printf '{"kind":"text","lang":"gcode"}\n'
head -n 80 "$1"
```

Search path (first match of a name wins): `$SBIRCIA_SCRIPT_PATH` (folders separated by `:`),
then `$XDG_DATA_HOME/sbircia/scripts`, then `$XDG_DATA_DIRS/sbircia/scripts`
(e.g. `/usr/share/sbircia/scripts`).

## Writing a plugin

A plugin implements `Plugin` (`src/plugins/mod.rs`) and returns a `View` (`src/view.rs`):

```rust
pub trait Plugin {
    fn manifest(&self) -> Manifest;   // name, MIME types, extensions, priority
    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>>;
}

pub trait View {
    fn widget(&self) -> gtk::Widget;                                 // the content
    fn header_widgets(&self) -> Vec<gtk::Widget> { vec![] }          // extra header bar buttons
    fn description(&self) -> Option<String> { None }                 // subtitle ("3:24 · 1920×1080")
    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult { KeyResult::Ignored }
    fn unload(&self) {}                                              // stop playback, workers, …
}
```

1. Create `src/plugins/myformat.rs` with a type that implements `Plugin`.
2. Add `mod myformat;` and the type to `all()` in `src/plugins/mod.rs`.

Rules:

- `load` runs on the GTK thread. Put heavy work (decoding, reading an archive) in
  `gio::spawn_blocking` and build the widgets when it returns.
- An error from `load` means "try the next previewer", exactly like a failing script; the
  message ends up in the info card if nobody succeeds.
- `Host` is what the view may ask of the window: the parent for dialogs (`host.window()`),
  toasts (`host.toast()`, `host.notify()`), the focus (`host.has_focus_in()`,
  `host.release_focus()`).
- `key_pressed` sees every key **before** the window shortcuts:
  - `Handled`: the view used it, nobody else sees it;
  - `PassThrough`: GTK delivers it to the focused widget, the window shortcuts are skipped
    (this is how the archive search field can receive `f` without going fullscreen);
  - `Ignored`: the window shortcuts apply (arrows = next file, Enter = open, …).
- `unload` is called when the view leaves the window: another file, or the window is hidden.
  A video must stop there.
- Do not grab the focus when the view is created: the arrows belong to Nautilus until the user
  clicks the content.

## Bundled previewers

| Name | Kind | Formats | How |
|---|---|---|---|
| `video` | plugin | `video/*` | `gtk::Video` + `gtk::MediaFile` (GTK's GStreamer backend, graphics offload) |
| `audio` | plugin | `audio/*` | cover, tags, waveform, EBU R128 loudness (lofty, GStreamer, ebur128) |
| `pdf` | plugin | PDF | every page, properties and fonts (poppler-rs, worker thread) |
| `epub` | plugin | EPUB 2 and 3 | cover, metadata, table of contents, first page of text |
| `mobi` | plugin | MOBI, AZW, AZW3 | cover, metadata, table of contents, first page of text |
| `comics` | plugin | CBZ, CBR, CB7, CBT | page by page, ComicInfo.xml metadata, worker thread |
| `structured` | plugin | JSON, YAML, TOML, XML | collapsible tree, search, copy value / path, text view |
| `markdown` | plugin | Markdown | native rendering, highlighted code, table of contents, text view |
| `tables` | plugin | CSV, TSV, xlsx, xls, ods, SQLite | table with cell copy, sheet tabs, database tables and schema |
| `archive` | plugin | zip, 7z, rar, tar.\*, iso, deb, cpio | tree browser, open and extract (libarchive through a small FFI) |
| `model3d` | plugin | STL, OBJ, PLY, glTF/GLB, 3MF | `gtk::GLArea` + `glow`, size, volume, closed-mesh check |
| `3mf` | script | 3MF from Bambu Studio, OrcaSlicer, PrusaSlicer | extracts `Metadata/plate_1.png` (fallback for `model3d`) |

## Architecture

```
Nautilus ──D-Bus──> dbus.rs       org.gnome.NautilusPreviewer2: ShowFile, Close, Visible, SelectionEvent
                       │
                   window.rs      adw window, hidden instead of destroyed; cancels the previous job;
                       │          one View at a time, unload() when it changes; keys go to the view first
                     view.rs      View trait, KeyResult, Host
                       │
                   render.rs      resolve(): previewers by priority → built-ins → thumbnail → info card
                       │          thumbnail.rs  system thumbnails (libgnome-desktop-4, loaded at runtime)
                       │
                 registry.rs      previewers = plugins + scripts; matching, overrides, config.toml
                  │        │
       plugins/mod.rs    scripts.rs     script discovery, process (gio::Subprocess), timeout,
       ├ video.rs                       kill when the user moves on, output parsing
       ├ audio/  (mod.rs view and tags, analysis.rs decoding, waveform.rs widget)
       ├ pdf.rs
       ├ model3d/  (mod.rs view and camera, load.rs parsers and statistics, gl.rs renderer)
       ├ books/  (mod.rs shared XML/HTML helpers, epub.rs, mobi.rs, comics.rs)
       ├ structured/  (mod.rs tree view, doc.rs arena, parse.rs JSON/YAML/TOML/XML)
       ├ markdown/  (mod.rs view, links and table of contents, render.rs Markdown to text tags)
       ├ tables/  (mod.rs views, grid.rs table widget, table.rs cells, delimited.rs, sheets.rs, sqlite.rs)
       └ archive/  (mod.rs UI, libarchive.rs FFI)
                     zoom.rs      zoomable image view (images from scripts and the built-in renderer)
```

The D-Bus interface follows Nautilus' `src/nautilus-previewer.c`:
`ShowFile(s uri, s window_handle, b close_if_already_visible, s activation_token)`.
Very old Nautilus versions use `ShowFile(ssb)` and are not supported.

## Limits and next steps

- Zoom is on hold, for images and PDF. The `pdf` plugin renders at the screen's density, so a
  zoom only needs to change its scale and render again.
- PDF: text selection and search (poppler has both: `Page::find_text`, `Page::text_for_area`),
  thumbnails sidebar, links.
- A view cannot update the window subtitle after it is shown (a PDF unlocked with its password
  keeps "protetto da password" until the next file).
- Scripts are not sandboxed: they run with your permissions. Next step: `bwrap`, like GNOME
  thumbnailers.
- No result cache (suggested key: path + mtime).
- 3D models: 3MF per-triangle colours, textures, plates of a 3MF one by one, a ground grid.
- More previewers: see the issues on GitHub, one per format.
- Archives: passwords; preview the selected entry inside sbircia (with the same previewers)
  instead of opening it in another app.
- Nautilus signals `NavigateTo` (Enter on a folder), `Rename`, `Trash`: defined, not sent yet.
- The service stays alive after the first use; it could exit after N minutes of inactivity.
