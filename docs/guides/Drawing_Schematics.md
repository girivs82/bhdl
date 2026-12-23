# Drawing a board's schematic

A BHDL schematic that reads like an engineer drew it is **authored**: a
person or a coding agent decides where the parts go and writes that down in
`<board>.bhdl.sch.json`. BHDL owns the symbols and the pin geometry, redraws
the sheet deterministically, and checks the ink against the netlist. A
drawing that is wired wrongly cannot pass.

This guide is the workflow. The file format is
[`docs/spec/Schematic_Drawn_Layout.md`](../spec/Schematic_Drawn_Layout.md).

## The loop

```sh
scripts/schematic_authoring/draw.sh <board>          # board in tests/circuits/realistic
scripts/schematic_authoring/draw.sh <board> <dir>    # board elsewhere
```

1. **Get the brief.** With no layout yet, `draw.sh` writes
   `tests/scratch/drawn/<board>.brief.json`: every part with its refdes,
   entity, value, pins and the net on each pin, and every net with its pins.
   Nothing else is needed to know what must be drawn.
2. **Plan the sheets.** Group parts by function, the way the block diagram
   would: input protection, each supply rail, the processor and its ports,
   connectors. One function per sheet or per titled box. Note what repeats
   (a buck stage, a decoupling capacitor, an LED with its resistor): those
   become templates.
3. **Write `scripts/schematic_authoring/<board>.py`.** It builds `Sheet`
   objects with `sch_author.py` and calls `write(...)`. Place the main IC
   of a group first, then the parts around it, then the wires.
4. **Run `draw.sh <board>`.** It rewrites the layout, runs the checker and
   prints the verdict with every error and warning.
5. **Fix until it says `connectivity VERIFIED`** with no readability
   warnings, then **look at the PNGs** and fix what reads badly. The
   checker cannot judge taste.

The 37-part STM32 board and the 90-part megaboard each took three rounds.

## What the checker tells you

| Message | Meaning | Usual fix |
|---|---|---|
| `SHORT — one piece of wire joins A and B` | ink connects two nets | an elbow ran along another pin or wire: use `"^pin"` (vertical first) or an `x=`/`y=` waypoint |
| `OPEN — net N is drawn as k separate pieces` | a net's pins are not all joined | add the wire, or put a flag of that net on each piece |
| `pin U1.P is connected in the netlist but not drawn` | the symbol you drew lacks that pin | add it to the box's `pins` |
| `part X is not placed on any sheet` | forgotten part | place it |
| `text "…" is struck through by a wire` | a wire crosses a label | move the wire or set `label` to another side |
| `the title block covers …` | the bottom-right corner is occupied | grow the sheet `size` |
| `no net given and none known at that point` | a flag at a bare point | give the flag a `net` |

Errors make the CLI exit non-zero and stamp the sheet `NOT VERIFIED`.

## Conventions that make a sheet read well

* Signal flows left to right; supply rails run along the top, ground hangs
  below. Power enters a sheet on the left and leaves on the right.
* Decoupling capacitors hang from the rail next to the pin they serve.
* Join sheets with named flags (`style: "port"` for signals that leave the
  sheet, power flags for rails), not long wires.
* Give compiler-made net names a readable alias in `net_names`.
* Draw a part with more than about forty pins as units: supply, system
  pins, one unit per port (`unit`, and `"unused": "hide"` where a port uses
  few pins). Put the units in the part's `symbol` block in the stdlib so
  every board gets them.
* When a line needs a pull-up and the row above is occupied, hang the
  resistor below the line with a small rail label rather than cross the row.
* When adjacent pins fan out to separate circuits, let the top line turn
  first and each lower line turn further out; nothing crosses.
* Write the overview sheet last, from the nets the other sheets share.

## Geometry to remember

* Grid unit = 50 mil. A two-pin part is 6 units long: placed at `(x, y)`,
  its pins are at ±3. `rot: 90` stands it upright with pin 1 on top.
* A box placed at `(x, y)` has its top-left corner there. Left and right
  pins end 2 units outside the body, the first one 2 units below the top,
  the rest every 2 units. A box of `n` rows is `2n + 2` units tall.
