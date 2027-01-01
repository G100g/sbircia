#!/usr/bin/env python3
"""Generate the sample files in samples/files (and, with --big, the large ones in samples/big).

Every file is made here from scratch, so the samples carry no third-party content. The same
data (a small sales table, a short document) is used across formats, so a CSV, an ODS and an
XLSX made from it show the same thing.

Needs: python3 with pycairo and PyGObject (Pango), ffmpeg, bsdtar, sqlite3 (Python module).
Usage: samples/generate.py [--big]
"""

import base64
import gzip
import io
import json
import math
import os
import random
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

import cairo
import gi

gi.require_version("Pango", "1.0")
gi.require_version("PangoCairo", "1.0")
from gi.repository import Pango, PangoCairo  # noqa: E402

HERE = Path(__file__).resolve().parent
# Rewritten from scratch on every run: put files of your own in samples/extra instead.
OUT = HERE / "files"
BIG = HERE / "big"
# Fixed timestamp inside archives and documents, so regenerating gives the same files.
EPOCH = (2026, 1, 15, 12, 0, 0)
EPOCH_UNIX = 1768478400

# What each sample should be previewed with: the last part of the window subtitle
# ("plugin markdown", "built-in text", ...). Written to files/EXPECTED; samples/gallery.sh checks it.
EXPECTED = {}


def out(rel, expected=None):
    path = OUT / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    if expected:
        EXPECTED[rel] = expected
    return path


def write(rel, data, expected=None):
    path = out(rel, expected)
    if isinstance(data, str):
        data = data.encode()
    path.write_bytes(data)
    return path


def run(*cmd, **kw):
    subprocess.run([str(c) for c in cmd], check=True, **kw)


def archive(dest, fmt, base, names, *flags):
    """An archive of `names` (files or folders under `base`) made by bsdtar from an mtree list
    with fixed times and modes, so that the file's ctime, which cannot be set, does not get in:
    the same input gives the same archive."""
    lines = ["#mtree"]

    def esc(path):
        return "".join(c if c.isascii() and c.isalnum() or c in "-_./" else "".join(f"\\{b:03o}" for b in c.encode()) for c in path)

    for name in names:
        top = Path(base) / name
        for p in [top] + sorted(top.rglob("*")) if top.is_dir() else [top]:
            rel = p.relative_to(base).as_posix()
            if p.is_dir():
                lines.append(f"./{esc(rel)} type=dir mode=0755 uid=0 gid=0 time={EPOCH_UNIX}.0")
            else:
                lines.append(f"./{esc(rel)} type=file mode=0644 uid=0 gid=0 time={EPOCH_UNIX}.0 contents={esc(str(p))}")
    with tempfile.NamedTemporaryFile("w", suffix=".mtree", delete=False) as spec:
        spec.write("\n".join(lines) + "\n")
    try:
        run("bsdtar", "-c", "--format", fmt, *flags, "-f", dest, f"@{spec.name}")
    finally:
        os.unlink(spec.name)


def zip_tree(dest, base, name):
    """A ZIP of the folder `base/name`, with fixed timestamps."""
    top = Path(base) / name
    with zipfile.ZipFile(dest, "w", zipfile.ZIP_DEFLATED) as z:
        for p in [top] + sorted(top.rglob("*")):
            rel = p.relative_to(base).as_posix()
            if p.is_dir():
                z.writestr(zipfile.ZipInfo(rel + "/", EPOCH), b"")
            else:
                info = zipfile.ZipInfo(rel, EPOCH)
                info.compress_type = zipfile.ZIP_DEFLATED
                z.writestr(info, p.read_bytes())


def ffmpeg(*args):
    os.environ.setdefault("SVT_LOG", "1")  # SVT-AV1 is chatty on stderr
    # bitexact: no encoder versions and no random stream serials, so the output is reproducible.
    *opts, dest = args
    run("ffmpeg", "-y", "-loglevel", "error", *opts, "-fflags", "+bitexact", "-flags:v", "+bitexact", "-flags:a", "+bitexact", dest)


# ---------------------------------------------------------------------------------------------
# Shared content

RNG = random.Random(42)
REGIONS = ["North", "Centre", "South", "Islands"]
PRODUCTS = ["Caffè espresso", "Tè verde", "Cioccolato fondente 70%", "Grissini", "Olio d'oliva", "Pâte à tartiner"]
SALES_HEADER = ["date", "region", "product", "units", "unit_price", "total"]


def sales_rows(n=60, rng=None):
    rng = rng or random.Random(7)
    rows = []
    for i in range(n):
        month = i % 12 + 1
        day = (i * 7) % 28 + 1
        units = rng.randint(1, 400)
        price = round(rng.uniform(0.8, 24.0), 2)
        rows.append([f"2026-{month:02d}-{day:02d}", REGIONS[i % 4], PRODUCTS[i % len(PRODUCTS)], units, price, round(units * price, 2)])
    return rows


SALES = sales_rows()

DOC_TITLE = "Sbircia sample document"
DOC_SECTIONS = [
    ("What this is", [
        "This document is a sample for sbircia, the file previewer for GNOME Files. The same text appears in the Markdown, ODT, EPUB and PDF samples, so the previews can be compared side by side.",
        "Each section is short. The goal is to check headings, paragraphs, lists and tables, not to be read.",
    ]),
    ("Accents and other scripts", [
        "Italian: perché, così, città, caffè. French: déjà vu, garçon. German: Größe, Übung.",
        "Greek: καλημέρα. Russian: доброе утро. Japanese: おはようございます. Arabic: صباح الخير.",
        "Emoji: 👀 📄 ✅. Typography: “quotes”, ‘apostrophes’, en–dash, em—dash, ellipsis…",
    ]),
    ("A longer paragraph", [
        "Lorem ipsum dolor sit amet, consectetur adipiscing elit. Sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat. Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu fugiat nulla pariatur.",
        "Excepteur sint occaecat cupidatat non proident, sunt in culpa qui officia deserunt mollit anim id est laborum.",
    ]),
]
DOC_LIST = ["First item", "Second item, a little longer than the first", "Third item"]


# ---------------------------------------------------------------------------------------------
# Pictures drawn with cairo (covers, comic pages, images)

def draw_picture(w, h, title, subtitle="", hue=0.6, seed=1):
    """A colourful PNG (bytes): gradient, circles and a title."""
    rng = random.Random(seed)
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, w, h)
    cr = cairo.Context(surface)
    import colorsys
    c1 = colorsys.hsv_to_rgb(hue % 1, 0.65, 0.85)
    c2 = colorsys.hsv_to_rgb((hue + 0.15) % 1, 0.75, 0.45)
    grad = cairo.LinearGradient(0, 0, w, h)
    grad.add_color_stop_rgb(0, *c1)
    grad.add_color_stop_rgb(1, *c2)
    cr.set_source(grad)
    cr.paint()
    for _ in range(14):
        r = rng.uniform(0.03, 0.18) * min(w, h)
        cr.arc(rng.uniform(0, w), rng.uniform(0, h), r, 0, 2 * math.pi)
        cr.set_source_rgba(1, 1, 1, rng.uniform(0.08, 0.3))
        cr.fill()
    layout = PangoCairo.create_layout(cr)
    layout.set_width(int(w * 0.85 * Pango.SCALE))
    layout.set_alignment(Pango.Alignment.CENTER)
    size = max(8, int(min(w, h) / 10))
    layout.set_markup(f"<b>{title}</b>" + (f"\n<span size='60%'>{subtitle}</span>" if subtitle else ""), -1)
    layout.set_font_description(Pango.FontDescription(f"Sans {size}px"))
    _, logical = layout.get_pixel_extents()
    cr.move_to(w * 0.075, (h - logical.height) / 2)
    cr.set_source_rgba(0, 0, 0, 0.35)
    cr.rel_move_to(2, 2)
    PangoCairo.show_layout(cr, layout)
    cr.move_to(w * 0.075, (h - logical.height) / 2)
    cr.set_source_rgb(1, 1, 1)
    PangoCairo.show_layout(cr, layout)
    buf = io.BytesIO()
    surface.write_to_png(buf)
    return buf.getvalue()


