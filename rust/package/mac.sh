#!/usr/bin/env bash
# StreamFLOW.app for Apple Silicon and Intel in one, inside a disk image. Runs on a Mac.
#   bash rust/package/mac.sh <version> <output folder>
set -euo pipefail
# on GitHub, the line that failed is shown on the run's page
trap 'echo "::error title=Mac package::line $LINENO stopped with code $?: $BASH_COMMAND"' ERR
version="$1"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"; repo="$(cd "$here/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$repo/rust/target}"
export MACOSX_DEPLOYMENT_TARGET=11.0
for t in aarch64-apple-darwin x86_64-apple-darwin; do bash "$repo/rust/build-release.sh" --target "$t"; done

work="$(mktemp -d)"; app="$work/dmg/StreamFLOW.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/i.iconset"
lipo -create "$target/aarch64-apple-darwin/release/streamflow" "$target/x86_64-apple-darwin/release/streamflow" -output "$app/Contents/MacOS/streamflow"
for s in 16 32 128 256 512; do
    sips -z $s $s "$repo/build/icon-source.png" --out "$work/i.iconset/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) "$repo/build/icon-source.png" --out "$work/i.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$work/i.iconset" -o "$app/Contents/Resources/StreamFLOW.icns"
cp "$repo/LICENSE" "$app/Contents/Resources/LICENSE.txt"
cp "$repo/NOTICE" "$app/Contents/Resources/NOTICE.txt"
cp "$repo/THIRD-PARTY-NOTICES.txt" "$app/Contents/Resources/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>StreamFLOW</string>
<key>CFBundleDisplayName</key><string>StreamFLOW</string>
<key>CFBundleIdentifier</key><string>io.github.arunviswanathan91.streamflow</string>
<key>CFBundleExecutable</key><string>streamflow</string>
<key>CFBundleIconFile</key><string>StreamFLOW</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.medical</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSHumanReadableCopyright</key><string>Copyright 2026 Arun Geetha Viswanathan, AGPL-3.0-only</string>
</dict></plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
# Signed on this machine only ("ad hoc"): Apple Silicon starts no unsigned program. A Developer ID would also spare
# the user the first-start question.
codesign --force --sign - "$app"
codesign --verify --strict --verbose=2 "$app"
lipo "$app/Contents/MacOS/streamflow" -verify_arch arm64 x86_64
ln -s /Applications "$work/dmg/Applications"
# hdiutil can answer "Resource busy" while macOS is still scanning the new files: wait and try again
for try in 1 2 3 4 5; do
    if hdiutil create -volname "StreamFLOW $version" -srcfolder "$work/dmg" -format UDZO -ov "$out/StreamFLOW-$version-mac.dmg" 2>"$work/said"; then break; fi
    cat "$work/said" >&2
    if [ "$try" = 5 ]; then echo "::error title=Mac disk image::$(tail -1 "$work/said")"; exit 1; fi
    sleep $((try * 5))
done
hdiutil verify "$out/StreamFLOW-$version-mac.dmg"
rm -rf "$work"
ls -la "$out"