* Wire points may name pins (`"U1.VIN"`), so only parts need coordinates.

## Worked examples

| Board | Script | Shows |
|---|---|---|
| Arduino Uno R3 | `arduino_uno_r3.py` | four sheets, overview blocks, shaped symbols, a dual op-amp as units |
| FPGA/DDR4 megaboard | `test_megaboard_fpga_ddr4.py` | 90 parts, a buck stage as a template stamped three times, capacitor banks |
| STM32F103VB panel | `test_stm32_vb_panel.py` | a 100-pin part as library units, hidden unused pins, fan-out without crossings |

Each script reproduces the checked-in layout byte for byte.

## A first draft without anyone drawing

```sh
bhdl board.bhdl visualize -o board.html
```

`visualize` writes the drawn sheets as its document. `--drawn out/board.svg`
also writes one SVG per sheet. If the drawing does not match the netlist,
plain `visualize` says so and writes the previous generator's document
instead (`--v4` asks for that document directly); with `--drawn`,
`--layout`, `--auto-layout` or `--save-layout` it is an error.

A board that has no `<board>.bhdl.sch.json` is laid out automatically:
fixed drawing rules, no model and no hand work
(`bhdl-schematic/src/drawn/auto.rs`). The result goes through the same
checker as an authored layout. Two options go with it:

- `--save-layout board.bhdl.sch.json` writes the automatic layout as a
  layout file. Saved beside the board it becomes the board's layout: edit
  it, and later runs use it instead of laying out again.
- `--auto-layout` lays out automatically even when a layout file exists.

`scripts/schematic_authoring/auto.sh <board>` does this for a board in
`tests/circuits/realistic` and renders PNGs into `tests/scratch/auto/`.

The rules:

