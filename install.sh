#!/bin/sh
# Install sbircia for the current user (no root needed).
# Use: ./install.sh            build + install
#      ./install.sh uninstall  remove everything (Sushi comes back)
set -eu

BIN="$HOME/.local/bin/sbircia"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}/sbircia"
SCRIPTS="$DATA/scripts"
SERVICE="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services/org.gnome.NautilusPreviewer.service"
# sbircia reads translations from share/locale beside its bin folder (src/i18n.rs).
LOCALE="$HOME/.local/share/locale"

reload_bus() {
    # dbus-broker does not see service directories created after it started:
    # tell it to rescan, otherwise Sushi stays active.
    busctl --user call org.freedesktop.DBus /org/freedesktop/DBus \
        org.freedesktop.DBus ReloadConfig >/dev/null 2>&1 \
    || dbus-send --session --type=method_call --dest=org.freedesktop.DBus \
        /org/freedesktop/DBus org.freedesktop.DBus.ReloadConfig 2>/dev/null \
    || true
}

stop_previewer() {
    reload_bus
    # Stop the running previewer (Sushi or sbircia) so D-Bus starts the new one.
    pkill -f 'NautilusPreviewer|/usr/bin/sushi' 2>/dev/null || true
    pkill -x sbircia 2>/dev/null || true
    nautilus -q 2>/dev/null || true
}

if [ "${1:-}" = "uninstall" ]; then
    rm -f "$BIN" "$SERVICE"
    rm -rf "$SCRIPTS"
    rm -f "$LOCALE"/*/LC_MESSAGES/sbircia.mo
    stop_previewer
    echo "sbircia removed."
    exit 0
fi

cd "$(dirname "$0")"
cargo build --release

install -Dm755 target/release/sbircia "$BIN"

mkdir -p "$SCRIPTS"
cp -r scripts/. "$SCRIPTS/"
chmod +x "$SCRIPTS"/*/*.sh

# Translations: po/<lang>.po -> share/locale/<lang>/LC_MESSAGES/sbircia.mo
if command -v msgfmt >/dev/null; then
    for lang in $(grep -v '^#' po/LINGUAS); do
        mkdir -p "$LOCALE/$lang/LC_MESSAGES"
        msgfmt -o "$LOCALE/$lang/LC_MESSAGES/sbircia.mo" "po/$lang.po"
    done
else
    echo "msgfmt not found (package gettext): the interface will be in English."
fi

# The user D-Bus directory has priority over /usr/share: Sushi stays installed but unused.
mkdir -p "$(dirname "$SERVICE")"
sed "s|@BIN@|$BIN|" data/org.gnome.NautilusPreviewer.service.in > "$SERVICE"

stop_previewer
echo "Installed. Open Nautilus, select a file, press the space bar."
echo "Scripts: $SCRIPTS   (plugins and scripts: sbircia --list)"
