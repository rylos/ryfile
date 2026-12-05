#!/bin/sh
# Installs a built ryfile: install.sh [DESTDIR] [PREFIX]
#   ./packaging/install.sh "$pkgdir" /usr      (packages)
#   sudo ./packaging/install.sh "" /usr/local  (by hand)
set -eu
dest=${1:-}
prefix=${2:-/usr/local}
root=$(cd "$(dirname "$0")/.." && pwd)
bin=${BIN:-$root/target/release/ryfile}
install -Dm755 "$bin" "$dest$prefix/bin/ryfile"
install -Dm644 "$root/data/ryfile.desktop" "$dest$prefix/share/applications/ryfile.desktop"
# other applications' Open and Save dialogs (opt-in, see the README): the portal backend's
# description, the D-Bus service that starts it (by its full path) and its windows' app id
install -Dm644 "$root/data/ryfile-chooser.desktop" "$dest$prefix/share/applications/ryfile-chooser.desktop"
install -Dm644 "$root/data/ryfile.portal" "$dest$prefix/share/xdg-desktop-portal/portals/ryfile.portal"
service=org.freedesktop.impl.portal.desktop.ryfile.service
install -d "$dest$prefix/share/dbus-1/services"
sed "s|^Exec=/usr/bin/ryfile|Exec=$prefix/bin/ryfile|" "$root/data/$service" > "$dest$prefix/share/dbus-1/services/$service"
chmod 644 "$dest$prefix/share/dbus-1/services/$service"
install -Dm644 "$root/data/ryfile.svg" "$dest$prefix/share/icons/hicolor/scalable/apps/ryfile.svg"
install -Dm644 "$root/assets/ryfile.png" "$dest$prefix/share/icons/hicolor/256x256/apps/ryfile.png"
install -Dm644 "$root/LICENSE" "$dest$prefix/share/licenses/ryfile/LICENSE"
install -Dm644 "$root/README.md" "$dest$prefix/share/doc/ryfile/README.md"
