#!/usr/bin/env bash
# A .deb (Ubuntu 22.04+, Debian 12+) and a .tar.gz for other distributions. Runs on Linux x86-64.
#   bash rust/package/linux.sh <version> <output folder>
set -euo pipefail
version="$1"; out="$(mkdir -p "$2" && cd "$2" && pwd)"
here="$(cd "$(dirname "$0")" && pwd)"; repo="$(cd "$here/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$repo/rust/target}"
bash "$repo/rust/build-release.sh"

work="$(mktemp -d)"; root="$work/deb"
install -Dm755 "$target/release/streamflow" "$root/usr/bin/streamflow"
install -Dm644 "$repo/streamflow-icon.png" "$root/usr/share/pixmaps/streamflow.png"
install -Dm644 "$repo/NOTICE" "$root/usr/share/doc/streamflow/NOTICE"
install -Dm644 "$repo/LICENSE" "$root/usr/share/doc/streamflow/copyright"
install -Dm644 "$repo/THIRD-PARTY-NOTICES.txt" "$root/usr/share/doc/streamflow/THIRD-PARTY-NOTICES.txt"
mkdir -p "$root/usr/share/applications" "$root/usr/share/mime/packages" "$root/DEBIAN"
cat > "$root/usr/share/applications/streamflow.desktop" <<D
[Desktop Entry]
Type=Application
Name=StreamFLOW
Comment=Flow cytometry analysis
Exec=streamflow %F
Icon=streamflow
Terminal=false
Categories=Science;Biology;
MimeType=application/x-streamflow-workspace;application/vnd.isac.fcs;
StartupWMClass=StreamFLOW
D
cat > "$root/usr/share/mime/packages/streamflow.xml" <<D
<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-streamflow-workspace"><comment>StreamFLOW workspace</comment><glob pattern="*.sfw"/></mime-type>
  <mime-type type="application/vnd.isac.fcs"><comment>Flow cytometry data</comment><glob pattern="*.fcs"/></mime-type>
</mime-info>
D
cat > "$root/DEBIAN/control" <<D
Package: streamflow
Version: $version
Section: science
Priority: optional
Architecture: amd64
Installed-Size: $(du -ks "$root/usr" | cut -f1)
Depends: libc6 (>= 2.35), libgcc-s1, libgl1, libegl1, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0, libdbus-1-3, curl
Recommends: xdg-desktop-portal, fonts-noto-core
Maintainer: Arun Geetha Viswanathan <arunviswanathan91@users.noreply.github.com>
Homepage: https://arunviswanathan91.github.io/streamflow/
Description: Flow cytometry analysis, from the panel to the report
 Plans panels, cleans and compensates runs, gates, finds populations,
 compares groups and writes up what was done.
D
dpkg-deb --build --root-owner-group "$root" "$out/StreamFLOW-$version-linux-x64.deb"

t="$work/StreamFLOW-$version"; mkdir -p "$t"
cp "$target/release/streamflow" "$repo/streamflow-icon.png" "$repo/LICENSE" "$repo/NOTICE" "$repo/THIRD-PARTY-NOTICES.txt" "$t/"
tar -C "$work" -czf "$out/StreamFLOW-$version-linux-x64.tar.gz" "StreamFLOW-$version"
rm -rf "$work"
ls -la "$out"
