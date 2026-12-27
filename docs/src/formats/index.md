# Formats

| Previewer | Formats | What you get |
|---|---|---|
| [`video`](media.md#video) | every video GStreamer plays | playback, keyboard seeking |
| [`audio`](media.md#audio) | MP3, FLAC, Ogg, Opus, AAC, ALAC, WAV, AIFF, DSD… | cover, tags, waveform, loudness (EBU R128) |
| [`pdf`](pdf.md) | PDF | every page, fonts and their embedding, paper size, conformance |
| [`epub`](books.md#e-books) | EPUB 2 and 3 | cover, metadata, table of contents, opening text |
| [`mobi`](books.md#kindle-books) | MOBI, AZW, AZW3 | cover, metadata, table of contents, opening text |
| [`comics`](books.md#comics) | CBZ, CBR, CB7, CBT | page by page, ComicInfo metadata |
| [`markdown`](markdown.md) | Markdown | rendered text, highlighted code, tables, table of contents |
| [`tables`](tables.md) | CSV, TSV, xlsx, xls, xlsb, ods, SQLite | table with cell copy, sheets, database tables and schema |
| [`structured`](structured.md) | JSON, YAML, TOML, XML | collapsible tree, search, copy values and paths |
| [`archive`](archives.md) | zip, 7z, rar, tar.\*, iso, deb, cpio, jar, apk | browse, search, open and extract single files |
| [`model3d`](models3d.md) | STL, OBJ, PLY, glTF / GLB, 3MF | the model to turn around, size, volume, closed-mesh check |
| [`3mf`](models3d.md#the-3mf-script) | 3MF from slicers | the plate thumbnail (a script, fallback for `model3d`) |
| [built in](fallback.md) | images, text | zoomable images, text with syntax highlighting |
| [system thumbnail](fallback.md#system-thumbnails) | anything a thumbnailer knows | the picture Nautilus shows in its grid |

All of these are on by default; any of them can be turned off in the
[configuration](../configuration.md).
