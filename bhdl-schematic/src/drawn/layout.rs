//! The layout file — pure presentation, authored (typically by an LLM
//! agent) and saved beside the board as `<board>.bhdl.sch.json`.
//!
//! Coordinates are integer grid units (1 unit = 50 mil on paper, 10 px in
//! the SVG). Pins always land on the grid.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawnLayout {
    pub version: u32,
    /// Display-only aliases for net labels (`auto_U4_PB0` → `IO8`).
    /// Verification always uses the real net names.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub net_names: BTreeMap<String, String>,
    /// Repeated circuits, drawn once and stamped with [`Use`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub templates: BTreeMap<String, Template>,
    pub sheets: Vec<DrawnSheet>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawnSheet {
    pub name: String,
    /// Sheet size in grid units (A4 landscape ≈ 234 × 165, A3 ≈ 330 × 234).
    pub size: [i32; 2],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boxes: Vec<GroupBox>,
    #[serde(default)]
    pub parts: Vec<PartPlace>,
    /// Blocks that stand for other sheets: what makes a sheet the
    /// top-level block diagram.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockPlace>,
    /// Template stamps, placed after this sheet's own parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<Use>,
    /// Polylines. See [`Pt`] for the point grammar.
    #[serde(default)]
    pub wires: Vec<Vec<Pt>>,
    #[serde(default)]
    pub flags: Vec<Flag>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}

/// A circuit fragment in its own coordinate frame. Every `$name` in an
/// instance, pin or net string is replaced by the stamp's argument, and
/// every absolute coordinate is offset by the stamp's `at` — so three
/// phases, eight LEDs or twenty decoupling caps are drawn identically.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    #[serde(default)]
    pub parts: Vec<PartPlace>,
    #[serde(default)]
    pub wires: Vec<Vec<Pt>>,
    #[serde(default)]
    pub flags: Vec<Flag>,
}

/// One stamp of a template.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Use {
    pub template: String,
    /// Where the template's origin lands: a grid point, or a pin
    /// (`"U3.PD4"`, `"U3.PD4@2,0"`) so the block follows the part it serves.
    pub at: Pt,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
}

/// A titled dashed region — the functional partition a reader sees first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupBox {
    pub title: String,
    /// x0, y0, x1, y1
    pub rect: [i32; 4],
}

/// Another sheet drawn as a block. Its pins are NETS: any net that the
/// sheet shares with another sheet may be shown, and a wire between two
/// blocks is checked like any other wire (it may only join pins of one
/// net). Wires name a block pin as `"<sheet name>.<net>"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockPlace {
    /// The `name` of the sheet this block stands for.
    pub sheet: String,
    /// Top-left corner of the block's body.
    pub at: Pt,
    /// Which nets are shown, per side, in the box-pin grammar: `"VIN"`,
    /// `""` for a gap, `"USB D+=USB_DP"` to rename on paper. Default:
    /// every shared net, power and ground on the left, signals on the right.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<SidePins>,
    /// Body width in grid units (default: fitted to the pin names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartPlace {
    /// Netlist instance name (the BHDL handle — stable across refdes changes).
    pub inst: String,
    /// Two-pin and discrete symbols: the centre. Box symbols: the body's
    /// top-left corner. Op-amp: the point midway between the two inputs.
    /// `at` may also be a pin placed earlier on the sheet, optionally
    /// offset (`"U3.UCAP@-8,3"`).
    pub at: Pt,
    /// 0 | 90 | 180 | 270, clockwise. For a two-pin part: 0 puts the first
    /// pin left, 90 puts it on top.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rot: i32,
    /// Mirror across the symbol's own axis (swaps D/S on a FET, +/− on an op-amp).
    #[serde(default, skip_serializing_if = "is_false")]
    pub flip: bool,
    /// Override the symbol the part's class would pick: `box`, `opamp`,
    /// `nmos`, `pmos`, `resistor`, `capacitor`, `diode`, `led`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Box symbols: which pin goes on which side, top-to-bottom /
    /// left-to-right. `""` leaves a gap. `"VBUS=A4,B4,A9,B9"` draws one pin
    /// for several physical pins (they must share a net); `"D13=PB5"`
    /// renames a single pin on paper.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pins: Option<SidePins>,
    /// Box body width in grid units (default: fitted to the pin names).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<i32>,
    /// Role → pin name for shaped symbols (op-amp: `+`, `-`, `out`,
    /// optional `v+`, `v-`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<String, String>,
    /// Unit letter when one instance is drawn as several symbols (`A`, `B`,
    /// `P` for the power unit). Shown after the refdes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// `"hide"` leaves out the pins of a library box that the netlist does
    /// not connect; by default they are drawn and marked ×.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unused: Option<String>,
    /// Where the refdes/value text goes: `right` | `left` (vertical parts),
    /// `above` | `below` | `top` (horizontal parts), `above` | `below` |
    /// `inside` (boxes), `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidePins {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub right: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bottom: Vec<String>,
}

/// One point of a wire.
///
/// * `[x, y]` — absolute grid point;
/// * `"R1.2"` — a pin (`instance.pin`), wherever the symbol put it;
/// * `"R1.2@4,-2"` — a point offset from a pin by (dx, dy);
/// * `"x=40"`, `"y=12"` — move to that column / row, keeping the other axis;
/// * `"dx=5"`, `"dy=-3"` — relative move.
///
/// Two consecutive points that are not on a common row or column are joined
/// by an elbow, horizontal first; prefix a pin with `^` (`"^R1.2"`) to go
/// vertical first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Pt {
    Abs([i32; 2]),
    Ref(String),
}

/// A net label or power symbol. Same-named flags are connected by name —
/// this is how a net leaves a wire and how sheets talk to each other.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flag {
    /// A pin (`"C6.2"`) or an absolute point that a wire touches.
    pub at: Pt,
    /// Net name. Optional (and verified) when `at` is a pin — the netlist
    /// already knows; required at an absolute point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// `gnd` | `pwr` | `label` | `port`. Default: from the net's class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// `up` | `down` | `left` | `right`. Default: gnd down, pwr up, label right.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Stub length drawn from `at` towards `dir` before the symbol.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub len: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub text: String,
    pub at: [i32; 2],
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}
fn is_false(v: &bool) -> bool {
    !*v
}
