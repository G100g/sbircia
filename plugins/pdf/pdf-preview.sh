#!/bin/sh
# sbircia plugin: first page of a PDF. Requires: pdftocairo (package poppler)
# (pdftoppm cannot write PNG to stdout, pdftocairo can.)
command -v pdftocairo >/dev/null || { echo "pdftocairo not installed (package poppler)" >&2; exit 1; }
printf '{"kind":"image"}\n'
exec pdftocairo -png -singlefile -f 1 -l 1 -scale-to "${2:-1024}" "$1" -