def draw_transparent_png(size=256):
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    cr = cairo.Context(surface)
    for i, (r, g, b) in enumerate([(0.9, 0.2, 0.2), (0.2, 0.7, 0.3), (0.2, 0.4, 0.9)]):
        a = i * 2 * math.pi / 3
        cr.arc(size / 2 + math.cos(a) * size / 6, size / 2 + math.sin(a) * size / 6, size / 4, 0, 2 * math.pi)
        cr.set_source_rgba(r, g, b, 0.6)
        cr.fill()
    buf = io.BytesIO()
    surface.write_to_png(buf)
    return buf.getvalue()


def comic_page(n, total):
    """A comic page: panels with a number and a speech bubble."""
    w, h = 800, 1200
    surface = cairo.ImageSurface(cairo.FORMAT_RGB24, w, h)
    cr = cairo.Context(surface)
    cr.set_source_rgb(1, 1, 1)
    cr.paint()
    rng = random.Random(n)
    panels = [(30, 30, 740, 360), (30, 420, 355, 360), (415, 420, 355, 360), (30, 810, 740, 360)]
    for i, (x, y, pw, ph) in enumerate(panels):
        import colorsys
        cr.set_source_rgb(*colorsys.hsv_to_rgb(rng.random(), 0.35, 0.95))
        cr.rectangle(x, y, pw, ph)
        cr.fill_preserve()
        cr.set_source_rgb(0, 0, 0)
        cr.set_line_width(6)
        cr.stroke()
        cr.save()
        cr.translate(x + pw * 0.3, y + ph * 0.35)
        cr.scale(pw * 0.25, ph * 0.18)
        cr.arc(0, 0, 1, 0, 2 * math.pi)
        cr.restore()
        cr.set_source_rgb(1, 1, 1)
        cr.fill_preserve()
        cr.set_source_rgb(0, 0, 0)
        cr.set_line_width(3)
        cr.stroke()
        layout = PangoCairo.create_layout(cr)
        layout.set_font_description(Pango.FontDescription("Sans Bold 22px"))
        layout.set_text(["Sbircia!", "Look…", "A page?", "Next!"][i], -1)
        cr.move_to(x + pw * 0.3 - 50, y + ph * 0.35 - 14)
        PangoCairo.show_layout(cr, layout)
    layout = PangoCairo.create_layout(cr)
    layout.set_font_description(Pango.FontDescription("Sans Bold 20px"))
    layout.set_text(f"{n} / {total}", -1)
    cr.move_to(w - 110, h - 26)
    PangoCairo.show_layout(cr, layout)
    buf = io.BytesIO()
    surface.write_to_png(buf)
    return buf.getvalue()


# ---------------------------------------------------------------------------------------------
# Text and code

def gen_text():
    body = [DOC_TITLE, "=" * len(DOC_TITLE), ""]
    for head, paras in DOC_SECTIONS:
        body += [head, "-" * len(head), ""] + paras + [""]
    write("text/plain.txt", "\n".join(body), "built-in text")
    write("text/latin1.txt", ("Latin-1 text, not UTF-8: perché, città, déjà vu, Größe, ½ °C ±.\n" * 3).encode("latin-1"), "built-in text")
    write("text/long-lines.txt", "\n".join(f"{i:03d} " + "word " * 400 for i in range(20)) + "\n", "built-in text")
    write("text/crlf-windows.txt", "Windows line endings\r\nSecond line\r\nThird line, perché\r\n", "built-in text")
    write("text/empty.txt", "", "file info")
    write("text/README", "A text file with no extension.\n\nGNOME Files still knows it is text.\n", "built-in text")
    write("text/server.log", "".join(
        f"2026-01-15T12:{i // 60:02d}:{i % 60:02d}Z {['INFO', 'WARN', 'ERROR', 'DEBUG'][i % 4]:5} worker-{i % 3} request {1000 + i} took {(i * 37) % 900} ms\n"
        for i in range(400)), "built-in text")
    write("code/main.rs", '''//! A small Rust program.
use std::collections::HashMap;

/// Counts the words in a text.
fn count(text: &str) -> HashMap<&str, usize> {
    let mut words = HashMap::new();
    for word in text.split_whitespace() {
        *words.entry(word).or_insert(0) += 1;
    }
    words
}

fn main() {
    let words = count("the quick brown fox jumps over the lazy dog the end");
    let mut sorted: Vec<_> = words.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (word, n) in sorted.iter().take(3) {
        println!("{word}: {n}");
    }
}
''', "built-in text")
    write("code/report.py", '''#!/usr/bin/env python3
"""Sum the sales by region."""
import csv
import sys
from collections import defaultdict


def main(path: str) -> None:
    totals: dict[str, float] = defaultdict(float)
    with open(path, newline="", encoding="utf-8") as f:
        for row in csv.DictReader(f):
            totals[row["region"]] += float(row["total"])
    for region, total in sorted(totals.items(), key=lambda kv: -kv[1]):
        print(f"{region:<10} {total:>12,.2f}")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "sales.csv")
''', "built-in text")
    write("code/build.sh", '''#!/bin/sh
# Build and install into ~/.local.
set -eu
cargo build --release
install -Dm755 target/release/sbircia "$HOME/.local/bin/sbircia"
echo "installed"
''', "built-in text")
    write("code/style.css", "/* A stylesheet. */\n:root { --accent: #3584e4; }\nbody { font: 16px/1.5 sans-serif; color: #222; }\na:hover { color: var(--accent); text-decoration: underline; }\n", "built-in text")
    write("code/index.html", f"<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>{DOC_TITLE}</title></head>\n<body>\n  <h1>{DOC_TITLE}</h1>\n  <p>{DOC_SECTIONS[0][1][0]}</p>\n</body>\n</html>\n", "built-in text")
    write("code/Makefile", "all: build\n\nbuild:\n\tcargo build --release\n\n.PHONY: all build\n", "built-in text")


# ---------------------------------------------------------------------------------------------
# Markdown

def markdown_doc():
    md = [f"# {DOC_TITLE}", ""]
    for head, paras in DOC_SECTIONS:
        md += [f"## {head}", ""]
        for p in paras:
            md += [p, ""]
    md += ["## Lists", ""] + [f"- {x}" for x in DOC_LIST] + [""]
    md += [f"{i}. {x}" for i, x in enumerate(DOC_LIST, 1)] + [""]
    md += ["- [x] Done", "- [ ] To do", ""]
    md += ["## Table", "", "| " + " | ".join(SALES_HEADER) + " |", "|" + "---|" * 3 + "--:|" * 3]
    md += ["| " + " | ".join(str(v) for v in row) + " |" for row in SALES[:6]] + [""]
    md += ["## Code", "", "```rust", 'fn main() {', '    println!("hello, sbircia");', '}', "```", ""]
    md += ["Inline `code`, **bold**, *italic*, ~~strikethrough~~ and a [link](https://example.org).", ""]
    md += ["> [!NOTE]", "> A note in the GitHub style.", "", "> A plain quote,", "> on two lines.", ""]
    md += ["## Image", "", "![The cover](cover.png)", "", "---", "", "The end."]
    return "\n".join(md) + "\n"


