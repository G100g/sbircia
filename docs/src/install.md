# Install

sbircia is built from source and installed for your user only: no root needed, and Sushi,
GNOME's previewer, stays installed. Uninstalling brings it back.

## Requirements

On Arch Linux, CachyOS and derivatives:

```sh
sudo pacman -S --needed rust gtk4 libadwaita gtksourceview5 libarchive poppler-glib sqlite \
    gst-plugins-good gst-plugins-bad gst-libav unzip
```

| Package | Used for |
|---|---|
| `gtk4`, `libadwaita`, `gtksourceview5` | the window, the views, text with syntax highlighting |
| `libarchive` | archives, comics and EPUB (already installed: pacman depends on it) |
| `poppler-glib` | PDF |
| `sqlite` | SQLite databases (already installed on most systems) |
| `gst-plugins-*`, `gst-libav` | video and audio codecs (add `gst-plugins-ugly` for a few more formats) |
| `unzip` | the `3mf` script, a fallback for 3MF files |
| `gnome-desktop` (comes with Nautilus) | system thumbnails for formats without a previewer |

3D models need OpenGL, which GTK already provides.

Other distributions need the same libraries under their own names, plus the development
headers where those are separate packages (`-dev`, `-devel`).

## Build and install

```sh
git clone https://github.com/G100g/sbircia.git
cd sbircia
./install.sh
```

`install.sh` builds a release binary and:

- copies it to `~/.local/bin/sbircia`;
- copies the bundled scripts to `~/.local/share/sbircia/scripts/`;
- registers sbircia as Nautilus' previewer for your user
  (`~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service`: the user folder has
  priority over the system one, where Sushi is);
- restarts Nautilus (`nautilus -q`).

Then select a file in Nautilus and press the space bar. If Sushi still opens, log out and back
in.

## Update

```sh
git pull
./install.sh
```

## Uninstall

```sh
./install.sh uninstall
```

This removes the binary, the scripts and the D-Bus registration: Sushi is Nautilus' previewer
again.
