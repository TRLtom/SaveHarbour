#!/usr/bin/env bash
# Assemble the zip the Decky store expects: plugin.json, main.py, package.json,
# dist/index.js and the static engine under bin/.
set -euo pipefail

cd "$(dirname "$0")/.."

version=$(node -p "require('./plugin/package.json').version")
engine=target/x86_64-unknown-linux-musl/release/saveharbour

[ -f "$engine" ] || { echo "no static engine at $engine - run scripts/build-deck.sh" >&2; exit 1; }
[ -f plugin/dist/index.js ] || { echo "no frontend build - run npm run build in plugin/" >&2; exit 1; }

stage=$(mktemp -d)
mkdir -p "$stage/SaveHarbour/bin"
cp plugin/plugin.json plugin/main.py plugin/package.json plugin/README.md "$stage/SaveHarbour/"
cp -r plugin/dist "$stage/SaveHarbour/"
rm -f "$stage"/SaveHarbour/dist/*.map
cp "$engine" "$stage/SaveHarbour/bin/saveharbour"
cp LICENSE "$stage/SaveHarbour/"
chmod 755 "$stage/SaveHarbour/bin/saveharbour"

out="saveharbour-decky-v$version.zip"
rm -f "$out"
(cd "$stage" && zip -qr "$OLDPWD/$out" SaveHarbour)
rm -rf "$stage"

echo "$out"
unzip -l "$out" | tail -12
