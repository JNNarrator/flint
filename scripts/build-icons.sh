#!/usr/bin/env bash
# Regenerate every icon the app ships from the brand SVGs.
#
# The SVGs are the source of truth. The PNGs that came with the brand pack
# carried a watermark stamped in the corner by whatever exported them; rendering
# from the vectors here means the shipped icons are clean and reproducible.
#
# Needs: rsvg-convert, iconutil (macOS), python3 with Pillow.
# The output is committed, so a normal build does not need any of these.
set -euo pipefail

BRAND="packaging/brand"
OUT="packaging/icons"
mkdir -p "$OUT"

# --- PNG ladder ------------------------------------------------------------
for theme in dark light; do
    for size in 16 32 48 64 128 256 512 1024; do
        rsvg-convert -w "$size" -h "$size" \
            "$BRAND/flint-icon-$theme.svg" \
            -o "$OUT/icon-$theme-$size.png"
    done
    # The mark is used inside the app: no background, so it sits on our panel.
    for size in 128 256; do
        rsvg-convert -w "$size" -h "$size" \
            "$BRAND/flint-mark-$theme.svg" \
            -o "$OUT/mark-$theme-$size.png"
    done
done

# --- macOS .icns -----------------------------------------------------------
if command -v iconutil >/dev/null; then
    for theme in dark light; do
        SET="$OUT/icon-$theme.iconset"
        rm -rf "$SET"
        mkdir -p "$SET"
        for size in 16 32 128 256 512; do
            cp "$OUT/icon-$theme-$size.png" "$SET/icon_${size}x${size}.png"
            double=$((size * 2))
            cp "$OUT/icon-$theme-$double.png" "$SET/icon_${size}x${size}@2x.png"
        done
        iconutil -c icns "$SET" -o "$OUT/icon-$theme.icns"
        rm -rf "$SET"
    done
else
    echo "warning: iconutil not found, skipping .icns" >&2
fi

# --- Windows .ico and the menu bar template --------------------------------
python3 - "$OUT" <<'PY'
import sys
from pathlib import Path
from PIL import Image

out = Path(sys.argv[1])

# Windows: one .ico carrying every size Explorer might ask for.
for theme in ("dark", "light"):
    frames = [
        Image.open(out / f"icon-{theme}-{size}.png").convert("RGBA")
        for size in (16, 24, 32, 48, 64, 128, 256)
        if (out / f"icon-{theme}-{size}.png").exists()
    ]
    frames[0].save(
        out / f"icon-{theme}.ico",
        format="ICO",
        sizes=[(f.width, f.height) for f in frames],
        append_images=frames[1:],
    )

# macOS menu bar: a template image is a black silhouette with alpha. The system
# recolours it for light and dark menu bars, so one asset covers both.
source = Image.open(out / "mark-dark-256.png").convert("RGBA")
black = Image.new("RGBA", source.size, (0, 0, 0, 0))
alpha = source.getchannel("A")
black.putalpha(alpha)
black.save(out / "tray-template.png")
black.resize((36, 36), Image.LANCZOS).save(out / "tray-template@2x.png")
print("ico + template written")
PY

# --- Windows exe resource --------------------------------------------------
# A .rc pointing at the icon, compiled by winres at build time on Windows.
cat > packaging/windows/flint.rc <<'RC'
// The taskbar and Explorer icon. winres compiles this into the executable.
1 ICON "icons/icon-dark.ico"
RC

echo "icons written to $OUT"
ls "$OUT" | head -30
