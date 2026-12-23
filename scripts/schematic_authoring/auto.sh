#!/bin/sh
# Lay a board out automatically (no model, no hand work), check it and
# render it. The board's own <board>.bhdl.sch.json is not touched.
#
#   scripts/schematic_authoring/auto.sh <board> [circuit dir]
#
# Output: tests/scratch/auto/<board>.sch.json, _N.svg, _N.png
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
board=${1:?usage: auto.sh <board> [circuit dir]}
dir=${2:-tests/circuits/realistic}
cd "$root"
# BHDL_CLI names a built bhdl-cli; otherwise cargo builds and runs it.
cli=${BHDL_CLI:-cargo run --release -q -p bhdl-cli --bin bhdl-cli --}
src="$dir/$board.bhdl"
out=tests/scratch/auto
mkdir -p "$out"
rm -f "$out/$board"_*.svg "$out/$board"_*.png
status=0
$cli "$src" visualize -o "$out/$board.html" --drawn "$out/$board.svg" --auto-layout --save-layout "$out/$board.sch.json" > "$out/$board.log" 2>&1 || status=$?
grep -E "^ +(warning: sheet|error: )|drawn schematic:" "$out/$board.log" | cut -c1-230 | head -${MAXLINES:-40} || tail -5 "$out/$board.log"
git checkout -q -- 'tests/*.refdes' 2>/dev/null || true
if node -e "require('playwright')" 2>/dev/null; then
    node "$here/render_png.js" "$out/$board"_*.svg
fi
exit $status