def gen_markdown():
    write("markdown/document.md", markdown_doc(), "plugin markdown")
    write("markdown/cover.png", draw_picture(480, 270, "Sbircia", "markdown image", hue=0.55), "built-in image")
    write("markdown/headings-only.md", "\n\n".join(f"{'#' * min(i, 6)} Heading level {min(i, 6)}" for i in range(1, 7)) + "\n", "plugin markdown")
    toc = ["# A long document", ""]
    for c in range(1, 13):
        toc += [f"## Chapter {c}", ""] + [f"Paragraph {p} of chapter {c}. " * 6 + "\n" for p in range(1, 5)]
        toc += [f"### Chapter {c}, part two", "", "More text. " * 30, ""]
    write("markdown/long-with-toc.md", "\n".join(toc), "plugin markdown")
    write("markdown/front-matter.md", "---\ntitle: Front matter\ntags: [sample, yaml]\n---\n\n# Front matter\n\nA YAML block at the top, as static site generators use.\n", "plugin markdown")


# ---------------------------------------------------------------------------------------------
# Structured data

def gen_structured():
    data = {
        "name": "sbircia",
        "version": "0.1.0",
        "license": "GPL-3.0-or-later",
        "keywords": ["gnome", "previewer", "nautilus", "città"],
        "sales": [dict(zip(SALES_HEADER, r)) for r in SALES[:12]],
        "nested": {"a": {"b": {"c": [1, 2.5, True, None, "text"]}}},
    }
    write("structured/data.json", json.dumps(data, indent=2, ensure_ascii=False) + "\n", "plugin structured")
    write("structured/minified.json", json.dumps(data, separators=(",", ":"), ensure_ascii=False), "plugin structured")
    deep = cur = {}
    for i in range(40):
        cur["level"] = i
        cur["child"] = {}
        cur = cur["child"]
    write("structured/deep.json", json.dumps(deep, indent=1) + "\n", "plugin structured")
    write("structured/array.json", json.dumps([{"id": i, "value": round(math.sin(i) * 100, 3)} for i in range(2000)]) + "\n", "plugin structured")
    write("structured/broken.json", '{\n  "name": "sbircia",\n  "missing": "a closing brace",\n  "list": [1, 2, 3,\n', "plugin structured")
    yaml = ["# A YAML configuration", "name: sbircia", "version: 0.1.0", "features:"]
    yaml += [f"  - {x}" for x in ["markdown", "tables", "audio", "3d models"]]
    yaml += ["window:", "  width: 900", "  height: 650", "  frame: dark", "regions:"]
    yaml += [f"  {r.lower()}: {{ units: {sum(s[3] for s in SALES if s[1] == r)} }}" for r in REGIONS]
    yaml += ["description: |", "  A multi-line", "  string, città."]
    write("structured/config.yaml", "\n".join(yaml) + "\n", "plugin structured")
    write("structured/config.toml", '# A TOML file\n[package]\nname = "sbircia"\nversion = "0.1.0"\nkeywords = ["gnome", "previewer"]\n\n[window]\nwidth = 900\nheight = 650\n\n[[plugin]]\nname = "markdown"\npriority = 50\n\n[[plugin]]\nname = "tables"\npriority = 50\n', "plugin structured")
    rows = "\n".join(f'    <sale date="{r[0]}" region="{r[1]}"><product>{r[2]}</product><units>{r[3]}</units><total>{r[5]}</total></sale>' for r in SALES[:20])
    write("structured/sales.xml", f'<?xml version="1.0" encoding="UTF-8"?>\n<!-- Sales, the same data as tables/sales.csv -->\n<sales xmlns="https://example.org/sales">\n{rows}\n</sales>\n', "plugin structured")
    write("structured/broken.xml", '<?xml version="1.0"?>\n<root>\n  <item>one</item>\n  <item>two\n</root>\n', "plugin structured")
    pts = "\n".join(f'      <trkpt lat="{45.46 + i * 0.001:.5f}" lon="{9.19 + math.sin(i / 5) * 0.003:.5f}"><ele>{120 + i}</ele></trkpt>' for i in range(30))
    write("structured/walk.gpx", f'<?xml version="1.0" encoding="UTF-8"?>\n<gpx version="1.1" creator="sbircia samples" xmlns="http://www.topografix.com/GPX/1/1">\n  <trk><name>A walk</name><trkseg>\n{pts}\n  </trkseg></trk>\n</gpx>\n', "plugin structured")
    write("structured/places.kml", '<?xml version="1.0" encoding="UTF-8"?>\n<kml xmlns="http://www.opengis.net/kml/2.2">\n  <Document>\n    <Placemark><name>Milano</name><Point><coordinates>9.19,45.46</coordinates></Point></Placemark>\n    <Placemark><name>Roma</name><Point><coordinates>12.50,41.90</coordinates></Point></Placemark>\n  </Document>\n</kml>\n', "plugin structured")
    write("structured/cities.geojson", json.dumps({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": n}, "geometry": {"type": "Point", "coordinates": c}}
        for n, c in [("Milano", [9.19, 45.46]), ("Roma", [12.50, 41.90]), ("Napoli", [14.27, 40.85])]]}, indent=2) + "\n", "plugin structured")
    write("structured/notebook.ipynb", json.dumps({
        "nbformat": 4, "nbformat_minor": 5, "metadata": {"kernelspec": {"name": "python3", "display_name": "Python 3", "language": "python"}},
        "cells": [
            {"cell_type": "markdown", "id": "a1", "metadata": {}, "source": ["# A notebook\n", "Sales by region."]},
            {"cell_type": "code", "id": "a2", "metadata": {}, "execution_count": 1, "source": ["print(sum([1, 2, 3]))"], "outputs": [{"output_type": "stream", "name": "stdout", "text": ["6\n"]}]},
        ]}, indent=1) + "\n", "plugin structured")
    write("structured/settings.plist", '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n<plist version="1.0">\n<dict>\n  <key>Name</key><string>sbircia</string>\n  <key>Width</key><integer>900</integer>\n  <key>Dark</key><true/>\n</dict>\n</plist>\n', "plugin structured")


# ---------------------------------------------------------------------------------------------
# Tables

def csv_text(header, rows, sep=",", quote_all=False):
    def cell(v):
        s = str(v)
        if quote_all or sep in s or '"' in s or "\n" in s:
            return '"' + s.replace('"', '""') + '"'
        return s
    lines = ([sep.join(cell(h) for h in header)] if header else []) + [sep.join(cell(v) for v in r) for r in rows]
    return "\n".join(lines) + "\n"


def gen_tables():
    write("tables/sales.csv", csv_text(SALES_HEADER, SALES), "plugin tables")
    eu = [[r[0], r[1], r[2], r[3], str(r[4]).replace(".", ","), str(r[5]).replace(".", ",")] for r in SALES]
    write("tables/sales-semicolon.csv", csv_text(SALES_HEADER, eu, sep=";"), "plugin tables")
    write("tables/sales.tsv", csv_text(SALES_HEADER, SALES, sep="\t"), "plugin tables")
    write("tables/no-header.csv", csv_text(None, SALES[:20]), "plugin tables")
    write("tables/quoted-multiline.csv", csv_text(["id", "note", "quote"], [
        [1, "A note\non two lines", 'She said "ciao"'],
        [2, "Commas, inside, the cell", "plain"],
        [3, "", "empty note"],
        [4, "Tab\tinside", "città"],
    ], quote_all=True), "plugin tables")
    wide_header = [f"col_{i:02d}" for i in range(60)]
    write("tables/wide.csv", csv_text(wide_header, [[r * 60 + c for c in range(60)] for r in range(40)]), "plugin tables")
    write("tables/ragged.csv", "a,b,c\n1,2\n3,4,5,6\n7\n", "plugin tables")
    write("tables/utf8-bom.csv", "\ufeff" + csv_text(SALES_HEADER, SALES[:10]), "plugin tables")
    write("tables/empty.csv", "", "plugin tables")
    write("tables/latin1.csv", csv_text(SALES_HEADER, eu[:15], sep=";").encode("cp1252"), "plugin tables")
    gen_ods()
    gen_xlsx()
    gen_sqlite(out("tables/sales.sqlite", "plugin tables"), SALES)


