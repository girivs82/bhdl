# Drawn Schematics — Authored Layout, Machine-Verified

> **Status:** the default `visualize` output. A board with a layout file is
> drawn from it; any other board is laid out automatically. `--v4` writes
> the previous generator's document (`Schematic_V4.md`), which is also what
> `visualize` falls back to when a drawing does not match the netlist.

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
bhdl board.bhdl visualize -o board.html              # all sheets in one document
bhdl board.bhdl visualize --drawn out/board.svg      # also one SVG per sheet + out/board.html
# 4. read the report, look at the sheets, repeat
```

The brief lists every instance with its pins and nets. A capacitor the board placed
for one part (`near <part>` in a `decoupling` block, or a `decouple`
statement) carries that part as `decouples`; `hints.placement` is
`distributed` for one the board spreads over the rail. A part whose
library symbol is a shape (not a box) also carries `shapes`: one entry per
drawable unit with each pin's offset from the placement point, in grid
units, so a layout can be computed without knowing the symbol library.

Without a layout file, step 3 lays the board out automatically
(`drawn::auto_layout`: fixed rules, no model) and checks the result the
same way. `--save-layout <file>` writes that layout out as a starting point
for an author; `--auto-layout` ignores an existing layout file. The rules
are listed in `docs/guides/Drawing_Schematics.md`.

The automatic layout takes its judgement calls from an optional hints file
(`<board>.bhdl.hints.json` or `--hints`): sheet grouping and order, pin
sides, supply nets, decoupling owners, net names (`drawn::hints`).
`--hints-prompt <file>` writes the request to give a language model for
one. Hints never carry geometry, and what does not fit the board is
ignored with a warning.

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
      { "inst": "U2_u", "at": [140, 26], "w": 12 },
      { "inst": "U5", "at": [40, 104], "unit": "A" },
      { "inst": "J_PWR", "at": [150, 94], "symbol": "box", "w": 8,
        "pins": { "left": ["IOREF=2", "RESET=3", "3V3=4", "5V=5", "VIN=8", "GND=6,7"] } }
    ],
    "wires": [ ["R10.2", "R11.1"], ["U2_u.EN", [134, 30], [134, 28]] ],
    "flags": [ { "at": "R11.2", "len": 1 }, { "at": [118, 28], "net": "VCC_5V", "len": 3 } ]
  }]
}
```

**Parts.** `inst` is the BHDL handle. `at` is the origin of the part's
shape (the centre of a two-terminal part, the midpoint between the inputs
of an op-amp) or the top-left body corner of a box. `rot` is 0/90/180/270
clockwise: a two-pin part at 0 has its first pin (`1`, `A`) on the left, at
90 on top. `flip` mirrors the shape top-to-bottom before it is turned.

**Symbols come from the standard library, not from the layout.** A part's
`symbol` block in BHDL (specification §9.1) names a `shape` for a discrete
part or lists the pin sides of an IC box; the shapes themselves are BHDL
too (`bhdl-stdlib/symbols/discrete.bhdl`). So a layout normally says only
where a part sits. What is drawn, first match wins:

1. `symbol` in the layout: `"box"`, or the name of any shape in scope.
   `map` then binds shape pins to part pins where the names differ
   (`{ "INP": "IN_A_P" }`).
2. the unit of the part's symbol block that `unit` names (`part "A" { … }`);
3. the block's `body`: the one whose `when` matches the instance, else the
   unconditional one;
4. a box with the block's pin sides;
5. with no symbol block, the shape for the part's `component_class`, and
   failing that a box with inputs and power on the left.

A drawing may still override a box's `pins` for one sheet, the way an
engineer redraws a connector to suit the page.

**Boxes.** `pins` lists each side top-to-bottom / left-to-right at a pitch
of 2 units, the first left/right pin 2 units below the top edge. `""`
leaves a gap; `"D13=PB5"` renames a pin on paper; `"GND=GND1,GND2"` draws
one pin for several (they must share a net). A box pin sits 2 units
outside the body.

**One instance, several symbols.** Place the same `inst` more than once
with a different `unit` each time (a dual op-amp as `U6A`, `U6B`). The
units are the `part` blocks of the part's symbol; a unit the part does not
declare is an error. For a part without units, `unit` is only the letter
after the reference and each placement gives its own `pins`. A unit name
longer than one letter is written after a dash (`U1-PWR`, `U1-PA`): a
high-pin-count part is drawn as a supply unit, a system unit and one unit
per port, on as many sheets as it needs (see `STM32F103Vx` in the stdlib
and `test_stm32_vb_panel.bhdl.sch.json`).

