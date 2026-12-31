#!/usr/bin/env bash
# Brings the Flatpak's sources in step with meron.rev and both Cargo.lock
# files: the Meron archive in jp.nonbili.meron.gnome.yml, and the crates in
# cargo-sources.json, which Flatpak builds take offline. Needs uv.
set -euo pipefail

cd "$(dirname "$0")"
manifest=jp.nonbili.meron.gnome.yml
rev=$(cat ../../meron.rev)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Flatpak's own generator, at a known version.
tools=9d86d336a39b9af38b86f114b6ce5820fe260f91
generator=$work/flatpak-cargo-generator.py
curl -fsSL -o "$generator" \
    "https://raw.githubusercontent.com/flatpak/flatpak-builder-tools/$tools/cargo/flatpak-cargo-generator.py"
sha256sum --quiet -c <<<"0a2db6be87d75910facef28ab46d4d6460802e8419ab850d0caa6a364d26b380  $generator"

url=https://github.com/nonbili/meron/archive/$rev.tar.gz
curl -fsSL -o "$work/meron.tar.gz" "$url"
sha256=$(sha256sum "$work/meron.tar.gz" | cut -d' ' -f1)
sed -i -e "s|url: https://github.com/nonbili/meron/archive/.*|url: $url|" \
    -e "/archive\/$rev/{n;s|sha256: .*|sha256: $sha256|}" "$manifest"

mkdir "$work/core" "$work/gnome"
tar -xzf "$work/meron.tar.gz" -C "$work/core" --strip-components=2 "meron-$rev/meron-core/Cargo.lock"
cp ../Cargo.lock "$work/gnome/Cargo.lock"
for lock in core gnome; do
    uv run --quiet --no-project --with 'aiohttp<4' --with 'tomlkit<1' --with 'PyYAML<7' \
        python -I "$generator" "$work/$lock/Cargo.lock" -o "$work/$lock.json"
done

# One list for both: the core's, which holds the cargo config for its crates
# from git, and those only the app uses.
uv run --quiet --no-project python -I - "$work/core.json" "$work/gnome.json" cargo-sources.json <<'END'
import json, sys

core, app, out = sys.argv[1:]
sources = json.load(open(core))
taken = {(s["type"], s.get("dest"), s.get("dest-filename")) for s in sources}
for s in json.load(open(app)):
    if (s["type"], s.get("dest"), s.get("dest-filename")) not in taken:
        sources.append(s)
with open(out, "w") as f:
    json.dump(sources, f, indent=4)
    f.write("\n")
END
echo "Meron $rev, $(grep -c '"type"' cargo-sources.json) sources"
