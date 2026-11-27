#!/usr/bin/env bash
# Local NegCraft.app for this Mac: release build, own Info.plist and icon, ad-hoc signature.
# Not a release package (no notarization; Gatekeeper rejects it on other Macs).
#
# Usage: packaging/negcraft/bundle-macos.sh [OUT_DIR]   (default: <target>/negcraft-dist)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
TARGET="${CARGO_TARGET_DIR:-$ROOT/target}"
OUT="${1:-$TARGET/negcraft-dist}"
VERSION="$(cargo metadata --no-deps --format-version 1 --manifest-path "$ROOT/Cargo.toml" | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="negcraft"))')"
SHORT="${VERSION%%-*}"

cargo build --release -p negcraft --manifest-path "$ROOT/Cargo.toml"

APP="$OUT/NegCraft.app"
mkdir -p "$OUT"
if [ -e "$APP" ]; then
  mv "$APP" "$OUT/NegCraft.app.old-$(date +%Y%m%d%H%M%S)"
fi
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$TARGET/release/negcraft" "$APP/Contents/MacOS/NegCraft"

ICONSET="$(mktemp -d)/NegCraft.iconset"
mkdir -p "$ICONSET"
for s in 16 32 128 256 512; do
  sips -z $s $s "$ROOT/assets/app-icon/negcraft-1024.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$ROOT/assets/app-icon/negcraft-1024.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/NegCraft.icns"

cat >"$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleDisplayName</key><string>NegCraft</string>
  <key>CFBundleName</key><string>NegCraft</string>
  <key>CFBundleExecutable</key><string>NegCraft</string>
  <key>CFBundleIdentifier</key><string>app.negcraft.NegCraft</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$SHORT</string>
  <key>CFBundleVersion</key><string>$SHORT</string>
  <key>CFBundleIconFile</key><string>NegCraft</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSRequiresAquaSystemAppearance</key><false/>
  <key>NSHumanReadableCopyright</key><string>Copyright © the LightCraft authors. MIT OR Apache-2.0.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"
codesign --force --deep --sign - --entitlements "$ROOT/packaging/macos/entitlements.plist" "$APP"
codesign --verify --strict --deep --verbose=2 "$APP"
echo "$APP"
