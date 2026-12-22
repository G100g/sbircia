#!/bin/sh
# sbircia plugin: list the files in an archive. Uses bsdtar (libarchive), else unzip.
if command -v bsdtar >/dev/null; then
    out=$(bsdtar -tvf "$1" 2>&1) || { echo "$out" >&2; exit 1; }
elif command -v unzip >/dev/null; then
    out=$(unzip -l "$1" 2>&1) || { echo "$out" >&2; exit 1; }
else
    echo "install bsdtar (libarchive) or unzip" >&2; exit 1
fi
printf '{"kind":"text"}\n'
printf '%s\n' "$out"
