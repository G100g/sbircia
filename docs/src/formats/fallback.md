# Images, text and the rest

When no previewer takes a file, sbircia still has something to show.

## Images

Every image format GTK reads (PNG, JPEG, WebP, AVIF, GIF, SVG, TIFF…), fit to the window.

| Action | How |
|---|---|
| zoom | + / −, Ctrl+wheel, pinch, the buttons at the bottom right |
| fit to the window / actual size | 0 / 1, or double click |
| pan | drag |

## Text

Any text file, with syntax highlighting chosen from its name and type: source code,
configuration files, logs. The first 512 KB are shown.

## System thumbnails

For any other format sbircia shows its thumbnail, the same picture Nautilus shows in its grid,
with the type, size and date below. It uses GNOME's own thumbnail machinery, so:

- a thumbnail Nautilus already made is shown at once;
- otherwise, if a thumbnailer is installed for that type (FreeCAD, LibreOffice,
  ffmpegthumbnailer, Papers, f3d…), it runs in the same sandbox Nautilus uses, and its result
  is shared with Nautilus;
- a thumbnail that could not be made is not tried again until the file changes.

So every format that has a thumbnailer gets a preview in sbircia, with no code in sbircia.

## Everything else

A card with the file's type, size and date, and why each previewer that tried could not show
it.
