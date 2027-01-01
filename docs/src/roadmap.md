# Roadmap

What is missing or planned. Each new format has an issue on
[GitHub](https://github.com/G100g/sbircia/issues).

## Next formats

Fonts, colour palettes, camera RAW and layered images (PSD, Krita, XCF), office documents,
e-mail, contacts and calendars, certificates, software packages, executables, GPS tracks,
CAD drawings (DXF), building models (IFC), MIDI and DAW projects, folders.

## Improvements

- **Packages**: AUR, Copr and `.deb` from version 0.1.0 ([#25](https://github.com/G100g/sbircia/issues/25)); later perhaps an apt repository or PPA, so that Ubuntu and Debian get updates.
- **Translations**: English and Italian for now; hosting the translations on a platform
  (Weblate, or GNOME's Damned Lies) once sbircia is packaged. See [Translating](translating.md).
- **PDF**: zoom, text selection and search, a thumbnails sidebar, links.
- **Images**: histogram, colour profile, EXIF, print size.
- **Archives**: password-protected archives; previewing a file inside an archive in sbircia
  itself, with the same previewers.
- **3D models**: colours painted on triangles and textures, 3MF plates one by one, a ground
  grid.
- **Scripts**: run them in a sandbox (`bwrap`), as GNOME does for thumbnailers; render
  Markdown output with the Markdown previewer.
- **Window**: a view cannot change the subtitle after it is shown (a PDF unlocked with its
  password still says it is protected); a shared panel for the details of any file.
- **Nautilus**: the `NavigateTo`, `Rename` and `Trash` signals are defined but not sent yet.
- **Cache**: results are not cached yet (a key could be path + modification time).
- **Service**: it stays alive after the first preview; it could exit after some minutes of
  inactivity.