def summary_rows():
    by_region = {r: [0, 0.0] for r in REGIONS}
    for row in SALES:
        by_region[row[1]][0] += row[3]
        by_region[row[1]][1] += row[5]
    return [[r, u, round(t, 2)] for r, (u, t) in by_region.items()]


def zip_write(path, entries, stored_first=None):
    """A ZIP with fixed timestamps. `stored_first`: (name, data) written first, uncompressed."""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        if stored_first:
            info = zipfile.ZipInfo(stored_first[0], EPOCH)
            info.compress_type = zipfile.ZIP_STORED
            z.writestr(info, stored_first[1])
        for name, data in entries:
            info = zipfile.ZipInfo(name, EPOCH)
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, data)


def xml_escape(s):
    return str(s).replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def gen_ods():
    def cell(v, date=False):
        if date:
            return f'<table:table-cell table:style-name="date" office:value-type="date" office:date-value="{v}"><text:p>{v}</text:p></table:table-cell>'
        if isinstance(v, (int, float)):
            return f'<table:table-cell office:value-type="float" office:value="{v}"><text:p>{v}</text:p></table:table-cell>'
        return f'<table:table-cell office:value-type="string"><text:p>{xml_escape(v)}</text:p></table:table-cell>'

    def table(name, header, rows, date_col=None):
        out_rows = ["<table:table-row>" + "".join(cell(h) for h in header) + "</table:table-row>"]
        for r in rows:
            out_rows.append("<table:table-row>" + "".join(cell(v, i == date_col) for i, v in enumerate(r)) + "</table:table-row>")
        return f'<table:table table:name="{name}">' + "".join(out_rows) + "</table:table>"

    content = (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" '
        'xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" office:version="1.3">'
        # A date format for the date cells: without it, office programs show them as numbers.
        '<office:automatic-styles><number:date-style style:name="iso-date"><number:year number:style="long"/><number:text>-</number:text>'
        '<number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/></number:date-style>'
        '<style:style style:name="date" style:family="table-cell" style:data-style-name="iso-date"/></office:automatic-styles>'
        "<office:body><office:spreadsheet>"
        + table("Sales", SALES_HEADER, SALES, date_col=0)
        + table("By region", ["region", "units", "total"], summary_rows())
        + table("Empty", ["nothing here"], [])
        + "</office:spreadsheet></office:body></office:document-content>"
    )
    mime = "application/vnd.oasis.opendocument.spreadsheet"
    zip_write(out("tables/sales.ods", "plugin tables"), [("META-INF/manifest.xml", odf_manifest(mime)), ("content.xml", content)], ("mimetype", mime))


def odf_manifest(mime):
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.3">'
        f'<manifest:file-entry manifest:full-path="/" manifest:media-type="{mime}"/>'
        '<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>'
        "</manifest:manifest>"
    )


def gen_xlsx():
    def col(i):
        s = ""
        i += 1
        while i:
            i, r = divmod(i - 1, 26)
            s = chr(65 + r) + s
        return s

    def sheet(header, rows, date_col=None):
        out_rows = []
        for ri, r in enumerate([header] + rows, 1):
            cells = []
            for ci, v in enumerate(r):
                ref = f"{col(ci)}{ri}"
                if ri > 1 and ci == date_col:
                    y, m, d = map(int, v.split("-"))
                    import datetime
                    serial = (datetime.date(y, m, d) - datetime.date(1899, 12, 30)).days
                    cells.append(f'<c r="{ref}" s="1"><v>{serial}</v></c>')
                elif isinstance(v, (int, float)):
                    cells.append(f'<c r="{ref}"><v>{v}</v></c>')
                else:
                    cells.append(f'<c r="{ref}" t="inlineStr"><is><t>{xml_escape(v)}</t></is></c>')
            out_rows.append(f'<row r="{ri}">' + "".join(cells) + "</row>")
        return ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
                '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>'
                + "".join(out_rows) + "</sheetData></worksheet>")

    names = ["Sales", "By region", "Formulas"]
    formulas = sheet(["a", "b", "sum"], [[1, 2, 3], [10, 20, 30]]).replace('<c r="C2"><v>3</v></c>', '<c r="C2"><f>A2+B2</f><v>3</v></c>')
    sheets = [sheet(SALES_HEADER, SALES, date_col=0), sheet(["region", "units", "total"], summary_rows()), formulas]
    ns_rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
    entries = [
        ("[Content_Types].xml", '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
         '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>'
         '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
         '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>'
         + "".join(f'<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>' for i in range(1, 4))
         + "</Types>"),
        ("_rels/.rels", f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
         f'<Relationship Id="rId1" Type="{ns_rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>'),
        ("xl/workbook.xml", f'<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{ns_rel}"><sheets>'
         + "".join(f'<sheet name="{n}" sheetId="{i}" r:id="rId{i}"/>' for i, n in enumerate(names, 1)) + "</sheets></workbook>"),
        ("xl/_rels/workbook.xml.rels", '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
         + "".join(f'<Relationship Id="rId{i}" Type="{ns_rel}/worksheet" Target="worksheets/sheet{i}.xml"/>' for i in range(1, 4))
         + f'<Relationship Id="rId9" Type="{ns_rel}/styles" Target="styles.xml"/></Relationships>'),
        ("xl/styles.xml", '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
         '<fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders>'
         '<cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="2"><xf/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>'),
    ] + [(f"xl/worksheets/sheet{i}.xml", s) for i, s in enumerate(sheets, 1)]
    zip_write(out("tables/sales.xlsx", "plugin tables"), entries)


def gen_sqlite(path, rows, extra_rows=0):
    if path.exists():
        path.unlink()
    db = sqlite3.connect(path)
    db.executescript("""
        CREATE TABLE sales (id INTEGER PRIMARY KEY, date TEXT, region TEXT, product TEXT, units INTEGER, unit_price REAL, total REAL);
        CREATE TABLE regions (name TEXT PRIMARY KEY, manager TEXT, notes BLOB);
        CREATE VIEW totals AS SELECT region, SUM(units) AS units, ROUND(SUM(total), 2) AS total FROM sales GROUP BY region;
        CREATE INDEX sales_region ON sales(region);
    """)
    db.executemany("INSERT INTO sales (date, region, product, units, unit_price, total) VALUES (?,?,?,?,?,?)", rows)
    if extra_rows:
        rng = random.Random(3)
        batch = []
        for i in range(extra_rows):
            u, p = rng.randint(1, 400), round(rng.uniform(0.8, 24.0), 2)
            batch.append((f"2026-{i % 12 + 1:02d}-{i % 28 + 1:02d}", REGIONS[i % 4], PRODUCTS[i % 6], u, p, round(u * p, 2)))
            if len(batch) == 50_000:
                db.executemany("INSERT INTO sales (date, region, product, units, unit_price, total) VALUES (?,?,?,?,?,?)", batch)
                batch = []
        db.executemany("INSERT INTO sales (date, region, product, units, unit_price, total) VALUES (?,?,?,?,?,?)", batch)
    db.executemany("INSERT INTO regions VALUES (?,?,?)", [(r, m, bytes([i] * 8)) for i, (r, m) in enumerate(zip(REGIONS, ["Anna", "Bruno", "Carla", "Dario"]))])
    db.commit()
    db.execute("VACUUM")
    db.close()


