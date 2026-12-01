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
install -Dm644 "$root/data/ryfile.svg" "$dest$prefix/share/icons/hicolor/scalable/apps/ryfile.svg"
install -Dm644 "$root/assets/ryfile.png" "$dest$prefix/share/icons/hicolor/256x256/apps/ryfile.png"
install -Dm644 "$root/LICENSE" "$dest$prefix/share/licenses/ryfile/LICENSE"
install -Dm644 "$root/README.md" "$dest$prefix/share/doc/ryfile/README.md"
