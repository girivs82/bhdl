#!/bin/sh
# Regenerate, check and render one board's drawn schematic.
#
#   scripts/schematic_authoring/draw.sh <board> [circuit dir]
#
# <board> is the file name without ".bhdl" (default dir: tests/circuits/realistic).
# If scripts/schematic_authoring/<board>.py exists it is run first to rewrite
# <board>.bhdl.sch.json. The checker's verdict, errors and warnings are
# printed; SVGs (and PNGs when Playwright is installed) go to
# tests/scratch/drawn/ (git-ignored).
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
board=${1:?usage: draw.sh <board> [circuit dir]}
dir=${2:-tests/circuits/realistic}
cd "$root"
# BHDL_CLI names a built bhdl-cli; otherwise cargo builds and runs it.
cli=${BHDL_CLI:-cargo run --release -q -p bhdl-cli --bin bhdl-cli --}
src="$dir/$board.bhdl"
out=tests/scratch/drawn
mkdir -p "$out"
if [ -f "$here/$board.py" ]; then
    PYTHONPATH="$here" PYTHONDONTWRITEBYTECODE=1 python3 "$here/$board.py" "$src.sch.json"
fi
if [ ! -f "$src.sch.json" ]; then
    $cli "$src" visualize -o "$out/$board.html" --brief "$out/$board.brief.json" 2>&1 | grep "layout brief" || true
    echo "no layout yet: read $out/$board.brief.json and write $here/$board.py"
    exit 1
fi
status=0
$cli "$src" visualize -o "$out/$board.html" --drawn "$out/$board.svg" > "$out/$board.log" 2>&1 || status=$?
grep -E "^ +(warning: sheet|error: )|drawn schematic:" "$out/$board.log" || tail -5 "$out/$board.log"
if node -e "require('playwright')" 2>/dev/null; then
    node "$here/render_png.js" "$out/$board"_*.svg
fi
exit $status
