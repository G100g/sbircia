#!/bin/sh
# Build and install into ~/.local.
set -eu
cargo build --release
install -Dm755 target/release/sbircia "$HOME/.local/bin/sbircia"
echo "installed"
