# Writing a plugin

A plugin is Rust code built into sbircia: it can show anything GTK can, and react to the
keyboard and the mouse. It implements `Plugin` (`src/plugins/mod.rs`) and returns a `View`
(`src/view.rs`):

```rust
pub trait Plugin {
    fn manifest(&self) -> Manifest;   // name, MIME types, extensions, priority
    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>>;
}

pub trait View {
    fn widget(&self) -> gtk::Widget;                                 // the content
    fn header_widgets(&self) -> Vec<gtk::Widget> { vec![] }          // extra header bar buttons
    fn description(&self) -> Option<String> { None }                 // subtitle ("3:24 · 1920×1080")
    fn key_pressed(&self, key: gdk::Key, state: gdk::ModifierType) -> KeyResult { KeyResult::Ignored }
    fn unload(&self) {}                                              // stop playback, workers…
}
```

## Adding one

1. Create `src/plugins/myformat.rs` (or a folder, for a bigger plugin) with a type that
   implements `Plugin`.
2. Add `mod myformat;` and the type to `all()` in `src/plugins/mod.rs`.
3. `cargo build`, then `cargo run -- file.myformat`.

## Rules

- **`load` runs on the GTK thread.** Put the heavy work (decoding, parsing, reading an
  archive) in `gio::spawn_blocking`, and build the widgets when it returns.
- **An error from `load` means "try the next previewer"**, exactly like a failing script; the
  message is shown on the final card if no previewer succeeds.
- **`Host`** is what the view may ask of the window: the parent for dialogs
  (`host.window()`), notifications (`host.toast()`, `host.notify()`), the focus
  (`host.has_focus_in()`, `host.release_focus()`).
- **`key_pressed` sees every key before the window does:**
  - `Handled`: the view used it, nobody else sees it;
  - `PassThrough`: GTK delivers it to the focused widget, and the window shortcuts are skipped
    (this is how a search field receives `f` without going fullscreen);
  - `Ignored`: the window shortcuts apply (arrows for the next file, Space to close, Enter to
    open…). Leave Space and the plain arrows to the window.
- **`unload`** is called when the view leaves the window: another file is selected, or the
  window is closed. A video must stop there.
- **Strings the user reads** go through gettext, in English: `gettext("Copy value")`. See
  [Translating](translating.md).
- **Do not take the keyboard focus** when the view is created: the arrows belong to Nautilus
  until the user clicks inside the view.

## Making it fast

Previews must open instantly, also for big files. The plugins in sbircia follow a few habits:

- read only what is needed (the headers of a MOBI file, the first page of a comic, the
  visible pages of a PDF);
- create widgets only for what is on screen (list views over lazy models, as the table, tree
  and archive views do);
- keep data compact (the table plugin stores a cell in 4 bytes plus its text);
- never write anything: open databases immutable, extract to the cache only when asked.

Shared helpers are in `src/render.rs` (the text view with syntax highlighting) and in the
plugins themselves (`books/` has a small XML reader and an HTML to text converter).

## Checking a change

The `samples/` folder has files of every supported format, several per format, and a gallery
script that opens them all, light and dark, in a headless compositor:

```sh
samples/gallery.py            # all samples, then open target/gallery/index.html
samples/gallery.py markdown   # only the paths that contain "markdown"
```

It also checks which previewer opened each file, and lists the files that crashed, stayed on
"Loading…" or fell back to another viewer. When adding a format, add samples for it to
`samples/generate.py`, with their expected previewer. See
[samples/README.md](https://github.com/G100g/sbircia/blob/main/samples/README.md).