# ---------------------------------------------------------------------------------------------
# Documents: PDF, ODT

def pdf_document(path, pages_extra=0, landscape=False):
    w, h = (842, 595) if landscape else (595, 842)
    surface = cairo.PDFSurface(str(path), w, h)
    surface.set_metadata(cairo.PDF_METADATA_TITLE, DOC_TITLE)
    surface.set_metadata(cairo.PDF_METADATA_AUTHOR, "sbircia samples")
    surface.set_metadata(cairo.PDF_METADATA_CREATE_DATE, "2026-01-15T12:00:00")
    cr = cairo.Context(surface)
    margin = 60
    y = margin

    def new_page():
        nonlocal y
        cr.show_page()
        y = margin

    def text(markup, size=11, gap=8):
        nonlocal y
        layout = PangoCairo.create_layout(cr)
        layout.set_width(int((w - 2 * margin) * Pango.SCALE))
        layout.set_wrap(Pango.WrapMode.WORD_CHAR)
        layout.set_font_description(Pango.FontDescription(f"Sans {size}"))
        layout.set_markup(markup, -1)
        _, logical = layout.get_pixel_extents()
        if y + logical.height > h - margin:
            new_page()
        cr.set_source_rgb(0.1, 0.1, 0.1)
        cr.move_to(margin, y)
        PangoCairo.show_layout(cr, layout)
        y += logical.height + gap

    if landscape:
        for i, (head, paras) in enumerate(DOC_SECTIONS):
            png = cairo.ImageSurface.create_from_png(io.BytesIO(draw_picture(320, 220, f"Slide {i + 1}", hue=0.1 * i, seed=i)))
            cr.set_source_surface(png, w - margin - 320, margin)
            cr.paint()
            y = margin
            text(f"<b>{xml_escape(head)}</b>", 26, 20)
            for p in paras[:1]:
                text(xml_escape(p[:180]), 13)
            cr.show_page()
        surface.finish()
        return

    text(f"<b>{DOC_TITLE}</b>", 22, 16)
    for head, paras in DOC_SECTIONS:
        text(f"<b>{xml_escape(head)}</b>", 15, 6)
        for p in paras:
            text(xml_escape(p))
    text("<b>Table</b>", 15, 6)
    col_w = (w - 2 * margin) / len(SALES_HEADER)
    for ri, row in enumerate([SALES_HEADER] + SALES[:25]):
        if y > h - margin - 16:
            new_page()
        if ri == 0:
            cr.set_source_rgb(0.9, 0.9, 0.93)
            cr.rectangle(margin, y - 2, w - 2 * margin, 16)
            cr.fill()
        for ci, v in enumerate(row):
            layout = PangoCairo.create_layout(cr)
            layout.set_font_description(Pango.FontDescription("Sans Bold 8" if ri == 0 else "Sans 8"))
            layout.set_width(int((col_w - 4) * Pango.SCALE))
            layout.set_ellipsize(Pango.EllipsizeMode.END)
            layout.set_text(str(v), -1)
            cr.set_source_rgb(0.1, 0.1, 0.1)
            cr.move_to(margin + ci * col_w, y)
            PangoCairo.show_layout(cr, layout)
        y += 16
    y += 10
    png = cairo.ImageSurface.create_from_png(io.BytesIO(draw_picture(400, 225, "A picture", "inside the PDF", hue=0.3)))
    if y + 225 > h - margin:
        new_page()
    cr.set_source_surface(png, margin, y)
    cr.paint()
    for n in range(pages_extra):
        new_page()
        text(f"<b>Page {n + 3}</b>", 15, 6)
        for p in DOC_SECTIONS[2][1] * 6:
            text(xml_escape(p))
    surface.finish()


def gen_documents():
    pdf_document(out("documents/document.pdf", "plugin pdf"), pages_extra=3)
    pdf_document(out("documents/slides-landscape.pdf", "plugin pdf"), landscape=True)
    surface = cairo.PDFSurface(str(out("documents/one-page.pdf", "plugin pdf")), 420, 595)
    surface.set_metadata(cairo.PDF_METADATA_CREATE_DATE, "2026-01-15T12:00:00")
    cr = cairo.Context(surface)
    cr.set_source_rgb(0.2, 0.4, 0.8)
    cr.rectangle(40, 40, 340, 515)
    cr.fill()
    surface.finish()
    # ODT: no native plugin; a base for DOCX and other formats made by hand.
    body = [f'<text:h text:outline-level="1">{DOC_TITLE}</text:h>']
    for head, paras in DOC_SECTIONS:
        body.append(f'<text:h text:outline-level="2">{xml_escape(head)}</text:h>')
        body += [f"<text:p>{xml_escape(p)}</text:p>" for p in paras]
    body.append("<text:list>" + "".join(f"<text:list-item><text:p>{x}</text:p></text:list-item>" for x in DOC_LIST) + "</text:list>")
    rows = "".join("<table:table-row>" + "".join(f"<table:table-cell><text:p>{xml_escape(v)}</text:p></table:table-cell>" for v in r) + "</table:table-row>" for r in [SALES_HEADER] + SALES[:8])
    body.append(f'<table:table table:name="Sales"><table:table-column table:number-columns-repeated="{len(SALES_HEADER)}"/>{rows}</table:table>')
    content = (
        '<?xml version="1.0" encoding="UTF-8"?>\n<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" '
        'xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" office:version="1.3">'
        "<office:body><office:text>" + "".join(body) + "</office:text></office:body></office:document-content>"
    )
    mime = "application/vnd.oasis.opendocument.text"
    zip_write(out("documents/document.odt"), [("META-INF/manifest.xml", odf_manifest(mime)), ("content.xml", content)], ("mimetype", mime))


# ---------------------------------------------------------------------------------------------
# Books: EPUB, comics

