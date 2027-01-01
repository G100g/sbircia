# Samples

Files of every format sbircia previews, for a quick look after a change: open them all, light
and dark, and compare the screenshots.

- `files/`: made by `generate.py`, from scratch, so they carry no third-party content. The same
  data appears in several formats (the sales table in CSV, TSV, ODS, XLSX, SQLite, JSON, XML; the
  sample document in Markdown, PDF, ODT, EPUB), so the previews can be compared side by side.
  Several files per format, with different traits: with and without a cover, odd separators,
  broken files, unusual names.
- `extra/`: files added by hand, which `generate.py` cannot make (MOBI, AZW3, DOCX, XLS saved by
  the real programs) or files that once broke a preview. Never touched by the scripts.
- `big/`: large files for the performance checks, made by `generate.py --big` (about 200 MB).
  Not in git.

Each of `files/` and `extra/` has an `EXPECTED` list: for each file, what should preview it.

## Regenerate

```sh
samples/generate.py          # files/
samples/generate.py --big    # files/ and big/
```

Needs python3 with pycairo and PyGObject, ffmpeg (with lame, vorbis, opus, x264, vpx, svt-av1,
aom, libjxl, libwebp) and bsdtar.

## Gallery

```sh
samples/gallery.py            # every sample, about two minutes
samples/gallery.py tables     # only paths that contain "tables"
samples/gallery.py --big      # big/ too
```

It builds the debug binary, opens each file in a headless compositor (mutter, so nothing appears
on screen and no sound plays), saves a light and a dark screenshot and writes
`target/gallery/index.html`. At the end it lists the problems and exits with status 1 if any:

- `FAIL`: no screenshot (crash, timeout);
- `STUCK`: still loading after 20 seconds;
- `WRONG`: previewed by something else than `EXPECTED` says (a plugin that stopped matching a
  type, a new fallback).

Screenshots come from the debug build only: the hook (`src/snapshot.rs`, `SBIRCIA_SNAPSHOT`) is
not compiled in release builds.
