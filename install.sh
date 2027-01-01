#!/bin/sh
# Build and install sbircia.
#
#   ./install.sh                 build, install in ~/.local and enable it for your user
#   ./install.sh uninstall       disable it and remove that install (Sushi comes back)
#
# For packagers and system-wide installs:
#   ./install.sh --prefix /usr --destdir "$pkgdir" --no-build
# installs the files only: each user turns sbircia on with `sbircia --enable`.
set -eu

PREFIX="$HOME/.local"
DESTDIR=""
BUILD=1
ACTION=install

while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) PREFIX="$2"; shift 2 ;;
        --prefix=*) PREFIX="${1#*=}"; shift ;;
        --destdir) DESTDIR="$2"; shift 2 ;;
        --destdir=*) DESTDIR="${1#*=}"; shift ;;
        --no-build) BUILD=0; shift ;;
        uninstall) ACTION=uninstall; shift ;;
        -h|--help) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) echo "install.sh: unknown option $1" >&2; exit 2 ;;
    esac
done

# The user install is the one whose files live in ~/.local and that we enable ourselves.
USER_INSTALL=0
[ "$PREFIX" = "$HOME/.local" ] && [ -z "$DESTDIR" ] && USER_INSTALL=1

ROOT="$DESTDIR$PREFIX"
BIN="$ROOT/bin/sbircia"
SHARE="$ROOT/share"
if [ "$USER_INSTALL" = 1 ]; then
    # sbircia reads scripts from $XDG_DATA_HOME (src/scripts.rs).
    SHARE_DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
else
    SHARE_DATA="$SHARE"
fi
SCRIPTS="$SHARE_DATA/sbircia/scripts"
# sbircia reads translations from share/locale beside its bin folder (src/i18n.rs).
LOCALE="$SHARE/locale"
METAINFO="$SHARE/metainfo/io.github.g100g.Sbircia.metainfo.xml"

if [ "$ACTION" = uninstall ]; then
    [ "$USER_INSTALL" = 1 ] && [ -x "$BIN" ] && "$BIN" --disable || true
    rm -f "$BIN" "$METAINFO"
    rm -rf "$SCRIPTS"
    rm -f "$LOCALE"/*/LC_MESSAGES/sbircia.mo
    echo "sbircia removed from $ROOT."
    exit 0
fi

cd "$(dirname "$0")"
[ "$BUILD" = 1 ] && cargo build --release

install -Dm755 target/release/sbircia "$BIN"

for file in scripts/*/*; do
    case "$file" in
        *.sh|*.py) mode=755 ;;
        *) mode=644 ;;
    esac
    install -Dm"$mode" "$file" "$SCRIPTS/${file#scripts/}"
done

install -Dm644 data/io.github.g100g.Sbircia.metainfo.xml "$METAINFO"

# Translations: po/<lang>.po -> share/locale/<lang>/LC_MESSAGES/sbircia.mo
if command -v msgfmt >/dev/null; then
    for lang in $(grep -v '^#' po/LINGUAS); do
        mkdir -p "$LOCALE/$lang/LC_MESSAGES"
        msgfmt -o "$LOCALE/$lang/LC_MESSAGES/sbircia.mo" "po/$lang.po"
    done
else
    echo "msgfmt not found (package gettext): the interface will be in English."
fi

if [ "$USER_INSTALL" = 1 ]; then
    # Writes ~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service, which has
    # priority over Sushi's in /usr/share: Sushi stays installed but unused.
    "$BIN" --enable
    echo "Scripts: $SCRIPTS   (plugins and scripts: sbircia --list)"
else
    echo "Installed in $ROOT. Each user enables it with: sbircia --enable"
fi