- Every part with three or more pins is an anchor. A transistor or an
  op-amp unit is drawn with its stdlib symbol (the brief lists each
  shape's pin positions under `shapes`); anything else is a box.
- Each signal pin gets its own horizontal lane on which its resistors,
  capacitors and diodes are laid out. Rows are spaced so lanes never cross.
- A regulator or protection IC takes its supply on the left and delivers on
  the right, with the inductor in line and its own capacitors on the rail.
- A part whose signals mostly go to one larger part (half of them; for an
  IC of more than 8 pins also at least four) sits at the end of that
  part's lanes and is wired straight across. A transistor driven by an IC pin sits at the end of that pin's
  lane.
- A part between two pins of the same IC (a crystal, a boot capacitor)
  stands between those pins' lanes; a pin moves to its partner's side for
  it. A part to another signal net waits for the lane that reaches it with
  a wire instead of hanging off the first lane with a label.
- A net is a supply, declared or not, when every IC pin on it is a power
  pin (by direction or by name: VCC, VDD, ...). It gets the supply symbol.
- A ferrite, inductor or fuse between two supply rails is drawn in line
  with a supply symbol at each end. A test point stands on its net's lane.
- A two-pin connector or IC is a box, not a two-terminal symbol.
- A decoupling capacitor is drawn in the cell of the part it belongs to.
  What the board says comes first: `near <part>` in a `decoupling` block
  or a `decouple <part>` statement (the brief carries it as `decouples`).
  Then the part whose name it shares (`u1_c1`, `c_gate`), the part it sits
  inside, the only IC on its rail, or the one regulator that makes the
  rail. Capacitors the board declares `distributed`, and those nothing
  places, form a bank per rail.
- Feedback around an op-amp (an input tied to the output, or parts from
  the output back to an input) is drawn around the symbol.
- Any other net that reaches another anchor ends in a named label.
- Sheets follow function. Everything that makes or switches a supply rail
  goes on power sheets, in the order the power flows and named after the
  rails made there. Each large IC then gets a sheet with the parts that
  share most signal nets with it.
- A block of the board's own hierarchy with four or more parts in it gets
  its own sheet. Inside a sheet, stages follow the signal from left to
  right.
- A board that fits on one sheet (a taller one is allowed up to 40 parts)
  is drawn on one sheet.
- With more than one sheet, an Overview sheet comes first: every sheet as
  a block, power sheets on the left, and one vertical track per shared
  net. Past 16 shared signal nets it shows the supply rails only.

It has been run over all 116 boards in `tests/circuits/realistic`: the 114
that compile all verify.

The result verifies and reads correctly pin by pin, but it does not show
the board's structure as well as a drawn layout does. Across the 114 boards
in `tests/circuits/realistic` that compile, 54% of nets come out fully
wired; the rest carry a label or a supply symbol somewhere. Known weak
spots:

- A net that visits three or more parts in different cells is a label on
  all but one of them.
- A decoupling capacitor on a rail several ICs share is drawn with one of
  them only when the board says which (`near <part>`, `decouple <part>`,
  or a shared name). Otherwise it stands in a bank for the rail: 45 of the
  501 capacitors on these boards, besides 34 declared `distributed`.
  `near <two-pin part>` is not followed yet.
- Boxes are as tall as their lanes need, not as their pins need, so sheets
  have a lot of empty space.
- Signal flow is not ordered: an input can end up on the right.
- The overview is a bus diagram, not a signal-flow drawing, and is where
  the wire crossings are.
- Potentiometer networks (tone stacks) come out as one long chain.
- A test point on a supply rail sits apart from it.

Use it as a starting point or a fallback, not as the finished drawing.

## Blocks, and wires between groups

A block of the board's hierarchy is drawn as the parts inside it, not as a
part of its own: an entity declared `as design`, or one whose every pin is
`virtual` (the rule ERC and place-and-route use). The brief lists these
under `blocks`. An entity with an `expansion` that is neither is still
taken for a part and drawn beside its own contents; declare it `as design`.

On a sheet the groups stand in the order the signals flow, and a net that
only joins two neighbouring groups is drawn as a wire between them instead
of two names (`drawn::join`). Every such wire is tried against the checker
and kept only when the sheet still matches the netlist with no new
warning or crossing.

The last part of a chain goes on in line to its rail when nothing else is
on its net (an LED after its resistor), so a row of such chains takes a
row each. Short groups stack in columns beside a tall one. A test point on
a supply rail stands on the rail where a regulator makes it.

## Hints: the judgement calls, without the drawing

The automatic layout cannot know what a circuit is for. A hints file tells
it, and nothing else: no coordinates, no wires.

```json
{
  "sheets": [ { "title": "555 blinker, gated LED", "parts": ["J1", "blinker_timer", "gate"] } ],
  "sides": { "U1.RESET": "left" },
  "rails": ["VCC_5V"],
  "grounds": ["AGND"],
  "decouples": { "c_555": "blinker_timer" },
  "names": { "auto_blinker_OUT": "BLINK" }
}
```

- `sheets`: the sheets in order, and on each its main parts (ICs,
  connectors, transistors) left to right. Parts not named keep the sheets
  the rules give them.
- `sides`: the side of its IC a pin is drawn on.
- `rails`, `grounds`: nets to draw with a supply or ground symbol.
- `decouples`: the part a capacitor is drawn with.
- `names`: the name a net is shown under.

Parts are named by instance or by reference designator. Every key is
optional. `<board>.bhdl.hints.json` beside the board is picked up by
itself; `--hints <file>` names another.

The layout still draws by rule and the checker still proves the result, so
a hint can make a drawing read better or worse but cannot make it wrong.
Anything in the file that does not fit the board is reported and ignored.

That makes the file small enough for a language model to write, including
a small one run locally:

```sh
bhdl board.bhdl visualize --auto-layout --hints-prompt prompt.txt   # the request: format, board, what the rules chose
ollama run <model> < prompt.txt > board.bhdl.hints.json              # any model, any runner
bhdl board.bhdl visualize -o board.html                              # drawn with the hints, checked
```

The answer may be wrapped in prose or a code fence; the outermost `{ … }`
is read. BHDL does not call a model itself.

## When the board changes

The layout names parts and pins. After an edit to the board, run `draw.sh`
again: new parts are reported as not placed, removed ones as not in the
netlist, rewired pins as shorts or opens. Fix the script where it points.
Nothing repairs a layout automatically yet.
