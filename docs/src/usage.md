# Getting around

Select a file in Nautilus and press the **space bar**: the preview opens next to the Nautilus
window. Press the space bar again, or Esc, to close it.

## Keys

| Key | Action |
|---|---|
| Space / Esc | close the preview |
| ← → ↑ ↓ | previous / next file in Nautilus: the preview follows |
| Enter | open the file with its default application |
| F11 / f | fullscreen |
| + / − | zoom images (also Ctrl+wheel, pinch, the buttons at the bottom right) |
| 0 / 1 | images: fit to the window / actual size (also double click); drag to pan |

Each format adds its own keys: they are listed on its page in [Formats](formats/index.md).

## The window

- The **title** is the file name; the **subtitle** says what matters about the file at a
  glance: the length and resolution of a video, the pages of a PDF, the rows and columns of a
  table, the words and reading time of a Markdown file.
- The **Open** button, top right, opens the file with its default application; its arrow
  offers the other applications that can open it.
- Some previews add buttons to the header bar: an **ⓘ info** button with the details (the tags
  of a song, the fonts of a PDF, the volume of a 3D model), a switch to the **text** of a file
  (CSV, JSON, Markdown…), a **table of contents**.

The preview opens at 900 × 650 every time, never fullscreen. While you move from file to file
it keeps the size you gave it.

## The keyboard belongs to Nautilus

A preview never takes the keyboard when it opens: the arrows keep moving through the files in
Nautilus, and the preview follows. To use the keys of a preview (scroll a list, type in a
search field, move in a table), click inside it. **Esc** gives the arrows back to Nautilus.

## From a terminal

sbircia can also open a file directly, without Nautilus:

```sh
sbircia path/to/file.pdf
```

```sh
sbircia --list    # the previewers found: plugins and scripts, with priority and origin
```
