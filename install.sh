#!/bin/sh
# Install sbircia for the current user (no root needed).
# Use: ./install.sh            build + install
#      ./install.sh uninstall  remove everything (Sushi comes back)
set -eu

BIN="$HOME/.local/bin/sbircia"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}/sbircia"
SCRIPTS="$DATA/scripts"
OLD_PLUGINS="$DATA/plugins"   # before scripts were called scripts
SERVICE="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services/org.gnome.NautilusPreviewer.service"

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
    rm -rf "$SCRIPTS" "$OLD_PLUGINS"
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
# Scripts replaced by a plugin with the same name: an installed copy would hide the plugin.
rm -rf "$SCRIPTS/pdf"

# Old layout: remove the copies this script installed there, keep anything else.
if [ -d "$OLD_PLUGINS" ]; then
    rm -rf "$OLD_PLUGINS/3mf" "$OLD_PLUGINS/pdf" "$OLD_PLUGINS/archive"
    rmdir "$OLD_PLUGINS" 2>/dev/null \
    || echo "Note: $OLD_PLUGINS is no longer read. Move your scripts to $SCRIPTS and rename plugin.toml to script.toml."
fi

# The user D-Bus directory has priority over /usr/share: Sushi stays installed but unused.
mkdir -p "$(dirname "$SERVICE")"
sed "s|@BIN@|$BIN|" data/org.gnome.NautilusPreviewer.service.in > "$SERVICE"

stop_previewer
echo "Installed. Open Nautilus, select a file, press the space bar."
echo "Scripts: $SCRIPTS   (plugins and scripts: sbircia --list)"