def epub(path, cover=True, chapters=4, epub3=True):
    css = "body { font-family: serif; line-height: 1.5; } h1 { text-align: center; } .note { color: #666; }"
    chapter_files = []
    for c in range(1, chapters + 1):
        head, paras = DOC_SECTIONS[(c - 1) % len(DOC_SECTIONS)]
        html = (f'<?xml version="1.0" encoding="UTF-8"?>\n<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en"><head><title>Chapter {c}</title>'
                f'<link rel="stylesheet" href="style.css"/></head><body><h1>Chapter {c}</h1><h2>{xml_escape(head)}</h2>'
                + "".join(f"<p>{xml_escape(p)}</p>" for p in paras * 3)
                + '<p class="note">End of the chapter.</p></body></html>')
        chapter_files.append((f"chapter{c}.xhtml", f"Chapter {c}: {head}", html))
    manifest = ['<item id="css" href="style.css" media-type="text/css"/>', '<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>']
    if epub3:
        manifest.append('<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>')
    if cover:
        manifest.append('<item id="cover" href="cover.png" media-type="image/png"' + (' properties="cover-image"' if epub3 else "") + "/>")
    manifest += [f'<item id="c{i}" href="{f}" media-type="application/xhtml+xml"/>' for i, (f, _, _) in enumerate(chapter_files, 1)]
    spine = "".join(f'<itemref idref="c{i}"/>' for i in range(1, chapters + 1))
    version = "3.0" if epub3 else "2.0"
    opf = (f'<?xml version="1.0" encoding="UTF-8"?>\n<package xmlns="http://www.idpf.org/2007/opf" version="{version}" unique-identifier="uid">'
           '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
           f'<dc:identifier id="uid">urn:uuid:5b1c1a00-0000-4000-8000-00000000000{1 if cover else 2}</dc:identifier>'
           f'<dc:title>{"The Sample Book" if cover else "A Book Without a Cover"}</dc:title><dc:creator>Sbircia Samples</dc:creator>'
           '<dc:language>en</dc:language><dc:publisher>sbircia</dc:publisher><dc:date>2026-01-15</dc:date>'
           '<dc:description>A book made for testing previews.</dc:description>'
           + ('<meta property="dcterms:modified">2026-01-15T12:00:00Z</meta>' if epub3 else "")
           + ('<meta name="cover" content="cover"/>' if cover else "")
           + f'</metadata><manifest>{"".join(manifest)}</manifest><spine toc="ncx">{spine}</spine></package>')
    nav = ('<?xml version="1.0" encoding="UTF-8"?>\n<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><head><title>Contents</title></head>'
           '<body><nav epub:type="toc"><h1>Contents</h1><ol>' + "".join(f'<li><a href="{f}">{xml_escape(t)}</a></li>' for f, t, _ in chapter_files) + "</ol></nav></body></html>")
    ncx = ('<?xml version="1.0" encoding="UTF-8"?>\n<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><head/><docTitle><text>Book</text></docTitle><navMap>'
           + "".join(f'<navPoint id="n{i}" playOrder="{i}"><navLabel><text>{xml_escape(t)}</text></navLabel><content src="{f}"/></navPoint>' for i, (f, t, _) in enumerate(chapter_files, 1))
           + "</navMap></ncx>")
    entries = [
        ("META-INF/container.xml", '<?xml version="1.0"?>\n<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles>'
         '<rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>'),
        ("OEBPS/content.opf", opf), ("OEBPS/toc.ncx", ncx), ("OEBPS/style.css", css),
    ]
    if epub3:
        entries.append(("OEBPS/nav.xhtml", nav))
    if cover:
        entries.append(("OEBPS/cover.png", draw_picture(600, 900, "The Sample Book", "Sbircia Samples", hue=0.02, seed=5)))
    entries += [(f"OEBPS/{f}", html) for f, _, html in chapter_files]
    zip_write(path, entries, ("mimetype", "application/epub+zip"))


def gen_books():
    epub(out("books/book.epub", "plugin epub"))
    epub(out("books/no-cover-epub2.epub", "plugin epub"), cover=False, chapters=2, epub3=False)
    pages = [(f"page{n:02d}.png", comic_page(n, 6)) for n in range(1, 7)]
    zip_write(out("books/comic.cbz", "plugin comics"), [("ComicInfo.xml", '<?xml version="1.0"?>\n<ComicInfo><Title>Sample comic</Title><Writer>Sbircia Samples</Writer><PageCount>6</PageCount></ComicInfo>')] + pages)
    with tempfile.TemporaryDirectory() as tmp:
        for name, data in pages:
            p = Path(tmp) / name
            p.write_bytes(data)
            os.utime(p, (EPOCH_UNIX, EPOCH_UNIX))
        names = [n for n, _ in pages]
        archive(out("books/comic.cbt", "plugin comics"), "ustar", tmp, names)
        archive(out("books/comic.cb7", "plugin comics"), "7zip", tmp, names)


# ---------------------------------------------------------------------------------------------
# Images

def gen_images():
    tmp = Path(tempfile.mkdtemp())
    try:
        src = tmp / "src.png"
        src.write_bytes(draw_picture(1280, 800, "Sbircia", "a sample image", hue=0.58, seed=2))
        write("images/picture.png", src.read_bytes(), "built-in image")
        write("images/transparent.png", draw_transparent_png(), "built-in image")
        write("images/tall.png", draw_picture(300, 1600, "Tall", "300 × 1600", hue=0.8, seed=3), "built-in image")
        write("images/tiny.png", draw_picture(16, 16, "", hue=0.1, seed=4), "built-in image")
        ffmpeg("-i", src, "-q:v", "4", out("images/picture.jpg", "built-in image"))
        ffmpeg("-i", src, "-quality", "70", out("images/picture.webp", "built-in image"))
        ffmpeg("-i", src, "-vf", "scale=320:-1", out("images/picture.bmp", "built-in image"))
        ffmpeg("-i", src, "-vf", "scale=640:-1", "-compression_algo", "deflate", out("images/picture.tiff", "built-in image"))
        ffmpeg("-i", src, "-distance", "2", out("images/picture.jxl", "built-in image"))
        ffmpeg("-i", src, "-c:v", "libaom-av1", "-still-picture", "1", "-crf", "40", "-cpu-used", "8", out("images/picture.avif", "built-in image"))
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=240x160:rate=10:duration=2", "-vf", "split[a][b];[a]palettegen[p];[b][p]paletteuse", "-loop", "0", out("images/animated.gif", "built-in image"))
        write("images/vector.svg", '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300" viewBox="0 0 400 300">\n'
              '  <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#3584e4"/><stop offset="1" stop-color="#9141ac"/></linearGradient></defs>\n'
              '  <rect width="400" height="300" rx="24" fill="url(#g)"/>\n'
              '  <circle cx="140" cy="150" r="60" fill="#fff" opacity="0.9"/><circle cx="140" cy="150" r="25" fill="#241f31"/>\n'
              '  <circle cx="260" cy="150" r="60" fill="#fff" opacity="0.9"/><circle cx="260" cy="150" r="25" fill="#241f31"/>\n'
              '  <text x="200" y="270" font-family="sans-serif" font-size="28" text-anchor="middle" fill="#fff">sbircia</text>\n</svg>\n', "built-in image")
    finally:
        shutil.rmtree(tmp)


# ---------------------------------------------------------------------------------------------
# Audio and video

def gen_media():
    tmp = Path(tempfile.mkdtemp())
    try:
        cover = tmp / "cover.png"
        cover.write_bytes(draw_picture(500, 500, "Sample Tune", "Sbircia Samples", hue=0.95, seed=6))
        # A short melody: three sine tones with a fade, stereo.
        melody = ("sine=f=440:d=1.5[a];sine=f=554.37:d=1.5[b];sine=f=659.25:d=2[c];"
                  "[a][b][c]concat=n=3:v=0:a=1,afade=t=in:d=0.05,afade=t=out:st=4.2:d=0.8,volume=0.5")
        tags = ["-metadata", "title=Sample Tune", "-metadata", "artist=Sbircia Samples", "-metadata", "album=Previews, Vol. 1",
                "-metadata", "date=2026", "-metadata", "track=1", "-metadata", "genre=Test"]
        base = tmp / "melody.wav"
        ffmpeg("-f", "lavfi", "-i", melody, "-ac", "2", "-ar", "44100", base)
        with_cover = ["-i", cover, "-map", "0:a", "-map", "1:v", "-disposition:v", "attached_pic", "-metadata:s:v", "comment=Cover (front)"]
        ffmpeg("-i", base, *with_cover, "-c:a", "libmp3lame", "-b:a", "128k", "-c:v", "png", "-id3v2_version", "3", *tags, out("audio/tune-with-cover.mp3", "plugin audio"))
        ffmpeg("-i", base, *with_cover, "-c:a", "flac", "-c:v", "png", *tags, out("audio/tune-with-cover.flac", "plugin audio"))
        ffmpeg("-i", base, *with_cover, "-c:a", "aac", "-b:a", "128k", "-c:v", "png", *tags, out("audio/tune-with-cover.m4a", "plugin audio"))
        ffmpeg("-i", base, "-c:a", "libvorbis", "-q:a", "3", *tags, out("audio/tune.ogg", "plugin audio"))
        ffmpeg("-i", base, "-c:a", "libopus", "-b:a", "64k", *tags, out("audio/tune.opus", "plugin audio"))
        ffmpeg("-i", base, "-c:a", "wavpack", *tags, out("audio/tune.wv", "plugin audio"))
        ffmpeg("-i", base, "-c:a", "libmp3lame", "-b:a", "96k", out("audio/no-tags.mp3", "plugin audio"))
        ffmpeg("-f", "lavfi", "-i", "sine=f=220:d=3,volume=0.4", "-ac", "1", "-ar", "22050", out("audio/mono-22khz.wav", "plugin audio"))
        ffmpeg("-f", "lavfi", "-i", "anoisesrc=d=1:c=pink:a=0.3:seed=1", "-ac", "2", "-c:a", "pcm_s24le", out("audio/noise-24bit.wav", "plugin audio"))
        ffmpeg("-f", "lavfi", "-i", "anullsrc=r=22050:cl=mono", "-t", "2", out("audio/silence.wav", "plugin audio"))
        # Video
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25:duration=4", "-f", "lavfi", "-i", "sine=f=440:d=4,volume=0.3",
               "-c:v", "libx264", "-preset", "veryfast", "-crf", "30", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "64k", "-shortest",
               "-metadata", "title=Sample video", out("video/landscape.mp4", "plugin video"))
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=270x480:rate=25:duration=3", "-c:v", "libvpx-vp9", "-b:v", "200k", "-deadline", "realtime", "-cpu-used", "8",
               out("video/portrait-no-audio.webm", "plugin video"))
        ffmpeg("-f", "lavfi", "-i", "mandelbrot=size=480x270:rate=25", "-t", "3", "-f", "lavfi", "-i", "sine=f=330:d=3,volume=0.3",
               "-c:v", "libsvtav1", "-preset", "12", "-crf", "45", "-pix_fmt", "yuv420p", "-c:a", "libopus", "-b:a", "48k", "-shortest",
               out("video/av1-opus.mkv", "plugin video"))
    finally:
        shutil.rmtree(tmp)


