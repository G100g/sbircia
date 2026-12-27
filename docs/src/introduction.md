# sbircia

**A quick look at any file in GNOME Nautilus.** Select a file, press the space bar, and
sbircia shows it: a PDF page by page, a spreadsheet with its sheets, a 3D model you can turn
around, a song with its waveform, a comic page by page. Press the space bar again and it is
gone.

![A Markdown file in sbircia](images/markdown.png)

sbircia replaces GNOME's own previewer, Sushi, and goes further: it is made for people who
work with files, not just open them. A designer checks the fonts embedded in a PDF, a
musician the loudness of a master, a maker whether a mesh is closed before printing it, an
analyst the columns of a CSV, a developer the tree of a JSON file.

## What it shows

| | |
|---|---|
| **Documents** | PDF, Markdown, EPUB, MOBI / AZW3, comics (CBZ, CBR, CB7) |
| **Data** | CSV / TSV, Excel and OpenDocument spreadsheets, SQLite, JSON, YAML, TOML, XML |
| **Media** | video, audio with cover, tags, waveform and loudness |
| **3D** | STL, OBJ, PLY, glTF / GLB, 3MF |
| **Archives** | zip, 7z, rar, tar, iso, deb… browse, open and extract single files |
| **Everything else** | images, text with syntax highlighting, and the system thumbnail of any format a thumbnailer knows |

See [Formats](formats/index.md) for each one.

## Fast, and out of the way

- **Instant.** Heavy work (decoding, parsing, rendering pages) runs in worker threads, and
  only what is on screen exists: a million-row CSV opens in a fifth of a second, a thousand-page
  PDF uses the memory of a short one.
- **Read-only, always.** A preview never changes a file: databases are opened immutable,
  archives are listed without extracting them, nothing is written next to your files.
- **Offline.** A preview never goes online: remote images in a Markdown file are not fetched.
- **The keyboard stays with Nautilus.** The arrow keys keep moving through your files while
  the preview follows; click inside the preview to use its own keys.

## Extensible

Every format is handled by a **previewer**. Most are **plugins**, Rust code built into
sbircia. Anyone can add a format with a **script**: a small program, in any language, that
prints an image or some text. Drop it in a folder and sbircia uses it. See
[Writing a script](scripts.md).

> **Note.** sbircia is young. It is developed and tested on Arch-based systems (CachyOS) with
> GNOME 51. Its interface is in English and Italian; other languages can be added with a
> `.po` file (see [Translating](translating.md)).
