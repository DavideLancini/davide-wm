#!/bin/sh
# Installs the entries of the apps that run inside davide-wm (the file
# manager, the file chooser behind its portal, tg, wa, contacts, mail, notes, tasks): the commands
# davide-files, davide-tg, davide-wa, davide-contacts, davide-mail, davide-notes and davide-tasks (copies in ~/7Scripts that ask davide-wm over its socket),
# the desktop entries (the file manager's as the folder handler). Their D-Bus
# names (FileManager1, the portal's chooser, tg's) are davide-wm's own now:
# the activation files of the days they were programs of their own go.
set -eu
cd "$(dirname "$0")/.."
bin="$HOME/7Scripts"
mkdir -p "$bin" "$HOME/.local/share/applications"
for b in davide-files davide-tg davide-wa davide-contacts davide-mail davide-notes davide-tasks; do
    install -m755 "dist/apps/$b" "$bin/$b.new"
    mv -f "$bin/$b.new" "$bin/$b"
done
rm -f "$bin/davide-chooser" \
    "$HOME/.local/share/dbus-1/services/org.freedesktop.FileManager1.service" \
    "$HOME/.local/share/dbus-1/services/org.freedesktop.impl.portal.desktop.davideapps.service"
cp dist/apps/*.desktop "$HOME/.local/share/applications/"
xdg-mime default davide-files.desktop inode/directory
