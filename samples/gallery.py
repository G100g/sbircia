#!/usr/bin/env python3
"""Open every sample in sbircia, light and dark, and make a page of screenshots.

Runs a headless GNOME Shell compositor (mutter), so nothing appears on screen, and uses the
debug build's snapshot hook (src/snapshot.rs). For each file it checks what previewed it
against the EXPECTED list, so a file that suddenly falls back to another viewer stands out.

Usage: samples/gallery.py [--big] [--no-build] [--jobs N] [FILTER...]
  FILTER   only files whose path contains one of these words (e.g. tables audio)
  --big    include samples/big (make it with samples/generate.py --big)
Output: target/gallery/index.html. Exit status 1 if a file fails or is not previewed as expected.
Needs: mutter, dbus-run-session.
"""

import html
import os
import re
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
BIN = REPO / "target/debug/sbircia"
GALLERY = REPO / "target/gallery"
SOURCES = [HERE / "files", HERE / "extra"]
THEMES = {"light": "prefer-light", "dark": "prefer-dark"}
# An EXPECTED line: a file name, then spaces or a TAB, then what previews it.
EXPECTED_LINE = re.compile(r"^(?P<file>.+?)\s+(?P<what>(?:plugin|script|built-in) \S+|thumbnail|file info)\s*$")


def parse_args(argv):
    opts = {"big": False, "build": True, "jobs": 4, "filters": []}
    it = iter(argv)
    for a in it:
        if a == "--big":
            opts["big"] = True
        elif a == "--no-build":
            opts["build"] = False
        elif a == "--jobs":
            opts["jobs"] = int(next(it))
        elif a in ("-h", "--help"):
            print(__doc__)
            sys.exit(0)
        else:
            opts["filters"].append(a)
    return opts


def samples(opts):
    sources = SOURCES + ([HERE / "big"] if opts["big"] else [])
    found, expected = [], {}
    for src in sources:
        if not src.is_dir():
            continue
        exp = src / "EXPECTED"
        if exp.exists():
            for line in exp.read_text().splitlines():
                m = EXPECTED_LINE.match(line)
                if m and not line.startswith("#"):
                    expected[src / m["file"]] = m["what"]
        for p in sorted(src.rglob("*")):
            if p.is_file() and p.name not in ("EXPECTED", "README.md") and not p.name.startswith(".gitkeep"):
                rel = str(p.relative_to(HERE))
                if not opts["filters"] or any(f in rel for f in opts["filters"]):
                    found.append(p)
    return found, expected


def shoot(path, theme, display, outdir):
    rel = path.relative_to(HERE)
    png = outdir / f"{str(rel).replace('/', '__')}.{theme}.png"
    env = dict(
        os.environ,
        WAYLAND_DISPLAY=display,
        GDK_BACKEND="wayland",
        GDK_DEBUG="no-portals",
        ADW_DISABLE_PORTAL="1",
        ADW_DEBUG_COLOR_SCHEME=THEMES[theme],
        GTK_A11Y="none",
        GIO_USE_VFS="local",
        GSK_RENDERER="gl",
        GDK_DISABLE="vulkan",
        LANGUAGE="en",
        LC_ALL="C.UTF-8",
        # No sound from the audio and video samples.
        PIPEWIRE_REMOTE="/nonexistent",
        PULSE_SERVER="unix:/nonexistent",
        SBIRCIA_SCRIPT_PATH=str(REPO / "scripts"),
        SBIRCIA_SNAPSHOT=str(png),
    )
    start = time.monotonic()
    try:
        r = subprocess.run([BIN, path], env=env, capture_output=True, text=True, timeout=45)
        ok, stdout, stderr = r.returncode == 0 and png.exists(), r.stdout, r.stderr
    except subprocess.TimeoutExpired as e:
        ok, stdout, stderr = False, "", f"timeout\n{e.stderr or ''}"
    title, _, subtitle = stdout.strip().partition("\t")
    return {"theme": theme, "png": png.name if png.exists() else None, "ok": ok, "title": title, "subtitle": subtitle,
            "stderr": stderr.strip()[-2000:], "secs": time.monotonic() - start}


def inner(opts):
    display = f"sbircia-gallery-{os.getpid()}"
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR", tempfile.gettempdir()))
    log = open(GALLERY / "mutter.log", "w")
    mutter = subprocess.Popen(["mutter", "--headless", "--wayland", "--no-x11", "--virtual-monitor", "1100x800", "--wayland-display", display],
                              stdout=log, stderr=subprocess.STDOUT)
    try:
        for _ in range(100):
            if (runtime / display).exists():
                break
            time.sleep(0.1)
        else:
            sys.exit("gallery: mutter did not start, see target/gallery/mutter.log")
        time.sleep(1)
        files, expected = samples(opts)
        shots = GALLERY / "shots"
        shots.mkdir(exist_ok=True)
        jobs = [(p, t) for p in files for t in THEMES]
        print(f"gallery: {len(files)} files, {len(jobs)} screenshots")
        with ThreadPoolExecutor(opts["jobs"]) as pool:
            results = list(pool.map(lambda j: shoot(j[0], j[1], display, shots), jobs))
    finally:
        mutter.terminate()
        mutter.wait()
    by_file = {}
    for (path, _), res in zip(jobs, results):
        by_file.setdefault(path, []).append(res)
    return report(by_file, expected)


