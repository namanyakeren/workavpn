#!/usr/bin/env bash
# Build WorkaVPN.AppImage. Butuh: cargo, curl, ImageMagick (convert).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release

APPDIR="target/WorkaVPN.AppDir"
OUT="target/WorkaVPN-x86_64.AppImage"
ICON_SRC="packaging/workavpn.svg"

rm -rf "$APPDIR"
install -Dm755 target/release/workavpn "$APPDIR/usr/bin/workavpn"
install -Dm644 packaging/workavpn.desktop "$APPDIR/workavpn.desktop"

# PNG 256x256 untuk ikon AppImage
for size in 256 128 64 48; do
    dir="$APPDIR/usr/share/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    convert -background none "$ICON_SRC" -resize "${size}x${size}" "$dir/workavpn.png"
done
cp "$APPDIR/usr/share/icons/hicolor/256x256/apps/workavpn.png" "$APPDIR/workavpn.png"
cp "$APPDIR/workavpn.png" "$APPDIR/.DirIcon"

cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/workavpn" "$@"
EOF
chmod +x "$APPDIR/AppRun"

TOOL="${APPIMAGETOOL:-/tmp/appimagetool-x86_64.AppImage}"
if [ ! -x "$TOOL" ]; then
    curl -fL --retry 3 -o "$TOOL" \
        https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
    chmod +x "$TOOL"
fi

ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" "$OUT"
echo "Selesai: $OUT"
