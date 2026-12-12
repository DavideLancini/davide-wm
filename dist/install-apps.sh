#!/bin/sh
# Builds the apps (davide-files, davide-chooser, davide-tg) and installs
# them for the current user: the binaries (copies in ~/7Scripts; the build
# is removed afterwards), D-Bus activation for FileManager1 and the file
# chooser davide-wm's portal forwards to, the desktop entries (the file
# manager's as the folder handler). Only these crates are built: davide-wm
# itself goes through run.sh.
set -eu
cd "$(dirname "$0")/.."
cargo build --release -p apps
bin="$HOME/7Scripts"
mkdir -p "$bin" "$HOME/.local/share/dbus-1/services" "$HOME/.local/share/applications"
for b in davide-files davide-chooser davide-tg; do
    install -m755 "target/release/$b" "$bin/$b.new"
    mv -f "$bin/$b.new" "$bin/$b"
done
cargo clean --release -p apps -p files -p tg
for f in dist/apps/*.service; do
    sed "s|@BIN@|$bin|" "$f" > "$HOME/.local/share/dbus-1/services/$(basename "$f")"
done
cp dist/apps/*.desktop "$HOME/.local/share/applications/"
xdg-mime default davide-files.desktop inode/directory