def report(by_file, expected):
    problems = []
    sections = {}
    for path, results in by_file.items():
        rel = path.relative_to(HERE)
        want = expected.get(path)
        got = results[0]["subtitle"].rsplit(" · ", 1)[-1] if results[0]["subtitle"] else ""
        failed = [r for r in results if not r["ok"]]
        wrong = want is not None and got != want
        if failed:
            problems.append(f"FAIL  {rel}: {failed[0]['stderr'].splitlines()[-1] if failed[0]['stderr'] else 'no screenshot'}")
        elif not results[0]["subtitle"]:
            problems.append(f"STUCK {rel}: still loading after 20 seconds")
        elif wrong:
            problems.append(f"WRONG {rel}: previewed by “{got}”, expected “{want}”")
        status = "fail" if failed else "wrong" if wrong or not results[0]["subtitle"] else "ok" if want else "unchecked"
        cards = "".join(
            f'<figure><a href="shots/{r["png"]}"><img loading="lazy" src="shots/{r["png"]}"></a><figcaption>{r["theme"]} · {r["secs"]:.1f}s</figcaption></figure>'
            if r["png"] else f'<figure class="missing"><pre>{html.escape(r["stderr"] or "no screenshot")}</pre></figure>'
            for r in results)
        note = f"expected: {html.escape(want)}" if wrong else ""
        sections.setdefault(rel.parts[1] if len(rel.parts) > 2 else rel.parts[0], []).append(
            f'<section class="{status}"><h3>{html.escape(str(rel))}</h3><p class="sub">{html.escape(results[0]["subtitle"])} <b>{note}</b></p><div class="row">{cards}</div></section>')
    page = f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>sbircia samples</title>
<style>
body {{ font: 14px/1.4 system-ui, sans-serif; margin: 24px; background: #f6f5f4; color: #222; }}
h2 {{ margin-top: 40px; border-bottom: 1px solid #ccc; }}
section {{ display: inline-block; vertical-align: top; margin: 0 16px 24px 0; padding: 8px; background: #fff; border-radius: 8px; border-left: 6px solid #ccc; }}
section.ok {{ border-left-color: #2ec27e; }} section.wrong {{ border-left-color: #e5a50a; }} section.fail {{ border-left-color: #e01b24; }}
h3 {{ margin: 0; font-size: 14px; }} .sub {{ margin: 2px 0 6px; color: #666; font-size: 12px; max-width: 760px; }}
.row {{ display: flex; gap: 8px; }} figure {{ margin: 0; }} img {{ width: 370px; border-radius: 6px; display: block; }}
figcaption {{ font-size: 11px; color: #888; }} .missing pre {{ width: 370px; white-space: pre-wrap; font-size: 11px; color: #a00; }}
ul.problems li {{ font-family: monospace; }}
</style></head><body>
<h1>sbircia samples</h1>
<p>{len(by_file)} files · {len(problems)} problems · generated {time.strftime("%Y-%m-%d %H:%M")}</p>
{"<ul class='problems'>" + "".join(f"<li>{html.escape(p)}</li>" for p in problems) + "</ul>" if problems else ""}
""" + "".join(f"<h2>{html.escape(name)}</h2>" + "".join(items) for name, items in sections.items()) + "</body></html>\n"
    (GALLERY / "index.html").write_text(page)
    for p in problems:
        print(p)
    print(f"gallery: {len(by_file)} files, {len(problems)} problems → {GALLERY / 'index.html'}")
    return 1 if problems else 0


def main():
    opts = parse_args(sys.argv[1:])
    if os.environ.get("SBIRCIA_GALLERY_INNER"):
        sys.exit(inner(opts))
    if opts["build"]:
        subprocess.run(["cargo", "build", "--quiet"], cwd=REPO, check=True)
    if GALLERY.exists():
        for p in (GALLERY / "shots").glob("*.png"):
            p.unlink()
    GALLERY.mkdir(parents=True, exist_ok=True)
    # A private D-Bus session: the samples must not reach the desktop's services.
    env = dict(os.environ, SBIRCIA_GALLERY_INNER="1")
    sys.exit(subprocess.run(["dbus-run-session", "--", sys.executable, __file__, *sys.argv[1:]], env=env).returncode)


if __name__ == "__main__":
    main()
