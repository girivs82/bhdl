# Drawn Schematics — Authored Layout, Machine-Verified

> **Status:** prototype. One board (`arduino_uno_r3`) is drawn this way.
> V4 (`Schematic_V4.md`) remains the default `visualize` output.

## 1. Why

V4 draws what its classifier recognises — supply stages and op-amp chains —
and falls back to flag pairs for everything else. On an MCU board that is
most of the sheet: every part is present and every connection is correct,
but nothing is *drawn*. Widening the classifier idiom by idiom is attempt
five of the same idea.

A schematic that reads as if an engineer drew it needs decisions no netlist
contains: which functions share a sheet, that the crystal sits left of the
MCU, that D− jogs so its ESD parts can hang clear of D+, which nets are
worth a wire and which are better as a label. Those are judgement calls,
and judgement is what a language model is good at. What a model is *not*
good at is being right every time — so the split is:

| | Who decides | Where it lives |
|---|---|---|
| Partition, placement, wire routes, label-vs-wire | the author (an LLM agent, or a person) | `<board>.bhdl.sch.json` |
| Values, refdes, pin names, net names | the netlist | never in the layout file |
| Pin coordinates | the symbol library | computed |
| Whether the drawing is **correct** | `drawn::engine` | re-derived from the ink, every build |

The layout file is saved beside the board, like the `.refdes` sidecar. A
build reads it; no model is called at build time, so output is
deterministic and works offline.

## 2. Verification

`drawn::resolve` turns the layout into geometry and then forgets what the
author meant. Connectivity is re-extracted from the ink alone:

* a wire end on a pin connects them; a wire end on another wire is a junction;
* wires that merely cross are **not** connected;
* flags (labels, power and ground symbols) with the same net name are connected.

The result is compared with the netlist. These are **errors** (the CLI
exits non-zero and the sheet is stamped NOT VERIFIED):

* **SHORT** — one piece of wire reaches pins or flags of two nets;
* **OPEN** — a net is drawn as more than one piece;
* a connected pin that is not drawn, a part that is not placed;
* pins drawn as one (`VBUS=A4,B4,A9,B9`) that are not on one net.

These are **warnings**, counted so an authoring loop can drive them to
zero: text over text, text struck through by a wire, a wire through a
symbol body, overlapping symbols, a wire running over a pin, a dangling
wire. Wire crossings are counted.

## 3. Authoring loop

```sh
# 1. the facts to draw from
bhdl board.bhdl visualize --brief brief.json
# 2. write / edit board.bhdl.sch.json
# 3. prove and render
bhdl board.bhdl visualize --drawn out/board.svg      # one SVG per sheet + out/board.html
# 4. read the report, look at the sheets, repeat
```

The intended author is a coding agent run on demand (it can read the
brief, write the file, run step 3 and look at the result), not an API call
from inside the compiler.

## 4. Layout file

Grid units: 1 unit = 50 mil on paper = 10 px. Every pin lands on the grid.

```jsonc
{
  "version": 1,
  "net_names": { "VCC_5V": "+5V" },          // display aliases only
  "sheets": [{
    "name": "Power", "size": [220, 130],
    "boxes": [{ "title": "3.3 V REGULATOR", "rect": [124, 10, 186, 50] }],
    "parts": [
      { "inst": "R10", "at": [24, 101], "rot": 90 },
      { "inst": "U2_u", "at": [140, 26], "symbol": "box", "w": 12,
        "pins": { "left": ["VIN", "EN"], "right": ["VOUT", "BP"], "bottom": ["GND"] } },
      { "inst": "U5", "at": [40, 104], "symbol": "opamp", "unit": "A",
        "map": { "+": "IN_A_P", "-": "IN_A_N", "out": "OUT_A", "v+": "V_PLUS", "v-": "V_MINUS" } }
    ],
    "wires": [ ["R10.2", "R11.1"], ["U2_u.EN", [134, 30], [134, 28]] ],
    "flags": [ { "at": "R11.2", "len": 1 }, { "at": [118, 28], "net": "VCC_5V", "len": 3 } ]
  }]
}
```

**Parts.** `inst` is the BHDL handle. `at` is the centre of a discrete
symbol, the top-left body corner of a box, the midpoint between the inputs
of an op-amp. `rot` is 0/90/180/270 clockwise: a two-pin part at 0 has its
first pin (`1`, `A`, `+`) on the left, at 90 on top. `flip` mirrors across
the symbol's own axis. The symbol comes from the part's `component_class`
unless `symbol` names one: `resistor capacitor capacitor_polarized inductor
diode led zener schottky varistor fuse crystal switch nmos pmos opamp box`.

**Boxes.** `pins` lists each side top-to-bottom / left-to-right at a pitch
of 2 units, the first left/right pin 2 units below the top edge. `""`
leaves a gap; `"D13=PB5"` renames a pin on paper; `"GND=GND1,GND2"` draws
one pin for several (they must share a net). A box pin sits 2 units
outside the body.

**One instance, several symbols.** Place the same `inst` more than once
with different pins and a `unit` letter (a dual op-amp as `U6A`, `U6B`).

**Wire points.** `[x, y]`; `"R1.2"` (a pin); `"x=40"`, `"y=12"` (move to a
column / row); `"dx=5"`, `"dy=-3"`. Points not on a common row or column
are joined by an elbow, horizontal first — `"^R1.2"` goes vertical first.
To tap a pin that lies on a run, make it a point of the wire.

**Flags.** `at` is a pin or a point a wire touches; `len` draws a stub
first. At a pin the net is known; at a point give `net`. `style` is
`gnd | pwr | label | port` (default from the net's class) and `dir` is
`up | down | left | right`.

**Relative placement.** Any `at` (and any wire or flag point) may be a pin
with an offset, `"U3.UCAP@-8,3"`, so a block follows the part it serves
when that part moves. A part can anchor on any pin placed before it.

**Templates.** A repeated circuit is drawn once, in its own frame, and
stamped:

```jsonc
"templates": {
  "led_row": {
    "parts": [ { "inst": "$r",   "at": [12, 0], "rot": 180 },
               { "inst": "$led", "at": [24, 0], "rot": 180, "flip": true } ],
    "wires": [ [[0, 0], "$r.2"], ["$r.1", "$led.K"] ]
  }
},
"sheets": [{ "uses": [
  { "template": "led_row", "at": "U3.PD4", "args": { "r": "R_rx2", "led": "LED_RX" } },
  { "template": "led_row", "at": "U3.PD5", "args": { "r": "R_tx2", "led": "LED_TX" } }
] }]
```

`$name` is replaced in instance, pin and net strings; absolute coordinates
(and `x=` / `y=` wire tokens) are offset by the stamp's `at`. Stamps are
placed after the sheet's own parts, in order. A stamp is verified like
hand-placed ink — a template that fits one instance and not another fails
on the one it does not fit.

Unknown keys in a layout file are rejected, so a misspelt field cannot
silently draw nothing.

## 5. Not done yet

* **Stale layouts.** When the board changes after the layout was written,
  verification fails loudly. The follow-up is a truthful fallback — draw
  what still verifies and put new parts in a flagged strip — plus a
  hand-off to the agent to redraw only the affected block.
* **Symbol library** is small; anything unknown is a box.
* **Root sheet.** Sheets are flat and joined by labels; there is no
  top-level block diagram with sheet pins yet.
* **KiCad export.** The resolved geometry (parts, pin points, segments,
  labels) maps directly onto `.kicad_sch`; `kicad-cli sch erc` would then
  be a second, independent check.
* Simulation annotations (V/I) are not drawn on these sheets.
