#!/bin/sh
# Source tarball with the Rust crates vendored, so that packages build offline:
#   packaging/make-dist.sh [OUTDIR]   ->  OUTDIR/sbircia-VERSION.tar.gz  (default: target/dist)
# Packs a commit, not uncommitted changes: HEAD, or REF=<tag or commit> from the environment.
set -eu
cd "$(dirname "$0")/.."

OUT="$(realpath -m "${1:-target/dist}")"
REF="${REF:-HEAD}"
VERSION="$(git show "$REF:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"
NAME="sbircia-$VERSION"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

git archive --format=tar --prefix="$NAME/" "$REF" | tar -x -C "$WORK"
(
    cd "$WORK/$NAME"
    mkdir -p .cargo
    cargo vendor --quiet --locked --versioned-dirs vendor > .cargo/config.toml
)
mkdir -p "$OUT"
# Reproducible: fixed owner, order and timestamps (the commit's date).
tar --sort=name --owner=0 --group=0 --numeric-owner \
    --mtime="@$(git log -1 --format=%ct "$REF")" \
    -C "$WORK" -czf "$OUT/$NAME.tar.gz" "$NAME"
echo "$OUT/$NAME.tar.gz"
