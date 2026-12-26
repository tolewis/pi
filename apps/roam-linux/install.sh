#!/bin/sh
# Installs the app for this user, under ~/.local: ./install.sh [BINARY] (default: a release build made now).
set -eu
cd "$(dirname "$0")"
binary=${1:-}
if [ -z "$binary" ]; then
	cargo build --release --locked
	binary=target/release/pi-roam-desktop
fi
share=${XDG_DATA_HOME:-$HOME/.local/share}
install -Dm755 "$binary" "$HOME/.local/bin/pi-roam-desktop"
install -Dm644 data/co.teamlewis.PiRoam.png "$share/icons/hicolor/256x256/apps/co.teamlewis.PiRoam.png"
install -Dm644 data/co.teamlewis.PiRoam.desktop "$share/applications/co.teamlewis.PiRoam.desktop"
# The launcher's PATH may lack ~/.local/bin.
sed -i "s|^Exec=.*|Exec=$HOME/.local/bin/pi-roam-desktop|" "$share/applications/co.teamlewis.PiRoam.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database -q "$share/applications" || true
echo "Installed $HOME/.local/bin/pi-roam-desktop"
