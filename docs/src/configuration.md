# Configuration

sbircia works without configuration. One optional file, `~/.config/sbircia/config.toml`,
turns previewers off:

```toml
# Previewers not to use, by name (plugins or scripts).
disabled = ["video", "pdf"]
```

A turned-off format falls back to what comes next: another previewer, the built-in image or
text view, the system thumbnail. `sbircia --list` shows the names.

## Replacing a previewer

A [script](scripts.md) with the same name as a plugin replaces it, and a script in your home
folder replaces a system-wide one with the same name. To try a different PDF previewer, for
example, write a script called `pdf`.
