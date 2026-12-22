#!/bin/sh
# Install sbircia for the current user (no root needed).
# Use: ./install.sh            build + install
#      ./install.sh uninstall  remove everything (Sushi comes back)
set -eu

BIN="$HOME/.local/bin/sbircia"
PLUGINS="${XDG_DATA_HOME:-$HOME/.local/share}/sbircia/plugins"
SERVICE="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services/org.gnome.NautilusPreviewer.service"

stop_previewer() {
    # Stop the running previewer (Sushi or sbircia) so D-Bus starts the new one.
    pkill -f 'NautilusPreviewer|/usr/bin/sushi' 2>/dev/null || true
    pkill -x sbircia 2>/dev/null || true
    nautilus -q 2>/dev/null || true
}

if [ "${1:-}" = "uninstall" ]; then
    rm -f "$BIN" "$SERVICE"
    rm -rf "$PLUGINS"
    stop_previewer
    echo "sbircia removed."
    exit 0
fi

cd "$(dirname "$0")"
cargo build --release

install -Dm755 target/release/sbircia "$BIN"

mkdir -p "$PLUGINS"
cp -r plugins/. "$PLUGINS/"
chmod +x "$PLUGINS"/*/*.sh

# The user D-Bus directory has priority over /usr/share: Sushi stays installed but unused.
mkdir -p "$(dirname "$SERVICE")"
sed "s|@BIN@|$BIN|" data/org.gnome.NautilusPreviewer.service.in > "$SERVICE"

stop_previewer
echo "Installed. Open Nautilus, select a file, press the space bar."
echo "Plugins: $PLUGINS   (list: sbircia --list-plugins)"
