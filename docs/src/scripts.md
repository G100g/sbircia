# Writing a script

A script adds a format to sbircia without compiling anything: a small program, in any
language, that prints an image or some text. sbircia runs it when a file of that format is
selected.

## Where scripts live

```
~/.local/share/sbircia/scripts/
└── myformat/
    ├── script.toml
    └── preview.sh
```

Scripts are looked for, in this order (the first folder with a given name wins):

1. the folders in `$SBIRCIA_SCRIPT_PATH`, separated by `:`;
2. `$XDG_DATA_HOME/sbircia/scripts` (usually `~/.local/share/sbircia/scripts`);
3. `$XDG_DATA_DIRS/sbircia/scripts` (for example `/usr/share/sbircia/scripts`).

## script.toml

```toml
name = "myformat"                             # same name as a plugin: replaces it
mime = ["application/x-myformat", "text/*"]   # exact types, parent types, or prefix/*
extensions = ["mfm"]                          # optional, for when the MIME type is unknown
priority = 50                                 # higher is tried first (default 50)
subtypes = true                               # false: only the listed types, not their subtypes
exec = ["./preview.sh", "%i", "%s"]           # %i path, %u URI, %m MIME type, %s size in pixels
timeout_ms = 5000                             # default 5000
```

The script runs in its own folder.

## What it prints

One line of JSON on standard output, the **header**, then the data:

| Header | Data after the line |
|---|---|
| `{"kind":"image"}` | the bytes of a PNG, JPEG or TIFF image |
| `{"kind":"text","lang":"json"}` | UTF-8 text; `lang` is a GtkSourceView language id, optional |
| `{"kind":"markdown"}` | Markdown text |
| `{"kind":"error","message":"..."}` | nothing: sbircia tries the next previewer |

A non-zero exit code, a timeout or output that does not follow these rules count as an
`error`. The script is stopped if the user moves to another file before it finishes.

## Example

The first lines of a G-code file, as text:

```sh
#!/bin/sh
printf '{"kind":"text","lang":"gcode"}\n'
head -n 80 "$1"
```

with

```toml
name = "gcode"
mime = ["text/x-gcode"]
extensions = ["gcode", "gco"]
exec = ["./preview.sh", "%i"]
```

## Trying it

```sh
SBIRCIA_SCRIPT_PATH=./my-scripts sbircia file.gcode
sbircia --list    # is the script found?
```

> **Note.** Scripts are not sandboxed yet: they run with your permissions. Only install
> scripts you trust.
