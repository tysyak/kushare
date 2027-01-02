#!/usr/bin/env bash
# Arma Kushare.app y un .dmg sin firmar (solo firma ad hoc) con los binarios
# de target/<target>/release. Uso: packaging/macos/make-app.sh <versión> [target]
set -euo pipefail
version="$1"
target="${2:-}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
bin="$root/target/${target:+$target/}release"
out="$root/dist"
app="$out/Kushare.app"
rm -rf "$app" && mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

sed "s/@VERSION@/$version/g" "$root/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
for b in kushare kushare-gui kushare-tui; do cp "$bin/$b" "$app/Contents/MacOS/"; done
cp "$root/packaging/common/kushare.png" "$app/Contents/MacOS/"

# Icono .icns a partir del PNG de 512 px.
iconset="$(mktemp -d)/kushare.iconset"
mkdir -p "$iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$root/packaging/common/kushare.png" --out "$iconset/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2)); [ $d -le 512 ] && sips -z $d $d "$root/packaging/common/kushare.png" --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/kushare.icns"

# Apple Silicon no ejecuta nada sin firma: basta la ad hoc.
codesign --force --deep --sign - "$app"

dmg="$out/kushare-$version-macos-$(uname -m).dmg"
stage="$(mktemp -d)"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Aplicaciones"
hdiutil create -volname "kushare $version" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
echo "$dmg"