# ---------------------------------------------------------------------------------------------
# Archives

def gen_archives():
    tmp = Path(tempfile.mkdtemp())
    try:
        root = tmp / "project"
        files = {
            "README.md": "# Project\n\nA sample project inside an archive.\n",
            "src/main.rs": 'fn main() {\n    println!("hello");\n}\n',
            "src/lib/util.rs": "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            "docs/città e caffè.txt": "A file name with accents and spaces.\n",
            "docs/notes/2026/01/15/deep.txt": "A deeply nested file.\n",
            "data/sales.csv": csv_text(SALES_HEADER, SALES),
        }
        for rel, data in files.items():
            p = root / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(data)
        (root / "assets").mkdir()
        (root / "assets/logo.png").write_bytes(draw_picture(128, 128, "S", hue=0.6))
        (root / "empty-folder").mkdir()
        for p in sorted(root.rglob("*"), reverse=True):
            os.utime(p, (EPOCH_UNIX, EPOCH_UNIX))
        os.utime(root, (EPOCH_UNIX, EPOCH_UNIX))

        def tar(rel, *flags, fmt="ustar"):
            archive(out(rel, "plugin archive"), fmt, tmp, ["project"], *flags)

        zip_tree(out("archives/project.zip", "plugin archive"), tmp, "project")
        tar("archives/project.tar")
        tar("archives/project.tar.gz", "-z", "--options", "gzip:!timestamp")
        tar("archives/project.tar.bz2", "-j")
        tar("archives/project.tar.xz", "-J")
        tar("archives/project.tar.zst", "--zstd")
        tar("archives/project.7z", fmt="7zip")
        tar("archives/project.cpio", fmt="newc")
        tar("archives/project.iso", fmt="iso9660")  # the volume dates still change on every run
        # One file, gzip only (not a tar).
        write("archives/notes.txt.gz", gzip.compress(b"A single gzipped text file.\n" * 20, mtime=0))
        # Many entries.
        many = tmp / "many"
        many.mkdir()
        for i in range(1500):
            (many / f"file-{i:04d}.txt").write_text(f"{i}\n")
        zip_tree(out("archives/1500-files.zip", "plugin archive"), tmp, "many")
    finally:
        shutil.rmtree(tmp)


# ---------------------------------------------------------------------------------------------
# 3D models

def torus(R=1.0, r=0.38, nu=48, nv=24):
    verts, faces = [], []
    for i in range(nu):
        u = 2 * math.pi * i / nu
        for j in range(nv):
            v = 2 * math.pi * j / nv
            verts.append(((R + r * math.cos(v)) * math.cos(u), (R + r * math.cos(v)) * math.sin(u), r * math.sin(v)))
    for i in range(nu):
        for j in range(nv):
            a, b = i * nv + j, ((i + 1) % nu) * nv + j
            c, d = ((i + 1) % nu) * nv + (j + 1) % nv, i * nv + (j + 1) % nv
            faces += [(a, b, c), (a, c, d)]
    return verts, faces


def cube():
    v = [(x, y, z) for x in (-0.5, 0.5) for y in (-0.5, 0.5) for z in (-0.5, 0.5)]
    f = [(0, 2, 3), (0, 3, 1), (4, 5, 7), (4, 7, 6), (0, 1, 5), (0, 5, 4), (2, 6, 7), (2, 7, 3), (0, 4, 6), (0, 6, 2), (1, 3, 7), (1, 7, 5)]
    return v, f


def normal(a, b, c):
    ux, uy, uz = b[0] - a[0], b[1] - a[1], b[2] - a[2]
    vx, vy, vz = c[0] - a[0], c[1] - a[1], c[2] - a[2]
    n = (uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx)
    length = math.sqrt(sum(x * x for x in n)) or 1
    return tuple(x / length for x in n)


