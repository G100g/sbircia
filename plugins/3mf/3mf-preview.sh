#!/bin/sh
# sbircia plugin: 3MF preview.
# A 3MF file is a ZIP. Slicers save a PNG of the plate inside it.
# Requires: unzip
f="$1"

for entry in Metadata/plate_1.png Metadata/thumbnail.png Metadata/plate_1_small.png Metadata/top_1.png; do
    if unzip -l "$f" "$entry" >/dev/null 2>&1; then
        printf '{"kind":"image"}\n'
        exec unzip -p "$f" "$entry"
    fi
done

# No embedded image (e.g. 3MF exported from a CAD program).
# Next step: render the mesh here (stl-thumb, f3d) and print a PNG.
printf '{"kind":"error","message":"no thumbnail inside the 3MF file"}\n'
exit 1
