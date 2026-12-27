# sbircia

A quick look at any file in GNOME Nautilus. Select a file, press the **space bar**, and sbircia
shows it: a PDF page by page, a spreadsheet with its sheets, a 3D model you can turn around, a
song with its waveform. Press the space bar again and it is gone.

sbircia replaces GNOME's own previewer, Sushi. It is written in Rust with GTK 4 and libadwaita.

![A Markdown file in sbircia](docs/src/images/markdown.png)

## What it shows

| | |
|---|---|
| Documents | PDF, Markdown, EPUB, MOBI / AZW3, comics (CBZ, CBR, CB7, CBT) |
| Data | CSV / TSV, Excel and OpenDocument spreadsheets, SQLite, JSON, YAML, TOML, XML |
| Media | video, audio with waveform and loudness, images |
| Other | archives (zip, tar, 7z, rar…), 3D models (STL, OBJ, PLY, glTF, 3MF), source code and text |

Anything else gets the system thumbnail or an info card. New formats can be added with a
[script](docs/src/scripts.md) in any language, or a [plugin](docs/src/plugins.md) in Rust.

## Install

On Arch-based systems (CachyOS), with GNOME:

```sh
sudo pacman -S --needed rust gtk4 libadwaita gtksourceview5 libarchive poppler-glib sqlite \
    gst-plugins-good gst-plugins-bad gst-libav unzip
./install.sh             # build and install for the current user, no root needed
./install.sh uninstall   # remove everything: Sushi comes back
```

Details in [Install](docs/src/install.md).

## Documentation

The documentation is an [mdBook](https://rust-lang.github.io/mdBook/) in [docs/](docs/src/SUMMARY.md).
To read it locally:

```sh
sudo pacman -S mdbook
mdbook serve docs --open
```

- [Introduction](docs/src/introduction.md)
- [Getting around](docs/src/usage.md): keys and buttons
- [Formats](docs/src/formats/index.md): what every previewer shows
- [Configuration](docs/src/configuration.md) and [Troubleshooting](docs/src/troubleshooting.md)
- [How a previewer is chosen](docs/src/previewers.md), [Writing a script](docs/src/scripts.md),
  [Writing a plugin](docs/src/plugins.md), [Architecture](docs/src/architecture.md)
- [Roadmap](docs/src/roadmap.md)

## Development

```sh
cargo run -- path/to/file      # open one file directly, without Nautilus
cargo run -- --list            # the plugins and scripts found
cargo test
```

## Licence

[GPL-3.0-or-later](LICENSE).
