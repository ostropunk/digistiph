#!/bin/bash
# Starts the app with a small library of made-up sounds, and takes pictures of the screen: empty.png (before there are
# any sounds), tiles.png and list.png.
# For GitHub's Mac. It fails if the app doesn't stay open, or if it doesn't find the sounds.
set -euo pipefail
app=$PWD/target/mac/Digistiph.app/Contents/MacOS/digistiph
pictures=$PWD/window
HOME=$(mktemp -d)
export HOME
mkdir -p "$pictures" "$HOME/Samples" "$HOME/.config/digistiph"

python3 - "$HOME/Samples" <<'PY'
import math, os, struct, sys, wave, zlib
def write_sound(path, pitch):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with wave.open(path, "wb") as w:
        w.setparams((1, 2, 48000, 0, "NONE", ""))
        w.writeframes(b"".join(struct.pack("<h", int(20000 * math.sin(i * pitch / 7639) * math.exp(-i / 6000))) for i in range(24000)))
root = sys.argv[1]
for i, name in enumerate(["Kick 01", "Snare", "Hat"]): write_sound(f"{root}/With Cover/{name}.wav", 60 * (i + 1))
for i, note in enumerate(["C1", "C2", "C3"]): write_sound(f"{root}/Without Cover/Deep Bass {note}.wav", 40 * 2 ** i)
def part(kind, data): return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
rows = b"".join(b"\0" + bytes([y, y, 255 - y]) * 200 for y in range(200))
with open(f"{root}/With Cover/Cover.png", "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">2I5B", 200, 200, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))
PY

# `is_drawn PICTURE`: whether the middle of the screen has more than a few colours. A window that isn't drawn is black.
is_drawn() {
  sips -s format bmp "$1" --out "$HOME/picture.bmp" > /dev/null
  python3 - "$HOME/picture.bmp" <<'PY'
import struct, sys
data = open(sys.argv[1], "rb").read()
start, width, height, bits = struct.unpack_from("<I", data, 10)[0], *struct.unpack_from("<ii", data, 18), struct.unpack_from("<H", data, 28)[0]
size, row = bits // 8, (width * bits + 31) // 32 * 4
height = abs(height)
colours = {data[start + y * row + x * size:][:3] for y in range(height // 4, height * 3 // 4, 3) for x in range(0, width, 3)}
print(f"{len(colours)} colours in the middle of {width} x {height}")
sys.exit(len(colours) < 10)
PY
}

# `take_picture NAME GRID`: starts the app, takes a picture called NAME.png, and ends the app. GRID is true for tiles
# and false for a list.
take_picture() {
  printf 'grid = %s\nplay-at-once = false\n' "$2" > "$HOME/.config/digistiph/settings.toml"
  "$app" > "$pictures/$1.log" 2>&1 &
  local process=$!
  sleep 12
  screencapture -x "$pictures/$1.png" || true
  cat "$pictures/$1.log"
  kill -0 $process
  kill $process
  wait $process || true
}

"$app" kits
take_picture empty true
library=$(find "$HOME" -name library.db)
sqlite3 "$library" "INSERT INTO roots VALUES('$HOME/Samples')"
take_picture tiles true
take_picture list false
for renderer in cairo gl vulkan; do
  GSK_RENDERER=$renderer GSK_DEBUG=renderer take_picture "list-$renderer" false || true
done
count=$(sqlite3 "$library" "SELECT count(*) FROM sounds")
echo "$count sounds"
[ "$count" = 6 ]
is_all_drawn=true
for picture in "$pictures"/*.png; do
  echo "$picture"
  is_drawn "$picture" || is_all_drawn=false
done
$is_all_drawn
