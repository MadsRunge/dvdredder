#!/bin/bash
# Bygger Dvdredder.app og lægger den i ~/Applications.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release --bins
build="$(cargo metadata --format-version 1 --no-deps | plutil -extract target_directory raw -)"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/Dvdredder.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/ikon.iconset"
cp "$build/release/dvdredder-app" "$app/Contents/MacOS/"
cp mac/Info.plist "$app/Contents/"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    suffix=""; [ "$scale" = 2 ] && suffix="@2x"
    sips -s format png -z $((size * scale)) $((size * scale)) mac/ikon.svg \
      --out "$work/ikon.iconset/icon_${size}x${size}${suffix}.png" >/dev/null
  done
done
iconutil -c icns "$work/ikon.iconset" -o "$app/Contents/Resources/ikon.icns"
codesign --force --sign - "$app"

target="$HOME/Applications/Dvdredder.app"
mkdir -p "$HOME/Applications"
rm -rf "$target"
mv "$app" "$target"
echo "Klar: $target"
