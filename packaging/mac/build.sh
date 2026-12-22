#!/usr/bin/env bash
# Makes dist/Coffee.app and dist/Coffee-mac-arm64.dmg (run on macOS after
# `cargo build --release` and packaging/ffmpeg.sh).
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
bin=target/release/coffee
ff=vendor/ffmpeg
app=dist/Coffee.app
dmg=dist/Coffee-mac-arm64.dmg
[ -x "$bin" ] || { echo "missing $bin: run cargo build --release" >&2; exit 1; }
[ -x "$ff/ffmpeg" ] || { echo "missing $ff/ffmpeg: run packaging/ffmpeg.sh" >&2; exit 1; }

version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || { echo "no version in Cargo.toml" >&2; exit 1; }
short="${version%%-*}" # macOS wants digits and dots only

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
rm -rf "$app" "$dmg"
res="$app/Contents/Resources"
mkdir -p "$app/Contents/MacOS" "$res/licences/fonts"
cp "$bin" "$app/Contents/MacOS/coffee"
cp "$ff/ffmpeg" "$res/ffmpeg"
cp LICENSE THIRD-PARTY.md "$res/licences/"
cp "$ff/LICENSE.txt" "$res/licences/ffmpeg-build.txt"
cp "$ff/COPYING.LGPLv2.1" "$res/licences/LGPL-2.1.txt"
cp "$ff/LICENSE.md" "$res/licences/ffmpeg-LICENSE.md"
cp assets/fonts/*-OFL.txt "$res/licences/fonts/"

# Icon: render the SVG at 1024px, or scale up the PNG if sips can't read SVG.
big="$work/icon1024.png"
sips -s format png -z 1024 1024 assets/icon.svg --out "$big" >/dev/null 2>&1 || true
if [ ! -s "$big" ]; then
  echo "warning: could not render icon.svg, scaling icon.png"
  sips -z 1024 1024 assets/icon.png --out "$big" >/dev/null
fi
set_="$work/Coffee.iconset"
mkdir "$set_"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$big" --out "$set_/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$big" --out "$set_/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$set_" -o "$res/Coffee.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Coffee</string>
  <key>CFBundleDisplayName</key><string>Coffee</string>
  <key>CFBundleIdentifier</key><string>io.github.atuuuuuuu.coffee</string>
  <key>CFBundleExecutable</key><string>coffee</string>
  <key>CFBundleIconFile</key><string>Coffee</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>$short</string>
  <key>CFBundleVersion</key><string>$short</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSRequiresAquaSystemAppearance</key><false/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"

# Ad-hoc signature, inner program first, then the bundle.
codesign --force -s - "$res/ffmpeg"
codesign --force -s - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

mkdir "$work/dmg"
cp -R "$app" "$work/dmg/"
ln -s /Applications "$work/dmg/Applications"
hdiutil create -volname Coffee -srcfolder "$work/dmg" -format UDZO -ov "$dmg"
echo "built $dmg ($version)"