**Unconnected pins.** A drawn pin that the netlist leaves unconnected is
marked with a small × at its end. Nothing in the layout asks for it.
`"unused": "hide"` on a placement leaves those pins out of a library box
instead (one gap marks each run of hidden pins), which keeps a port unit
that uses four of sixteen pins small.

**Library boxes.** In a `symbol` block a side may rename a pin
(`D13 = PB5`) or draw several as one (`VDD = [VDD_1, VDD_2, VDD_3]`; they
must share a net). Pins along the top and bottom of a library box are
spaced by the width of their names.

**Overview sheet.** A sheet may hold `blocks`: other sheets drawn as
boxes. This is how the top-level block diagram is made, normally as the
first sheet.

```jsonc
"blocks": [
  { "sheet": "Power", "at": [16, 50], "w": 14,
    "pins": { "right": ["VBUS", "VCC_5V"], "bottom": ["RESET"] } }
],
"wires": [ ["Power.VBUS", "x=46", "y=20", "USB bridge.VBUS"] ]
```

A block's pins are nets, in the box-pin grammar, and a wire names one as
`"<sheet name>.<net>"`. A block may show any net its sheet shares with
another sheet, and need not show them all (ground is usually left off).
Without `pins` it shows every shared net, power and ground on the left.
The check is the same as for parts: a wire that joins block pins of two
different nets is a SHORT, and a pin for a net the sheet does not share
is an error. A shown pin with nothing on it is a readability warning.
Net display aliases apply to the pin names.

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

## 5. Importing a shape

`bhdl-import-shape` converts someone else's drawing into a `shape` block.
It is an authoring aid: it prints BHDL for a person to review and commit.
Nothing reads KiCad or SVG files when a schematic is built.

```text
bhdl-import-shape kicad Device.kicad_sym                 # list the symbols
bhdl-import-shape kicad Device.kicad_sym --symbol R --rotate 270 --name resistor
bhdl-import-shape svg relay.svg --name relay --pin 1@0,10 --pin 2@60,10
```

* **KiCad** (`.kicad_sym`): one unit of one symbol (`--unit`, default 1),
  with what KiCad shares between units. Millimetres with y up become
  50 mil grid units with y down. A pin takes its KiCad name, or its
  number when the name is blank or repeated; its lead is the KiCad pin
  line. KiCad draws two-terminal parts upright, so `--rotate 270` lays
  one flat with pin 1 on the left. Closed outlines come in unfilled.
  The De Morgan body style is not read.
* **SVG**: `line`, `polyline`, `polygon`, `rect`, `circle`, `path` (lines
  and Bézier curves, flattened) and `text`. `--scale` is drawing units
  per grid unit (default 10). Pins come from `--pin NAME@x,y` or from
  elements whose id is `pin-NAME`. Transforms, ellipses and arc path
  commands are refused or skipped with a note, so flatten the drawing first.
* Both: `--rename OLD=NEW` for a pin, `--name`, `-o file`. A pin that
  would land off the grid is an error, and so is a result that does not
  read back as valid BHDL (a pin named after a reserved word, such as
  `in`, needs `--rename`).

Mind the licence of what you import. KiCad's own libraries are
CC-BY-SA 4.0 with an exception for designs that use them, so check that
it suits the library you are committing a converted symbol to.

## 6. Not done yet

* **Stale layouts.** When the board changes after the layout was written,
  verification fails loudly. The follow-up is a truthful fallback — draw
  what still verifies and put new parts in a flagged strip — plus a
  hand-off to the agent to redraw only the affected block.
* **Symbol library** is small (two-terminal parts, FETs, BJTs, op-amps);
  a part with no shape is a box. A `symbol` block cannot yet draw several
  physical pins as one (a layout's `"GND=GND1,GND2"` can).
* **Overview blocks** are plain boxes; they do not link to their sheets
  in the HTML view, and the overview does not show board ports.
* **KiCad export.** The resolved geometry (parts, pin points, segments,
  labels) maps directly onto `.kicad_sch`; `kicad-cli sch erc` would then
  be a second, independent check.
* Simulation annotations (V/I) are not drawn on these sheets.
