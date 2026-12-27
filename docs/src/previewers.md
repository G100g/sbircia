# How a previewer is chosen

Every format is handled by a **previewer**, and there are two kinds, chosen with the same
rules:

| | Plugin | Script |
|---|---|---|
| What it is | Rust code built into sbircia | an executable in any language, with a `script.toml` |
| What it shows | an interactive view: a video player, an archive browser, a table… | one image, some text, or Markdown |
| How to add one | write it in `src/plugins/`, rebuild | drop a folder in `~/.local/share/sbircia/scripts/` |
| Examples | `video`, `pdf`, `tables`, `model3d` | `3mf` |

Plugins are built in, not loaded at run time: Rust has no stable binary interface, so a
plugin loaded as a library would have to be built with exactly the same compiler and library
versions as sbircia. Scripts cover the other need: a quick converter for one format, with
nothing to compile.

## The order

1. Every previewer that accepts the file, by its MIME type or extension, is tried by
   **priority**, highest first.
2. The first one that succeeds wins. An error, a timeout or invalid output moves on to the
   next.
3. Then the built-in views: images, then text.
4. Then the [system thumbnail](formats/fallback.md#system-thumbnails).
5. Last, a card with the file's type, size, date, and what every previewer answered.

A MIME type in a previewer also matches its subtypes (`text/plain` matches `text/x-python`),
unless the previewer asks for exact types: the archive plugin does, because OpenDocument,
Office and EPUB files are zip files too, but an archive browser is not a preview of a
document.

## Names

Names are unique. A script with the same name as a plugin replaces it; a script in your home
folder replaces a system-wide one with the same name. A previewer can be turned off by name in
the [configuration](configuration.md).
