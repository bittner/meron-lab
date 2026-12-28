#!/usr/bin/env bash
# Unpacks the tarball made by gnome/package.sh, or the one given, into
# snap/local, for snapcraft to pack: snap/stage.sh [TARBALL]
set -euo pipefail

tarball=$(realpath "${1:-$(dirname "$0")/../gnome/dist/meron-gnome-linux-amd64.tar.gz}")
cd "$(dirname "$0")"
rm -rf local
mkdir local
tar -xzf "$tarball" -C local --strip-components=1
# The store updates the snap, so the app is not to replace itself.
rm -r local/share/meron-gnome
# The entry is renamed, so windows are matched to it by this.
echo 'StartupWMClass=jp.nonbili.meron.gnome' >>local/share/applications/jp.nonbili.meron.gnome.desktop