def gen_models():
    tv, tf = torus()
    cv, cf = cube()
    # ASCII STL (cube) and binary STL (torus).
    lines = ["solid cube"]
    for f in cf:
        a, b, c = (cv[i] for i in f)
        lines += [f"  facet normal {' '.join(f'{x:.6f}' for x in normal(a, b, c))}", "    outer loop"]
        lines += [f"      vertex {p[0]:.6f} {p[1]:.6f} {p[2]:.6f}" for p in (a, b, c)]
        lines += ["    endloop", "  endfacet"]
    write("models/cube-ascii.stl", "\n".join(lines + ["endsolid cube"]) + "\n", "plugin model3d")
    stl = bytearray(b"sbircia sample torus".ljust(80, b" ")) + struct.pack("<I", len(tf))
    for f in tf:
        a, b, c = (tv[i] for i in f)
        stl += struct.pack("<12fH", *normal(a, b, c), *a, *b, *c, 0)
    write("models/torus-binary.stl", bytes(stl), "plugin model3d")
    # OBJ with a material.
    obj = ["# torus", "mtllib torus.mtl", "o torus"] + [f"v {x:.5f} {y:.5f} {z:.5f}" for x, y, z in tv] + ["usemtl red"] + [f"f {a + 1} {b + 1} {c + 1}" for a, b, c in tf]
    write("models/torus.obj", "\n".join(obj) + "\n", "plugin model3d")
    write("models/torus.mtl", "newmtl red\nKd 0.85 0.2 0.2\n", "built-in text")
    # PLY with vertex colours.
    ply = ["ply", "format ascii 1.0", f"element vertex {len(tv)}", "property float x", "property float y", "property float z",
           "property uchar red", "property uchar green", "property uchar blue", f"element face {len(tf)}", "property list uchar int vertex_indices", "end_header"]
    ply += [f"{x:.5f} {y:.5f} {z:.5f} {int(127 + 127 * math.cos(math.atan2(y, x)))} 120 {int(127 + 127 * math.sin(math.atan2(y, x)))}" for x, y, z in tv]
    ply += [f"3 {a} {b} {c}" for a, b, c in tf]
    write("models/torus-colours.ply", "\n".join(ply) + "\n", "plugin model3d")
    # glTF (embedded buffer) and GLB.
    pos = b"".join(struct.pack("<3f", *v) for v in tv)
    idx = b"".join(struct.pack("<3H", *f) for f in tf)
    buf = pos + idx
    mins = [min(v[i] for v in tv) for i in range(3)]
    maxs = [max(v[i] for v in tv) for i in range(3)]

    def gltf(uri=None):
        g = {"asset": {"version": "2.0", "generator": "sbircia samples"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": "torus"}],
             "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
             "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [0.2, 0.5, 0.9, 1], "metallicFactor": 0.1, "roughnessFactor": 0.6}}],
             "buffers": [{"byteLength": len(buf)}],
             "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": len(pos), "target": 34962}, {"buffer": 0, "byteOffset": len(pos), "byteLength": len(idx), "target": 34963}],
             "accessors": [{"bufferView": 0, "componentType": 5126, "count": len(tv), "type": "VEC3", "min": mins, "max": maxs},
                           {"bufferView": 1, "componentType": 5123, "count": len(tf) * 3, "type": "SCALAR"}]}
        if uri:
            g["buffers"][0]["uri"] = uri
        return g

    write("models/torus.gltf", json.dumps(gltf("data:application/octet-stream;base64," + base64.b64encode(buf).decode()), indent=1), "plugin model3d")
    js = json.dumps(gltf(), separators=(",", ":")).encode()
    js += b" " * (-len(js) % 4)
    bin_chunk = buf + b"\0" * (-len(buf) % 4)
    glb = struct.pack("<III", 0x46546C67, 2, 12 + 8 + len(js) + 8 + len(bin_chunk)) + struct.pack("<II", len(js), 0x4E4F534A) + js + struct.pack("<II", len(bin_chunk), 0x004E4942) + bin_chunk
    write("models/torus.glb", glb, "plugin model3d")
    # 3MF: one plain (a CAD export), one with a slicer's plate image.
    model = ('<?xml version="1.0" encoding="UTF-8"?>\n<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices>'
             + "".join(f'<vertex x="{x * 20:.4f}" y="{y * 20:.4f}" z="{z * 20 + 8:.4f}"/>' for x, y, z in tv)
             + "</vertices><triangles>" + "".join(f'<triangle v1="{a}" v2="{b}" v3="{c}"/>' for a, b, c in tf)
             + '</triangles></mesh></object></resources><build><item objectid="1"/></build></model>')
    parts = [
        ("[Content_Types].xml", '<?xml version="1.0" encoding="UTF-8"?>\n<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
         '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
         '<Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/><Default Extension="png" ContentType="image/png"/></Types>'),
        ("_rels/.rels", '<?xml version="1.0" encoding="UTF-8"?>\n<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
         '<Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>'),
        ("3D/3dmodel.model", model),
    ]
    zip_write(out("models/torus-cad.3mf", "plugin model3d"), parts)
    zip_write(out("models/torus-slicer.3mf", "plugin model3d"), parts + [("Metadata/plate_1.png", draw_picture(512, 512, "Plate 1", "slicer preview", hue=0.35, seed=8))])


# ---------------------------------------------------------------------------------------------
# Edge cases

def gen_edge():
    write("edge/text-named.png", "This is text, but the name says PNG.\n")
    write("edge/png-named.txt", draw_picture(200, 120, "PNG", hue=0.4), "built-in text")
    pdf = (OUT / "documents/document.pdf").read_bytes()
    write("edge/truncated.pdf", pdf[: len(pdf) // 3], "file info")  # the plugin fails, the fallback shows
    z = (OUT / "archives/project.zip").read_bytes()
    write("edge/truncated.zip", z[: len(z) // 2], "file info")
    write("edge/not-really.epub", b"PK\x03\x04 this is not an EPUB at all", "file info")
    write("edge/random.bin", random.Random(9).randbytes(4096), "file info")
    write("edge/name with spaces & accents è ü.txt", "A file name with spaces and accents.\n", "built-in text")
    write("edge/.hidden-file", "A hidden file.\n", "built-in text")
    write("edge/" + "very-long-name-" * 12 + ".txt", "A very long file name.\n", "built-in text")
    write("edge/nul-bytes.txt", b"text with\x00NUL bytes\x00inside\n" * 5, "built-in text")


# ---------------------------------------------------------------------------------------------
# Big files: not in git, for the performance checks

def gen_big():
    BIG.mkdir(exist_ok=True)
    print("big: csv")
    rng = random.Random(1)
    with open(BIG / "200k-rows.csv", "w") as f:
        f.write(",".join(SALES_HEADER) + "\n")
        for chunk in range(20):
            f.write("".join(",".join(str(v) for v in r) + "\n" for r in sales_rows(10_000, rng)))
    print("big: log")
    with open(BIG / "50mb.log", "w") as f:
        line = "2026-01-15T12:00:00Z INFO worker-1 request {} took {} ms and returned a fairly long message\n"
        for i in range(550_000):
            f.write(line.format(i, i % 900))
    print("big: json")
    (BIG / "20mb.json").write_text(json.dumps([{"id": i, "name": f"item {i}", "tags": ["a", "b"], "value": i * 0.5} for i in range(300_000)]))
    print("big: sqlite")
    gen_sqlite(BIG / "1m-rows.sqlite", SALES, extra_rows=1_000_000)
    print("big: pdf")
    pdf_document(BIG / "long.pdf", pages_extra=300)
    print("big: markdown")
    (BIG / "huge.md").write_text(markdown_doc() * 400)
    print("big: one line")
    (BIG / "one-line-10mb.txt").write_text("x" * 10_000_000)
    print("big: image")
    (BIG / "8000x6000.png").write_bytes(draw_picture(8000, 6000, "8000 × 6000", "a big image", hue=0.7, seed=11))


# bsdtar writes the current time in many places of an ISO image: when the content is the same,
# the previous image is kept, so regenerating does not change it.
KEEP_IF_SAME = ["archives/project.iso"]


def listing(data):
    with tempfile.NamedTemporaryFile() as f:
        f.write(data)
        f.flush()
        names = subprocess.run(["bsdtar", "-tvf", f.name], capture_output=True, check=True, text=True).stdout
        names = [line for line in names.splitlines() if not line.endswith(" .")]  # the root has the current time
        contents = subprocess.run(["bsdtar", "-xOf", f.name], capture_output=True, check=True).stdout
    return names, contents


def main():
    big = "--big" in sys.argv[1:]
    previous = {rel: (OUT / rel).read_bytes() for rel in KEEP_IF_SAME if (OUT / rel).exists()}
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir()
    for step in (gen_text, gen_markdown, gen_structured, gen_tables, gen_documents, gen_books, gen_images, gen_media, gen_archives, gen_models, gen_edge):
        print(step.__name__.removeprefix("gen_"))
        step()
    for rel, old in previous.items():
        if listing(old) == listing((OUT / rel).read_bytes()):
            (OUT / rel).write_bytes(old)
    for p in OUT.rglob("*"):
        os.utime(p, (EPOCH_UNIX, EPOCH_UNIX))
    (OUT / "EXPECTED").write_text(
        "# file, a TAB (or spaces), what should preview it (the end of the window subtitle). Written by samples/generate.py;\n"
        "# add lines by hand for files you add yourself.\n"
        + "".join(f"{k}\t{v}\n" for k, v in sorted(EXPECTED.items())))
    if big:
        gen_big()
    total = sum(p.stat().st_size for p in OUT.rglob("*") if p.is_file())
    print(f"{sum(1 for p in OUT.rglob('*') if p.is_file())} files, {total / 1e6:.1f} MB in {OUT}")


if __name__ == "__main__":
    main()
