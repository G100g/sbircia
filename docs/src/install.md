# Install

sbircia needs GNOME Files (Nautilus). Install the package for your distribution, then turn
sbircia on for your user:

```sh
sbircia --enable
```

From now on, select a file in Files and press the space bar. Sushi, GNOME's own previewer,
stays installed: `sbircia --disable` brings it back.

`--enable` writes `~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service`. D-Bus
reads the user folder before the system one, where Sushi's file is, so the change is for your
user only and needs no root. Every user who wants sbircia runs it once.

## CachyOS, Arch Linux, Manjaro

sbircia is in the [AUR](https://aur.archlinux.org/packages/sbircia):

```sh
paru -S sbircia          # or: yay -S sbircia
sbircia --enable
```

`sbircia-git` builds the latest code from the main branch instead of the latest release.

More video and audio formats: `sudo pacman -S gst-plugins-bad gst-plugins-ugly gst-libav`.

## Fedora

sbircia is on [Copr](https://copr.fedorainfracloud.org/coprs/g100g/sbircia/), Fedora's service
for packages built outside the main repositories:

```sh
sudo dnf copr enable g100g/sbircia
sudo dnf install sbircia
sbircia --enable
```

Updates come with the rest of the system (`sudo dnf upgrade`).

More video and audio formats: `sudo dnf install gstreamer1-plugins-bad-free
gstreamer1-plugin-libav`; for the formats Fedora does not ship, enable
[RPM Fusion](https://rpmfusion.org/Configuration).

## Ubuntu and Debian

Packages for **Ubuntu 26.04 LTS** and **Debian 13** are attached to every
[release](https://github.com/G100g/sbircia/releases), for `amd64` and `arm64`. On Ubuntu:

```sh
wget https://github.com/G100g/sbircia/releases/latest/download/sbircia_ubuntu26.04_amd64.deb
sudo apt install ./sbircia_ubuntu26.04_amd64.deb
sbircia --enable
```

On Debian 13 the file is `sbircia_debian13_amd64.deb`; on ARM, replace `amd64` with `arm64`.
apt installs the libraries sbircia needs.

These packages do not update themselves: download the new one when a release comes out and
install it the same way.

More video and audio formats: `sudo apt install gstreamer1.0-plugins-bad gstreamer1.0-libav`.

## Other distributions: from source

sbircia needs Rust 1.92 or later (install it with [rustup](https://rustup.rs) if your
distribution's is older), GTK 4.14, libadwaita 1.4, GtkSourceView 5, Poppler 24.12 with its GLib
bindings, GStreamer, libarchive, SQLite and gettext, with their development files:

| Distribution | Packages |
|---|---|
| Arch | `rust gtk4 libadwaita gtksourceview5 poppler-glib gstreamer gst-plugins-base-libs gst-plugins-good libarchive sqlite gettext` |
| Fedora | `cargo gtk4-devel libadwaita-devel gtksourceview5-devel poppler-glib-devel gstreamer1-devel gstreamer1-plugins-base-devel gstreamer1-plugins-good libarchive-devel sqlite-devel gettext` |
| Debian, Ubuntu | `build-essential pkg-config libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev libpoppler-glib-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good libarchive-dev libsqlite3-dev gettext` |

Then build and install for your user:

```sh
git clone https://github.com/G100g/sbircia.git
cd sbircia
./install.sh
```

`install.sh` builds a release binary, installs it in `~/.local` (no root needed) and runs
`sbircia --enable`:

| File | Where |
|---|---|
| the program | `~/.local/bin/sbircia` |
| the bundled scripts | `~/.local/share/sbircia/scripts/` |
| translations | `~/.local/share/locale/<language>/LC_MESSAGES/sbircia.mo` |

To update: `git pull && ./install.sh`. To remove everything and go back to Sushi:
`./install.sh uninstall`.

For a system-wide install, or to build a package:

```sh
cargo build --release --locked
sudo ./install.sh --prefix /usr/local --no-build
```

This installs the files only; each user then runs `sbircia --enable`.

## What else it uses

| Package | Used for |
|---|---|
| GStreamer plugins (`good`, and `bad`, `ugly`, `libav` for more formats) | video and audio |
| `unzip` | the `3mf` script, a fallback for 3MF files |
| `gnome-desktop` (comes with Files) | system thumbnails for formats without a previewer |

3D models need OpenGL, which GTK already provides.

## Uninstall

First give the previewer back to Sushi, as each user who enabled sbircia:

```sh
sbircia --disable
```

Then remove the package (`sudo pacman -R sbircia`, `sudo dnf remove sbircia`,
`sudo apt remove sbircia`), or run `./install.sh uninstall` for an install from source.

If you remove the package first, Files shows no previews at all: see
[Troubleshooting](troubleshooting.md#files-shows-no-previews-at-all-after-removing-sbircia).
