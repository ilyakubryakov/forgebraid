#!/bin/sh
# Runs on a Mac from an unpacked source tree: builds both binaries for the host
# architecture, assembles ForgeBraid.app (icon, notices), signs it ad hoc and wraps it
# in a .dmg. Usage: build.sh VERSION NOTICES_DIR OUT_DIR
set -eu
version=$1
notices=$2
out=$3
arch=$(uname -m)
[ "$arch" = arm64 ] && arch=aarch64
export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET=12.0
export FORGEBRAID_PACKAGED=1
cargo build --locked --release -p forgebraid-cli -p forgebraid-gui

app="$out/ForgeBraid.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/forgebraid target/release/fbraid "$app/Contents/MacOS/"
short=$(printf '%s' "$version" | sed 's/-.*//')
sed -e "s/@VERSION@/$version/" -e "s/@SHORT_VERSION@/$short/" packaging/macos/Info.plist.in \
  > "$app/Contents/Info.plist"
iconset=$(mktemp -d)/forgebraid.iconset
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
  cp "packaging/icons/png/forgebraid-$size.png" "$iconset/icon_${size}x${size}.png"
  cp "packaging/icons/png/forgebraid-$((size * 2)).png" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns -o "$app/Contents/Resources/forgebraid.icns" "$iconset"
cp -R "$notices" "$app/Contents/Resources/notices"
codesign --force --deep --sign - "$app"
codesign --verify --strict "$app"

stage=$(mktemp -d)
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
dmg="$out/ForgeBraid-$version-$arch-macos.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "ForgeBraid $version" -srcfolder "$stage" -format UDZO "$dmg"
echo "$dmg"
