//! Automatic layout — a drawn schematic with nobody drawing it.
//!
//! [`auto_layout`] turns the brief into the same [`DrawnLayout`] a person
//! would write, so the same checker proves its wiring and the same
//! renderer draws it. It uses no model: a fixed set of drawing rules
//! ("banded fan-out").
//!
//! * Every part with three or more pins is an *anchor*. It is drawn with
//!   its library symbol when that is a shape (transistor, op-amp unit),
//!   else as a box: supply pins on top, ground pins on the bottom, signals
//!   left and right.
//! * Each signal pin owns a horizontal *lane* running away from the
//!   anchor. The two-pin parts on that pin's net are laid along the lane:
//!   a part to a rail hangs off it (up to a supply, down to ground), a
//!   part to another signal net sits in line and the lane continues on
//!   the far net.
//! * Rows are spaced so that every lane has its own band. Lanes therefore
//!   never cross, whatever the circuit.
//! * Power flow: a regulator, converter or protection IC takes its supply
//!   on the left and delivers on the right. A supply pin's lane carries
//!   that part's own capacitors and ends in the rail's symbol; an
//!   inductor, ferrite or fuse from a switch node to a rail sits in line.
//! * Direct wiring: a connector or small part whose signals mostly go to
//!   one larger anchor is drawn at the end of that anchor's lanes, pin
//!   facing pin. A transistor driven by an anchor pin is drawn at the end
//!   of that pin's lane.
//! * A part between two pins of one anchor (a crystal, a boot capacitor)
//!   stands between those pins' lanes. Feedback around an op-amp goes
//!   around its symbol.
//! * A net is a supply, declared or not, when every IC pin on it is a power
//!   pin. A ferrite, inductor or fuse between two supplies is drawn in line.
//! * Any other net that reaches another anchor ends in a named label.
//!   Parts between two rails (decoupling) hang on their owner's supply
//!   lane, or form a bank under the anchor whose name they share, or on a
//!   last sheet.
//! * Cells (an anchor with everything around it) are sorted into
//!   functional groups: the circuits that make or switch a supply rail,
//!   then one group per large IC or per block of the board's hierarchy.
//!   Each group is packed in rows onto its own sheet or sheets, and an
//!   overview sheet with every sheet as a block comes first. A board that
//!   fits on one sheet is drawn on one.
//!
//! The result always has to pass [`super::engine::resolve`] like any other
//! layout; nothing here is trusted.

use std::collections::{BTreeMap, BTreeSet};

use super::brief::{InstView, NetView, ShapeView};
use super::hints::Applied;
use super::layout::{BlockPlace, DrawnLayout, DrawnSheet, Flag, GroupBox, Note, PartPlace, Pt, SidePins};

/// Packing limits, grid units.
const SHEET_W: i32 = 230;
const SHEET_H: i32 = 150;
/// Spacing of parts hanging off a lane.
const TAP: i32 = 10;
/// Most pins a part may have to sit at another's lanes.
const SMALL: usize = 8;
const POWER_STAGE: [&str; 4] = ["regulator", "protection_ic", "load_switch", "converter"];
/// Classes drawn with a two-terminal symbol.
const LANE_PART: [&str; 17] = [
    "resistor", "capacitor", "inductor", "ferrite_bead", "led", "diode", "tvs_diode", "protection", "varistor", "fuse", "crystal",
    "pushbutton", "switch", "passive", "battery", "thermistor", "",
];
/// Most capacitors drawn on a regulator's own rail lane; the rest of its
/// capacitors form a bank under it.
const RAIL_TAIL: usize = 6;
const SERIES_POWER: [&str; 3] = ["inductor", "ferrite_bead", "fuse"];

/// True for a part drawn as a two-terminal symbol along a wire; any other
/// part is a box or a symbol that a sheet is arranged around.
pub(crate) fn is_lane_part(inst: &InstView) -> bool {
    inst.pins.len() == 2 && LANE_PART.contains(&inst.class.replace('-', "_").as_str())
}

/// Lay a board out from its brief. The brief's instances must carry their
/// `shapes` (see [`super::symbols::shapes_of`]).
pub fn auto_layout(view: &NetView) -> DrawnLayout {
    auto_layout_with(view, &Applied::default())
}

/// Lay a board out by rule, taking the judgement calls from `hints`
/// (see [`super::hints`]). The result is checked like any other layout.
pub fn auto_layout_with(view: &NetView, hints: &Applied) -> DrawnLayout {
    let mut auto = Auto::new(view, hints);
    let mut sheets = auto.run();
    // The engine draws a supply or ground symbol by the net's declared
    // class; an implied supply has to ask for it.
    for sheet in &mut sheets {
        for f in &mut sheet.flags {
            if f.style.is_none() {
                if let Some(ground) = f.net.as_ref().and_then(|n| auto.implied.get(n)) {
                    f.style = Some(if *ground { "gnd" } else { "pwr" }.to_string());
                }
            }
        }
    }
    DrawnLayout { version: 1, net_names: auto.alias, templates: BTreeMap::new(), sheets }
}

/// A ground pin, by its name.
fn is_ground_pin(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let base = up.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    matches!(base, "GND" | "AGND" | "DGND" | "PGND" | "SGND" | "VSS" | "VSSA" | "AVSS" | "DVSS" | "EP" | "PAD" | "EPAD" | "COM")
}

/// A supply pin, by its name.
fn is_supply_pin(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let base = up.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    ["VCC", "VDD", "AVCC", "AVDD", "DVCC", "DVDD", "PVCC", "PVDD"].iter().any(|k| base.starts_with(k)) || matches!(base, "VBAT" | "VBUS" | "V+" | "VS")
}

/// A supply or control input of a power stage, by its pin name.
fn is_input_pin(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let base = up.trim_end_matches(|c: char| c.is_ascii_digit());
    if matches!(base, "IN" | "VIN" | "VCC" | "VDD" | "EN") {
        return true;
    }
    matches!(
        up.as_str(),
        "VBUS" | "PVIN" | "AVIN" | "UVLO" | "OVP" | "OVLO" | "RT" | "SS" | "MODE" | "SYNC" | "ILIM" | "COMP"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Tok {
    Text(String),
    Num(u128),
}

/// Sort key that reads digit runs as numbers (`R2` before `R10`).
fn natural(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push(Tok::Text(std::mem::take(&mut text)));
                out.push(Tok::Num(digits.parse().unwrap_or(u128::MAX)));
                digits.clear();
            }
            text.push(c);
        }
    }
    if !digits.is_empty() {
        out.push(Tok::Text(std::mem::take(&mut text)));
        out.push(Tok::Num(digits.parse().unwrap_or(u128::MAX)));
        out.push(Tok::Text(String::new()));
    } else {
        out.push(Tok::Text(text));
    }
    out
}

fn even(n: i32) -> i32 {
    n + n.rem_euclid(2)
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// Round half to even.
fn round_even(x: f64) -> i32 {
    let f = x.floor();
    let d = x - f;
    let r = if d > 0.5 || (d == 0.5 && (f as i64).rem_euclid(2) == 1) { f + 1.0 } else { f };
    r as i32
}

fn pin_ref(inst: &str, pin: &str) -> String {
    format!("{inst}.{pin}")
}

fn same(a: &Pt, b: &Pt) -> bool {
    match (a, b) {
        (Pt::Abs(p), Pt::Abs(q)) => p == q,
        (Pt::Ref(p), Pt::Ref(q)) => p == q,
        _ => false,
    }
}

fn moved(p: &Pt, dx: i32, dy: i32) -> Pt {
    match p {
        Pt::Abs([x, y]) => Pt::Abs([x + dx, y + dy]),
        other => other.clone(),
    }
}

fn part(inst: &str, at: Pt, rot: i32) -> PartPlace {
    PartPlace {
        inst: inst.to_string(),
        at,
        rot,
        flip: false,
        symbol: None,
        pins: None,
        w: None,
        map: BTreeMap::new(),
        unit: None,
        unused: None,
        label: None,
    }
}

fn flag(at: Pt, net: &str, style: Option<&str>, dir: Option<&str>, len: i32) -> Flag {
    Flag { at, net: Some(net.to_string()), style: style.map(str::to_string), dir: dir.map(str::to_string), len }
}

/// Rows for one side of a box. `items` is (label, up, down): the space each
/// pin's lane needs above and below. Returns the pin list with gaps and
/// each pin's y below the box top.
fn assemble(items: &[(String, i32, i32)], top_pad: i32) -> (Vec<String>, Vec<i32>) {
    let (mut rows, mut ys, mut y, mut prev_down) = (Vec::new(), Vec::new(), 0, 0);
    for (k, (label, up, down)) in items.iter().enumerate() {
        y = if k == 0 { 2.max(even(up + top_pad)) } else { y + 2.max(even(prev_down + up)) };
        let want = ((y - 2).div_euclid(2)) as usize;
        while rows.len() < want {
            rows.push(String::new());
        }
        rows.push(label.clone());
        ys.push(y);
        prev_down = *down;
    }
    if !items.is_empty() {
        for _ in 0..(even(prev_down) / 2 - 1).max(0) {
            rows.push(String::new());
        }
    }
    (rows, ys)
}

/// One anchor with everything drawn around it, in coordinates local to the
/// anchor's origin.
#[derive(Debug, Clone, Default)]
struct Cell {
    name: String,
    parts: Vec<PartPlace>,
    wires: Vec<Vec<Pt>>,
    flags: Vec<Flag>,
    title: Option<String>,
    /// For one unit of a multi-unit part: its pins.
    unit_pins: Option<BTreeSet<String>>,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    /// For a satellite: the first left pin's y.
    left_y0: i32,
}

impl Cell {
    fn new(name: &str) -> Self {
        Cell { name: name.to_string(), ..Default::default() }
    }

    fn merge(&mut self, other: &Cell, dx: i32, dy: i32) {
        for p in &other.parts {
            let mut q = p.clone();
            q.at = moved(&q.at, dx, dy);
            self.parts.push(q);
        }
        for w in &other.wires {
            self.wires.push(w.iter().map(|p| moved(p, dx, dy)).collect());
        }
        for f in &other.flags {
            let mut g = f.clone();
            g.at = moved(&g.at, dx, dy);
            self.flags.push(g);
        }
    }
}

/// The connected pins of a part that share a net, drawn as one pin.
#[derive(Debug, Clone)]
struct Entry {
    label: String,
    net: String,
    names: Vec<String>,
    dirs: BTreeSet<&'static str>,
}

/// A lane leaving pin `rf` towards `s` (+1 right, -1 left), `shift` rows off
/// the pin.
#[derive(Clone, Copy)]
struct LaneAt<'r> {
    rf: &'r str,
    s: i32,
    shift: i32,
}

impl LaneAt<'_> {
    fn pt(&self, dx: i32, dy: i32) -> Pt {
        if dx == 0 && dy + self.shift == 0 {
            Pt::Ref(self.rf.to_string())
        } else {
            Pt::Ref(format!("{}@{},{}", self.rf, self.s * dx, dy + self.shift))
        }
    }
}

struct Placed {
    cell: usize,
    ox: i32,
    oy: i32,
    px: i32,
    py: i32,
    w: i32,
    h: i32,
}

struct Auto<'a> {
    view: &'a NetView,
    hints: &'a Applied,
    rail: BTreeSet<String>,
    placed: BTreeSet<String>,
    owned: BTreeSet<String>,
    alias: BTreeMap<String, String>,
    /// Two-pin parts: (pin, net) with the symbol's left pin first.
    two: BTreeMap<String, [(String, Option<String>); 2]>,
    on_net: BTreeMap<String, Vec<String>>,
    decaps: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    decap_owner: BTreeMap<String, String>,
    sats: BTreeMap<String, Vec<(String, Vec<String>)>>,
    shaped: BTreeMap<String, &'a [ShapeView]>,
    /// Nets the board does not declare as supplies but that are: every IC
    /// pin on them is a power pin. Value: true for a ground.
    implied: BTreeMap<String, bool>,
    /// One-pin parts (test points) by net.
    ones: BTreeMap<String, Vec<String>>,
}

impl<'a> Auto<'a> {
    fn new(view: &'a NetView, hints: &'a Applied) -> Self {
        let mut rail: BTreeSet<String> =
            view.nets.iter().filter(|(_, v)| v.class == "power" || v.class == "ground").map(|(n, _)| n.clone()).collect();
        // A net is a supply, declared or not, when every IC pin on it is a
        // power pin and it reaches at least three pins.
        let mut ic_pins: BTreeMap<&String, Vec<(&String, &'static str)>> = BTreeMap::new();
        let mut ones: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, inst) in &view.instances {
            if inst.pins.len() == 1 {
                if let Some(net) = inst.pins.values().next().and_then(|v| v.net.as_ref()) {
                    ones.entry(net.clone()).or_default().push(name.clone());
                }
            }
            if inst.pins.len() <= 2 || inst.class == "connector" {
                continue;
            }
            for (p, v) in &inst.pins {
                if let Some(net) = &v.net {
                    ic_pins.entry(net).or_default().push((p, v.dir));
                }
            }
        }
        let mut implied: BTreeMap<String, bool> = BTreeMap::new();
        for (nets, ground) in [(&hints.rails, false), (&hints.grounds, true)] {
            for net in nets {
                if !rail.contains(net) {
                    implied.insert(net.clone(), ground);
                    rail.insert(net.clone());
                }
            }
        }
        for (net, pins) in ic_pins {
            let ground = pins.iter().all(|(p, d)| *d == "ground" || is_ground_pin(p));
            let supply = pins.iter().all(|(p, d)| *d == "power" || is_supply_pin(p));
            if rail.contains(net) || view.nets[net].pins.len() < 3 || !(ground || supply) {
                continue;
            }
            implied.insert(net.clone(), ground);
            rail.insert(net.clone());
        }
        let mut alias = BTreeMap::new();
        let mut taken: BTreeSet<String> = view.nets.keys().cloned().collect();
        for n in view.nets.keys() {
            if let Some(short) = n.strip_prefix("auto_") {
                if !taken.contains(short) {
                    alias.insert(n.clone(), short.to_string());
                    taken.insert(short.to_string());
                }
            }
        }
        for (net, shown) in &hints.names {
            if !taken.contains(shown) || alias.get(net) == Some(shown) {
                alias.insert(net.clone(), shown.clone());
                taken.insert(shown.clone());
            }
        }
        let mut two = BTreeMap::new();
        for (name, inst) in &view.instances {
            // Only a two-terminal component is a part in a lane; a two-pin
            // connector or IC is a box.
            if !is_lane_part(inst) {
                continue;
            }
            let mut pins: Vec<(String, Option<String>)> = inst.pins.iter().map(|(p, v)| (p.clone(), v.net.clone())).collect();
            pins.sort_by_key(|(p, _)| natural(p));
            // The symbol decides which pin is on the left.
            if let Some(shape) = inst.shapes.first() {
                if pins.iter().all(|(p, _)| shape.pins.contains_key(p)) {
                    pins.sort_by_key(|(p, _)| shape.pins[p][0]);
                }
            }
            let second = pins.pop().expect("two pins");
            let first = pins.pop().expect("two pins");
            two.insert(name.clone(), [first, second]);
        }
        let mut on_net: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, pins) in &two {
            for (_, n) in pins {
                if let Some(n) = n {
                    on_net.entry(n.clone()).or_default().push(name.clone());
                }
            }
        }
        Auto {
            view,
            hints,
            rail,
            placed: BTreeSet::new(),
            owned: BTreeSet::new(),
            alias,
            two,
            on_net,
            decaps: BTreeMap::new(),
            decap_owner: BTreeMap::new(),
            sats: BTreeMap::new(),
            shaped: BTreeMap::new(),
            implied,
            ones,
        }
    }

    // ── helpers ──
    fn inst(&self, name: &str) -> &'a InstView {
        &self.view.instances[name]
    }

    fn is_gnd(&self, net: &str) -> bool {
        self.implied.get(net).copied().unwrap_or_else(|| self.view.nets.get(net).map(|n| n.class == "ground").unwrap_or(false))
    }

    fn is_rail(&self, net: &str) -> bool {
        self.rail.contains(net)
    }

    fn supply(&self, net: &str) -> bool {
        self.is_rail(net) && !self.is_gnd(net)
    }

    fn shown(&self, net: &str) -> String {
        self.alias.get(net).cloned().unwrap_or_else(|| net.to_string())
    }

    fn label_len(&self, net: &str) -> i32 {
        (chars(&self.shown(net)) as f64 * 0.75) as i32 + 3
    }

    fn net_pins(&self, net: &str) -> usize {
        self.view.nets.get(net).map(|n| n.pins.len()).unwrap_or(0)
    }

    /// Both ends on rails: decoupling, bleeders, rail-to-rail parts.
    fn is_bank(&self, name: &str) -> bool {
        self.two[name].iter().all(|(_, n)| n.as_deref().map(|n| self.is_rail(n)).unwrap_or(false))
    }

    /// A ferrite, inductor or fuse from one supply rail to another.
    fn is_link(&self, name: &str) -> bool {
        self.is_series(name) && self.two[name].iter().all(|(_, n)| n.as_deref().map(|n| self.supply(n)).unwrap_or(false))
    }

    /// A link is drawn in line, a supply symbol at each end.
    fn link(&mut self, name: &str) -> Cell {
        let mut cell = Cell::new(name);
        self.placed.insert(name.to_string());
        let [(p1, n1), (p2, n2)] = self.two[name].clone();
        cell.parts.push(part(name, Pt::Abs([0, 0]), 0));
        for (s, p, net) in [(-1, p1, n1), (1, p2, n2)] {
            let net = net.unwrap_or_default();
            let rf = pin_ref(name, &p);
            cell.wires.push(vec![Pt::Ref(rf.clone()), Pt::Ref(format!("{rf}@{},0", 5 * s))]);
            cell.flags.push(flag(Pt::Ref(format!("{rf}@{},0", 5 * s)), &net, None, None, 3));
        }
        (cell.x0, cell.x1, cell.y0, cell.y1) = (-14, 14, -10, 6);
        cell.title = Some("SUPPLY LINK".into());
        cell
    }

    /// (pin on `net`, other pin, other net, is `net` on the first pin).
    fn ends(&self, name: &str, net: &str) -> (String, String, Option<String>, bool) {
        let [(p1, n1), (p2, n2)] = &self.two[name];
        if n1.as_deref() == Some(net) {
            (p1.clone(), p2.clone(), n2.clone(), true)
        } else {
            (p2.clone(), p1.clone(), n1.clone(), false)
        }
    }

    fn is_stage(&self, name: &str) -> bool {
        let class = &self.inst(name).class;
        POWER_STAGE.iter().any(|k| class.contains(k))
    }

    /// An inductor, ferrite or fuse: a part a supply runs through.
    fn is_series(&self, name: &str) -> bool {
        SERIES_POWER.contains(&self.inst(name).class.replace('-', "_").as_str())
    }

    fn part_label(inst: &InstView) -> &str {
        inst.hints.get("part_no").filter(|s| !s.is_empty()).map(String::as_str).unwrap_or(&inst.entity)
    }

    fn size(&self, name: &str) -> usize {
        self.inst(name).pins.values().filter(|v| v.net.is_some()).count()
    }

    fn signals(&self, name: &str) -> BTreeSet<String> {
        self.inst(name).pins.values().filter_map(|v| v.net.clone()).filter(|n| !self.is_rail(n)).collect()
    }

    /// Pins of an instance in natural order.
    fn pins_natural(&self, name: &str) -> Vec<(&'a String, &'a super::brief::PinView)> {
        let mut pins: Vec<_> = self.inst(name).pins.iter().collect();
        pins.sort_by_key(|(p, _)| natural(p));
        pins
    }

    /// The connected pins of a part, one entry per net.
    fn entries(&self, name: &str) -> Vec<Entry> {
        let mut order: Vec<String> = Vec::new();
        let mut by_net: BTreeMap<String, Vec<(String, &'static str)>> = BTreeMap::new();
        for (p, v) in self.pins_natural(name) {
            if let Some(net) = &v.net {
                if !by_net.contains_key(net) {
                    order.push(net.clone());
                }
                by_net.entry(net.clone()).or_default().push((p.clone(), v.dir));
            }
        }
        order
            .into_iter()
            .map(|net| {
                let pins = &by_net[&net];
                let names: Vec<String> = pins.iter().map(|(p, _)| p.clone()).collect();
                let label = if names.len() == 1 {
                    names[0].clone()
                } else {
                    let shown = if self.is_rail(&net) { self.shown(&net) } else { names.join("/") };
                    format!("{shown}={}", names.join(","))
                };
                Entry { label, dirs: pins.iter().map(|(_, d)| *d).collect(), names, net }
            })
            .collect()
    }

    /// The symbol or label that ends a pin pointing up or down.
    fn end_flag(&self, cell: &mut Cell, at: Pt, net: &str, direction: &str, len: i32) {
        if self.is_rail(net) && self.is_gnd(net) == (direction == "down") {
            cell.flags.push(flag(at, net, None, None, len));
        } else {
            cell.flags.push(flag(at, net, Some("label"), Some(direction), len));
        }
    }

    // ── one lane ──

    /// Finish a lane that has arrived on supply rail `net`: hang the
    /// owner's own capacitors on that rail, then the rail's symbol.
    fn rail_tail(&mut self, cell: &mut Cell, net: &str, at: LaneAt, mut main: Vec<Pt>, mut cursor: i32, owner: &str) -> (i32, i32, i32) {
        let mut down = 1;
        let caps: Vec<String> = self
            .decaps
            .get(owner)
            .and_then(|m| m.get(net))
            .map(|v| v.iter().filter(|c| !self.placed.contains(*c)).take(RAIL_TAIL).cloned().collect())
            .unwrap_or_default();
        for c in caps {
            self.placed.insert(c.clone());
            let (pn, po, other, first) = self.ends(&c, net);
            let x = cursor + 4;
            cell.parts.push(part(&c, at.pt(x, 5), if first { 90 } else { 270 }));
            main.push(at.pt(x, 0));
            cell.wires.push(vec![at.pt(x, 0), Pt::Ref(pin_ref(&c, &pn))]);
            if let Some(other) = other {
                self.end_flag(cell, Pt::Ref(pin_ref(&c, &po)), &other, "down", 1);
            }
            cursor = x + TAP - 4;
            down = 12;
        }
        // The rail's test points stand on it where it is made.
        let mut up = 7;
        for t in self.ones.get(net).cloned().unwrap_or_default() {
            if self.placed.contains(&t) {
                continue;
            }
            self.placed.insert(t.clone());
            let pin = self.inst(&t).pins.keys().next().cloned().unwrap_or_default();
            let x = cursor + if at.s > 0 { 4 } else { 10 };
            let mut body = part(&t, at.pt(x + 2 * at.s, -6), 0);
            body.symbol = Some("box".into());
            body.w = Some(6);
            body.pins = Some(SidePins { left: vec![pin.clone()], ..Default::default() });
            body.label = Some("above".into());
            cell.parts.push(body);
            main.push(at.pt(x, 0));
            cell.wires.push(vec![at.pt(x, 0), Pt::Ref(pin_ref(&t, &pin))]);
            cursor = x + if at.s > 0 { 10 } else { 2 };
            up = 12;
        }
        cursor += 4;
        main.push(at.pt(cursor, 0));
        cell.wires.push(main);
        cell.flags.push(flag(at.pt(cursor, 0), net, None, None, 3));
        (cursor + 4, up, down)
    }

    /// Lay the two-pin parts of `net` along a lane. `joined` pins of
    /// another part will be wired to the lane's end by the caller, so the
    /// lane stays on its net and ends bare. `tap` leaves a corner near the
    /// pin for a part the caller hangs between this lane and its
    /// neighbour. Returns (length, up, down).
    #[allow(clippy::too_many_arguments)]
    fn lane(
        &mut self,
        cell: &mut Cell,
        net: &str,
        at: LaneAt,
        n_pins: usize,
        owner: Option<&str>,
        own_nets: &BTreeSet<String>,
        joined: usize,
        tap: bool,
    ) -> (i32, i32, i32) {
        let view = self.view;
        let side = if at.s > 0 { "right" } else { "left" };
        let rf = Pt::Ref(at.rf.to_string());
        let (mut cursor, mut up, mut down) = (0, 1, 1);
        let mut main = vec![rf.clone()];
        if at.shift != 0 {
            main.push(Pt::Ref(format!("{}@{},0", at.rf, at.s * 2)));
            main.push(at.pt(2, 0));
            cursor = 2;
        }
        let mut drawn = n_pins + joined;
        if tap {
            main.push(at.pt(4, 0));
            cursor = 10;
            drawn += 1;
        }
        if let Some(owner) = owner {
            if self.supply(net) && joined == 0 {
                return self.rail_tail(cell, net, at, main, cursor, owner);
            }
        }
        if (self.owned.contains(net) || self.is_rail(net)) && joined == 0 {
            if tap {
                main.push(at.pt(cursor, 0));
            }
            if main.len() > 1 {
                cell.wires.push(main);
            }
            cell.flags.push(flag(at.pt(cursor, 0), net, Some("label"), Some(side), 3));
            return (cursor + 3 + self.label_len(net), up, down);
        }
        self.owned.insert(net.to_string());
        let mut net = net.to_string();
        let (mut chained, mut main_done) = (false, false);
        loop {
            let cands: Vec<String> = self
                .on_net
                .get(&net)
                .map(|v| v.iter().filter(|c| !self.placed.contains(*c) && !self.is_bank(c)).cloned().collect())
                .unwrap_or_default();
            let (mut hang, mut inline, mut feed): (Vec<String>, Vec<String>, Option<String>) = (Vec::new(), Vec::new(), None);
            for c in cands {
                let other = self.ends(&c, &net).2;
                let series = self.is_series(&c);
                let to_supply = other.as_deref().map(|o| self.supply(o)).unwrap_or(false);
                if owner.is_some() && joined == 0 && feed.is_none() && to_supply && series {
                    feed = Some(c);
                } else if other.as_deref().map(|o| !self.is_rail(o)).unwrap_or(false) {
                    inline.push(c);
                } else {
                    hang.push(c);
                }
            }
            let cont: Option<String> = if joined != 0 {
                None
            } else if feed.is_some() {
                feed.clone()
            } else {
                inline
                    .iter()
                    .find(|c| {
                        let other = self.ends(c, &net).2.unwrap_or_default();
                        !self.owned.contains(&other) && !own_nets.contains(&other)
                    })
                    .or(inline.first())
                    .cloned()
            };
            // A part to another signal net hangs here with a label only
            // when nothing else will draw it: a lane of this box still to
            // come, or a chain through that net, reaches it with a wire.
            let waits = |this: &Self, c: &String| {
                let other = this.ends(c, &net).2.unwrap_or_default();
                !this.owned.contains(&other)
                    && (own_nets.contains(&other)
                        || this.on_net.get(&other).map(|v| v.iter().any(|o| o != c && !this.placed.contains(o) && !this.is_bank(o))).unwrap_or(false))
            };
            let hung: Vec<String> =
                hang.into_iter().chain(inline.into_iter().filter(|c| Some(c) != cont.as_ref() && !waits(self, c))).collect();
            for t in self.ones.get(&net).cloned().unwrap_or_default() {
                if self.placed.contains(&t) {
                    continue;
                }
                // A test point: a small box standing on the lane.
                self.placed.insert(t.clone());
                drawn += 1;
                let pin = self.inst(&t).pins.keys().next().cloned().unwrap_or_default();
                let x = cursor + if at.s > 0 { 4 } else { 10 };
                let mut body = part(&t, at.pt(x + 2 * at.s, -6), 0);
                body.symbol = Some("box".into());
                body.w = Some(6);
                body.pins = Some(SidePins { left: vec![pin.clone()], ..Default::default() });
                body.label = Some("above".into());
                cell.parts.push(body);
                main.push(at.pt(x, 0));
                cell.wires.push(vec![at.pt(x, 0), Pt::Ref(pin_ref(&t, &pin))]);
                cursor = x + if at.s > 0 { 10 } else { 2 };
                up = up.max(12);
            }
            // The last part of a chain, with nothing else on its net, goes
            // on in line to its rail: a row of such chains (an LED after
            // each resistor) then takes a row each, not a column each.
            let ends_chain = chained && hung.len() == 1 && cont.is_none() && joined == 0 && drawn + 1 == self.net_pins(&net);
            for c in hung {
                let (pn, po, other, first) = self.ends(&c, &net);
                self.placed.insert(c.clone());
                drawn += 1;
                if ends_chain {
                    let cx = cursor + 5;
                    cell.parts.push(part(&c, at.pt(cx, 0), if (at.s > 0) == first { 0 } else { 180 }));
                    main.push(Pt::Ref(pin_ref(&c, &pn)));
                    let goes_up = other.as_deref().map(|o| self.supply(o)).unwrap_or(false);
                    cursor = cx + 5;
                    match other {
                        // A supply's name is as wide as the part: it stands clear of it.
                        Some(other) if goes_up => {
                            let x = cx + 5 + self.label_len(&other) / 2;
                            cell.wires.push(vec![Pt::Ref(pin_ref(&c, &po)), at.pt(x, 0)]);
                            self.end_flag(cell, at.pt(x, 0), &other, "up", 2);
                            up = up.max(6);
                            cursor = x + self.label_len(&other) / 2;
                        }
                        Some(other) => self.end_flag(cell, Pt::Ref(pin_ref(&c, &po)), &other, "down", 1),
                        None => {}
                    }
                    up = up.max(4);
                    down = down.max(4);
                    main_done = true;
                    continue;
                }
                let x = cursor + 4;
                let goes_up = other.as_deref().map(|o| self.supply(o)).unwrap_or(false);
                if goes_up {
                    cell.parts.push(part(&c, at.pt(x, -5), if first { 270 } else { 90 }));
                    up = up.max(12);
                } else {
                    cell.parts.push(part(&c, at.pt(x, 5), if first { 90 } else { 270 }));
                    down = down.max(12);
                }
                main.push(at.pt(x, 0));
                cell.wires.push(vec![at.pt(x, 0), Pt::Ref(pin_ref(&c, &pn))]);
                if let Some(other) = other {
                    self.end_flag(cell, Pt::Ref(pin_ref(&c, &po)), &other, if goes_up { "up" } else { "down" }, 1);
                }
                cursor = x + TAP - 4;
            }
            let Some(cont) = cont else { break };
            chained = true;
            let (pn, po, other, first) = self.ends(&cont, &net);
            self.placed.insert(cont.clone());
            drawn += 1;
            if drawn < self.net_pins(&net) {
                // The net goes on elsewhere: name it before leaving it.
                let x = cursor + 3;
                main.push(at.pt(x, 0));
                cell.flags.push(flag(at.pt(x, 0), &net, Some("label"), Some("up"), 1));
                up = up.max(4);
                cursor = x + self.label_len(&net) / 2;
            }
            let cx = cursor + 7;
            let rot = if (at.s > 0) == first { 0 } else { 180 };
            cell.parts.push(part(&cont, at.pt(cx, 0), rot));
            up = up.max(4);
            main.push(Pt::Ref(pin_ref(&cont, &pn)));
            cell.wires.push(main);
            main = vec![Pt::Ref(pin_ref(&cont, &po))];
            cursor = cx + 3;
            net = other.unwrap_or_default();
            drawn = 1;
            if Some(&cont) == feed.as_ref() {
                let (ln, u, d) = self.rail_tail(cell, &net, at, main, cursor, owner.unwrap_or_default());
                return (ln, up.max(u), down.max(d));
            }
            if self.owned.contains(&net) || own_nets.contains(&net) {
                cursor += 3;
                main.push(at.pt(cursor, 0));
                cell.wires.push(main);
                cell.flags.push(flag(at.pt(cursor, 0), &net, Some("label"), Some(side), 0));
                return (cursor + self.label_len(&net), up, down);
            }
            self.owned.insert(net.clone());
        }
        if main_done {
            cell.wires.push(main);
            return (cursor, up, down);
        }
        let more = drawn < self.net_pins(&net);
        if joined != 0 {
            if more {
                let x = cursor + 3;
                main.push(at.pt(x, 0));
                cell.flags.push(flag(at.pt(x, 0), &net, Some("label"), Some("up"), 1));
                up = up.max(4);
                cursor = x + self.label_len(&net) / 2;
            }
            if cursor != 0 && !same(main.last().expect("lane start"), &at.pt(cursor, 0)) {
                main.push(at.pt(cursor, 0));
            }
        } else if more {
            if cursor == 0 {
                cell.flags.push(flag(rf, &net, Some("label"), Some(side), 3));
                return (3 + self.label_len(&net), up, down);
            }
            cursor += 3;
            main.push(at.pt(cursor, 0));
            cell.flags.push(flag(at.pt(cursor, 0), &net, Some("label"), Some(side), 0));
            cursor += self.label_len(&net);
            if main.len() > 1 {
                cell.wires.push(main);
            }
            return (cursor, up, down);
        }
        if main.len() > 1 {
            cell.wires.push(main);
        }
        (cursor, up, down)
    }

    // ── a box: a host with its satellites, or a satellite on its host ──

    /// `join` (for a satellite) is (net, y): the nets its host wires to,
    /// top to bottom, and each one's y below the first.
    fn build_box(&mut self, name: &str, join: Option<&[(String, i32)]>) -> Cell {
        let inst = self.inst(name);
        let mut cell = Cell::new(name);
        self.placed.insert(name.to_string());
        let ents = self.entries(name);
        let stage = self.is_stage(name);
        let connector = inst.class == "connector";
        let (mut top, mut bottom, mut left, mut right, mut free, mut fixed): (Vec<usize>, Vec<usize>, Vec<usize>, Vec<usize>, Vec<usize>, Vec<usize>) =
            Default::default();
        let sats = self.sats.get(name).cloned().unwrap_or_default();
        let given: BTreeSet<&String> = sats.iter().flat_map(|(_, nets)| nets.iter()).collect();
        for (k, e) in ents.iter().enumerate() {
            let rail = self.is_rail(&e.net);
            let gnd = rail && self.is_gnd(&e.net);
            if join.map(|j| j.iter().any(|(n, _)| *n == e.net)).unwrap_or(false) {
                fixed.push(k);
            } else if given.contains(&e.net) {
            } else if join.is_some() {
                // Everything a satellite does not share faces away from its host.
                if gnd && !connector {
                    bottom.push(k);
                } else if rail && !connector {
                    top.push(k);
                } else {
                    right.push(k);
                }
            } else if let Some(side) = e.names.iter().find_map(|p| self.hints.sides.get(&(name.to_string(), p.clone()))) {
                if *side < 0 {
                    left.push(k);
                } else {
                    right.push(k);
                }
            } else if connector {
                free.push(k);
            } else if stage && !gnd {
                if e.names.iter().all(|n| is_input_pin(n)) {
                    left.push(k);
                } else {
                    right.push(k);
                }
            } else if rail {
                if gnd {
                    bottom.push(k);
                } else {
                    top.push(k);
                }
            } else if e.dirs.len() == 1 && e.dirs.contains("in") {
                left.push(k);
            } else if e.dirs.len() == 1 && e.dirs.contains("out") {
                right.push(k);
            } else {
                free.push(k);
            }
        }
        if connector && join.is_none() {
            left = std::mem::take(&mut free);
        }
        let by_net: BTreeMap<&str, usize> = ents.iter().enumerate().map(|(k, e)| (e.net.as_str(), k)).collect();
        let groups: Vec<(String, Vec<usize>)> = sats
            .iter()
            .map(|(b, nets)| {
                let mut g: Vec<usize> = nets.iter().map(|n| by_net[n.as_str()]).collect();
                g.sort_by_key(|k| natural(&ents[*k].names[0]));
                (b.clone(), g)
            })
            .collect();
        let n_joined: usize = groups.iter().map(|(_, g)| g.len()).sum();
        // Undirected pins keep their order: first half left, second half right.
        let want_left = ((left.len() + right.len() + free.len() + n_joined + 1) / 2).saturating_sub(left.len()).min(free.len());
        left.extend_from_slice(&free[..want_left]);
        right.extend_from_slice(&free[want_left..]);
        if stage {
            left.sort_by_key(|k| !self.is_rail(&ents[*k].net));
            right.sort_by_key(|k| !self.is_rail(&ents[*k].net));
        }

        let mut twos: Vec<String> = self.two.keys().cloned().collect();
        twos.sort_by_key(|c| natural(c));
        // Two pins with a part between them belong on the same side: an
        // undirected pin crosses over to its partner.
        if join.is_none() && !stage {
            let was_free: BTreeSet<usize> = free.iter().copied().collect();
            let mut paired: BTreeSet<usize> = BTreeSet::new();
            for c in &twos {
                let [(_, n1), (_, n2)] = &self.two[c];
                let (Some(n1), Some(n2)) = (n1, n2) else { continue };
                if self.placed.contains(c) || n1 == n2 || self.is_rail(n1) || self.is_rail(n2) {
                    continue;
                }
                let (Some(&a), Some(&b)) = (by_net.get(n1.as_str()), by_net.get(n2.as_str())) else { continue };
                if paired.contains(&a) || paired.contains(&b) {
                    continue;
                }
                let (al, bl) = (left.contains(&a), left.contains(&b));
                if al == bl || !(al || right.contains(&a)) || !(bl || right.contains(&b)) {
                    continue;
                }
                // A pin with a direction moves only when neither is free;
                // the wire is worth more than the side.
                let (mv, stay) = if was_free.contains(&a) && !was_free.contains(&b) { (a, b) } else { (b, a) };
                let (from, to) = if left.contains(&mv) { (&mut left, &mut right) } else { (&mut right, &mut left) };
                from.retain(|k| *k != mv);
                let at = to.iter().position(|k| *k == stay).expect("partner on its side");
                to.insert(at + 1, mv);
                paired.insert(a);
                paired.insert(b);
            }
        }

        // A part between two pins of this box (a crystal, a boot capacitor)
        // stands between their lanes, which are made neighbours.
        let mut bridges: Vec<(String, usize, usize, i32)> = Vec::new();
        let mut used: BTreeSet<String> = BTreeSet::new();
        for (side, sd) in [(&mut left, -1), (&mut right, 1)] {
            let at: BTreeMap<String, usize> =
                side.iter().filter(|k| !self.is_rail(&ents[**k].net)).map(|k| (ents[*k].net.clone(), *k)).collect();
            for c in &twos {
                let [(_, n1), (_, n2)] = &self.two[c];
                let (Some(n1), Some(n2)) = (n1, n2) else { continue };
                if self.placed.contains(c) || n1 == n2 || !at.contains_key(n1) || !at.contains_key(n2) || used.contains(n1) || used.contains(n2) {
                    continue;
                }
                let index = |side: &Vec<usize>, e: usize| side.iter().position(|k| *k == e).expect("entry on its side");
                let (mut a, mut b) = (at[n1], at[n2]);
                if index(side, a) > index(side, b) {
                    std::mem::swap(&mut a, &mut b);
                }
                let ib = index(side, b);
                side.remove(ib);
                let ia = index(side, a);
                side.insert(ia + 1, b);
                used.insert(n1.clone());
                used.insert(n2.clone());
                self.placed.insert(c.clone());
                bridges.push((c.clone(), a, b, sd));
            }
        }

        // Lanes, busiest net first, so that a net is drawn on the pin that
        // sits on it and not reached through a neighbour's part.
        let own_nets: BTreeSet<String> = ents.iter().filter(|e| !self.is_rail(&e.net)).map(|e| e.net.clone()).collect();
        let mut todo: Vec<(usize, i32, usize)> = left.iter().map(|k| (*k, -1, 0)).chain(right.iter().map(|k| (*k, 1, 0))).collect();
        for (b, g) in &groups {
            for k in g {
                let n = if self.shaped.contains_key(b) {
                    1
                } else {
                    self.inst(b).pins.values().filter(|v| v.net.as_deref() == Some(ents[*k].net.as_str())).count()
                };
                todo.push((*k, 1, n));
            }
        }
        let busy = |this: &Self, net: &str| this.on_net.get(net).map(|v| v.iter().filter(|c| !this.is_bank(c)).count()).unwrap_or(0);
        todo.sort_by_key(|(k, _, _)| std::cmp::Reverse(busy(self, &ents[*k].net)));
        // net → (length, up, down)
        let mut built: BTreeMap<String, (i32, i32, i32)> = BTreeMap::new();
        for (k, s, joined) in todo {
            let e = &ents[k];
            let rf = pin_ref(name, &e.names[0]);
            let mut others = own_nets.clone();
            others.remove(&e.net);
            let at = LaneAt { rf: &rf, s, shift: 0 };
            let res = self.lane(&mut cell, &e.net, at, e.names.len(), Some(name), &others, joined, used.contains(&e.net));
            built.insert(e.net.clone(), res);
        }
        for (_, a, b, _) in &bridges {
            let down = &mut built.get_mut(&ents[*a].net).expect("lane").2;
            *down = (*down).max(5);
            let up = &mut built.get_mut(&ents[*b].net).expect("lane").1;
            *up = (*up).max(5);
        }

        // Satellites: each needs its rows to be as tall as it is.
        let rows_of = |built: &BTreeMap<String, (i32, i32, i32)>, es: &[usize]| -> Vec<(String, i32, i32)> {
            es.iter().map(|k| (ents[*k].label.clone(), built[&ents[*k].net].1, built[&ents[*k].net].2)).collect()
        };
        let mut sat_cells: BTreeMap<String, Cell> = BTreeMap::new();
        for (b, g) in &groups {
            let (first, last) = (ents[g[0]].net.clone(), ents[*g.last().expect("group")].net.clone());
            if self.shaped.contains_key(b) {
                let f = built.get_mut(&first).expect("lane");
                f.1 = f.1.max(12);
                f.2 = f.2.max(12);
                continue;
            }
            let (_, rel) = assemble(&rows_of(&built, g), 0);
            let join: Vec<(String, i32)> = g.iter().zip(&rel).map(|(k, y)| (ents[*k].net.clone(), y - rel[0])).collect();
            let sc = self.build_box(b, Some(&join));
            let f = built.get_mut(&first).expect("lane");
            f.1 = f.1.max(sc.left_y0 - sc.y0);
            let l = built.get_mut(&last).expect("lane");
            l.2 = l.2.max(sc.y1 - sc.left_y0 - (rel[rel.len() - 1] - rel[0]) + 2);
            sat_cells.insert(b.clone(), sc);
        }

        let pad = if top.is_empty() { 0 } else { 2 };
        let (lrows, lys, llen) = if let Some(join) = join {
            let mut lrows: Vec<String> = Vec::new();
            let rows_at: BTreeMap<&str, i32> = join.iter().map(|(n, y)| (n.as_str(), *y)).collect();
            fixed.sort_by_key(|k| rows_at[ents[*k].net.as_str()]);
            for k in &fixed {
                let y = 2 + pad + rows_at[ents[*k].net.as_str()];
                let want = ((y - 2).div_euclid(2)) as usize;
                while lrows.len() < want {
                    lrows.push(String::new());
                }
                lrows.push(ents[*k].label.clone());
            }
            cell.left_y0 = 2 + pad;
            (lrows, Vec::new(), 0)
        } else {
            let (rows, ys) = assemble(&rows_of(&built, &left), pad);
            let llen = left.iter().map(|k| built[&ents[*k].net].0).max().unwrap_or(0).max(0);
            (rows, ys, llen)
        };
        let rorder: Vec<usize> = groups.iter().flat_map(|(_, g)| g.iter().copied()).chain(right.iter().copied()).collect();
        let (rrows, rys) = assemble(&rows_of(&built, &rorder), pad);
        let ry: BTreeMap<&str, i32> = rorder.iter().zip(&rys).map(|(k, y)| (ents[*k].net.as_str(), *y)).collect();
        let spread = |es: &[usize]| -> Vec<String> {
            let mut out: Vec<String> = es.iter().flat_map(|k| [ents[*k].label.clone(), String::new(), String::new()]).collect();
            out.truncate(out.len().saturating_sub(2));
            out
        };
        let (trow, brow) = (spread(&top), spread(&bottom));
        let widest =
            |rows: &[String]| rows.iter().map(|r| chars(r.split('=').next().unwrap_or("")) as f64 * 0.58).fold(0.0_f64, f64::max);
        let w = even((widest(&lrows) + widest(&rrows) + 3.99) as i32).max(2 * trow.len().max(brow.len()) as i32 + 2).max(6);
        let h = (2 * lrows.len().max(rrows.len()) as i32 + 2).max(4);
        let mut body = part(name, Pt::Abs([0, 0]), 0);
        body.symbol = Some("box".into());
        body.w = Some(w);
        body.pins = Some(SidePins { left: lrows, right: rrows, top: trow, bottom: brow });
        body.label = Some("above".into());
        cell.parts.insert(0, body);
        for k in top.iter().chain(bottom.iter()) {
            cell.flags.push(flag(Pt::Ref(pin_ref(name, &ents[*k].names[0])), &ents[*k].net, None, None, 2));
        }
        let mut rlen = right.iter().map(|k| built[&ents[*k].net].0).max().unwrap_or(0).max(0);
        let ly: BTreeMap<&str, i32> = left.iter().zip(&lys).map(|(k, y)| (ents[*k].net.as_str(), *y)).collect();
        for (c, a, b, sd) in &bridges {
            let ys = if *sd < 0 { &ly } else { &ry };
            let gap = ys[ents[*b].net.as_str()] - ys[ents[*a].net.as_str()];
            let (pa, pb, _, first) = self.ends(c, &ents[*a].net);
            let (ra, rb) = (pin_ref(name, &ents[*a].names[0]), pin_ref(name, &ents[*b].names[0]));
            cell.parts.push(part(c, Pt::Ref(format!("{ra}@{},{}", sd * 4, gap.div_euclid(2))), if first { 90 } else { 270 }));
            cell.wires.push(vec![Pt::Ref(format!("{ra}@{},0", sd * 4)), Pt::Ref(pin_ref(c, &pa))]);
            cell.wires.push(vec![Pt::Ref(format!("{rb}@{},0", sd * 4)), Pt::Ref(pin_ref(c, &pb))]);
        }
        let mut y1 = h + if bottom.is_empty() { 4 } else { 8 };
        for (b, g) in &groups {
            let reach = g.iter().map(|k| built[&ents[*k].net].0).max().unwrap_or(0) + 4;
            let pin = |k: usize| pin_ref(name, &ents[k].names[0]);
            let end = |k: usize| {
                let ln = built[&ents[k].net].0;
                if ln == 0 {
                    Pt::Ref(pin(k))
                } else {
                    Pt::Ref(format!("{}@{},0", pin(k), ln))
                }
            };
            if let Some(views) = self.shaped.get(b).copied() {
                let k = g[0];
                let shape = &views[0];
                let gate = self
                    .inst(b)
                    .pins
                    .iter()
                    .find(|(p, v)| v.net.as_deref() == Some(ents[k].net.as_str()) && shape.pins.contains_key(*p))
                    .map(|(p, _)| p.clone())
                    .expect("driven pin of the shape");
                let gx = shape.pins[&gate][0];
                cell.parts.push(part(b, Pt::Ref(format!("{}@{},0", pin(k), reach - gx)), 0));
                cell.wires.push(vec![end(k), Pt::Ref(pin_ref(b, &gate))]);
                self.placed.insert(b.clone());
                let skip: BTreeSet<String> = [gate].into_iter().collect();
                rlen = rlen.max(reach - gx + self.shape_ends(&mut cell, b, shape, &skip) + 4);
            } else {
                let sc = &sat_cells[b];
                let (ox, oy) = (w + 2 + reach + 2, ry[ents[g[0]].net.as_str()] - sc.left_y0);
                cell.merge(sc, ox, oy);
                for k in g {
                    let bp = self
                        .pins_natural(b)
                        .into_iter()
                        .find(|(_, v)| v.net.as_deref() == Some(ents[*k].net.as_str()))
                        .map(|(p, _)| p.clone())
                        .expect("satellite pin on the shared net");
                    cell.wires.push(vec![end(*k), Pt::Ref(pin_ref(b, &bp))]);
                }
                rlen = rlen.max(reach + 2 + sc.x1);
                y1 = y1.max(oy + sc.y1);
            }
        }
        cell.x0 = -(llen + 4);
        cell.x1 = w + rlen + 4;
        cell.y0 = if top.is_empty() { -6 } else { -10 };
        cell.y1 = y1;
        cell.title = Some(format!("{} · {}", inst.refdes, Self::part_label(inst)));
        cell
    }

    // ── a part drawn with its library shape ──

    /// Finish the pins of a shape that point up or down; returns how far
    /// the shape reaches to the right of its origin.
    fn shape_ends(&self, cell: &mut Cell, name: &str, shape: &ShapeView, skip: &BTreeSet<String>) -> i32 {
        let xs: Vec<i32> = shape.pins.values().map(|p| p[0]).collect();
        let ys: Vec<i32> = shape.pins.values().map(|p| p[1]).collect();
        let (minx, maxx) = (*xs.iter().min().unwrap_or(&0), *xs.iter().max().unwrap_or(&0));
        let (miny, maxy) = (*ys.iter().min().unwrap_or(&0), *ys.iter().max().unwrap_or(&0));
        for (p, [x, y]) in &shape.pins {
            let Some(net) = self.inst(name).pins.get(p).and_then(|v| v.net.clone()) else { continue };
            let inner = *y != miny && *y != maxy;
            if skip.contains(p) || ((*x == minx || *x == maxx) && inner) {
                continue;
            }
            let dir = if (*y as f64) < (miny + maxy) as f64 / 2.0 { "up" } else { "down" };
            self.end_flag(cell, Pt::Ref(pin_ref(name, p)), &net, dir, 2);
        }
        maxx + 8
    }

    /// The pins of a shape that point left and right, top to bottom.
    fn side_pins(shape: &ShapeView) -> (Vec<String>, Vec<String>) {
        let xs: Vec<i32> = shape.pins.values().map(|p| p[0]).collect();
        let ys: BTreeSet<i32> = shape.pins.values().map(|p| p[1]).collect();
        let (minx, maxx) = (*xs.iter().min().unwrap_or(&0), *xs.iter().max().unwrap_or(&0));
        let (miny, maxy) = (*ys.iter().next().unwrap_or(&0), *ys.iter().next_back().unwrap_or(&0));
        let mid = |y: i32| (y != miny && y != maxy) || ys.len() == 1;
        let pick = |x: i32| {
            let mut v: Vec<&String> = shape.pins.iter().filter(|(_, p)| p[0] == x && mid(p[1])).map(|(n, _)| n).collect();
            v.sort_by_key(|n| shape.pins[*n][1]);
            v.into_iter().cloned().collect::<Vec<String>>()
        };
        let left = pick(minx);
        let right = if minx != maxx { pick(maxx) } else { Vec::new() };
        (left, right)
    }

    fn shaped_cell(&mut self, name: &str, shape: &ShapeView) -> Cell {
        let inst = self.inst(name);
        let net_of = |p: &str| inst.pins.get(p).and_then(|v| v.net.clone());
        let mut cell = Cell::new(name);
        self.placed.insert(name.to_string());
        cell.unit_pins = shape.unit.as_ref().map(|_| shape.pins.keys().cloned().collect());
        let mut body = part(name, Pt::Abs([0, 0]), 0);
        body.unit = shape.unit.clone();
        cell.parts.push(body);
        let (left, right) = Self::side_pins(shape);
        let (mut ext_l, mut ext_r) = (0, 0);
        let (mut up, mut down) = (8, 8);
        // Feedback: an input tied to the output, or parts from the output
        // back to an input, go around the symbol (over it for the upper
        // input, under it for the lower).
        let mut extra: BTreeMap<String, usize> = BTreeMap::new();
        let mut follower: BTreeSet<String> = BTreeSet::new();
        let outs: Vec<&String> = right.iter().filter(|p| net_of(p).is_some()).collect();
        if outs.len() == 1 {
            let onet = net_of(outs[0]).expect("connected output");
            if !self.is_rail(&onet) {
                let [ox, oy] = shape.pins[outs[0]];
                for p in &left {
                    let ln = net_of(p);
                    let [px, py] = shape.pins[p];
                    let sign = if py < oy { -1 } else { 1 };
                    let mut loops: Vec<Option<String>> = Vec::new();
                    match &ln {
                        Some(ln) if *ln == onet => {
                            follower.insert(p.clone());
                            loops.push(None);
                        }
                        Some(ln) if !self.is_rail(ln) => {
                            for c in self.on_net.get(ln).cloned().unwrap_or_default() {
                                if !self.placed.contains(&c) && !self.is_bank(&c) && self.ends(&c, ln).2.as_deref() == Some(onet.as_str()) {
                                    loops.push(Some(c));
                                }
                            }
                        }
                        _ => {}
                    }
                    for (k, c) in loops.into_iter().enumerate() {
                        let yl = sign * (11 + 6 * k as i32);
                        match c {
                            None => {
                                cell.wires.push(vec![Pt::Abs([px, py]), Pt::Abs([px, yl]), Pt::Abs([ox, yl]), Pt::Abs([ox, oy])]);
                                *extra.entry(onet.clone()).or_default() += 1;
                            }
                            Some(c) => {
                                let ln = ln.clone().expect("feedback net");
                                self.placed.insert(c.clone());
                                let first = self.ends(&c, &ln).3;
                                let cx = (px + ox).div_euclid(2);
                                cell.parts.push(part(&c, Pt::Abs([cx, yl]), if first { 0 } else { 180 }));
                                cell.wires.push(vec![Pt::Abs([px, py]), Pt::Abs([px, yl]), Pt::Abs([cx - 3, yl])]);
                                cell.wires.push(vec![Pt::Abs([cx + 3, yl]), Pt::Abs([ox, yl]), Pt::Abs([ox, oy])]);
                                *extra.entry(ln).or_default() += 1;
                                *extra.entry(onet.clone()).or_default() += 1;
                            }
                        }
                        if sign < 0 {
                            up = up.max(-yl + 5);
                        } else {
                            down = down.max(yl + 4);
                        }
                    }
                }
            }
        }
        let none = BTreeSet::new();
        for (s, pins) in [(-1, &left), (1, &right)] {
            let pins: Vec<&String> = pins.iter().filter(|p| net_of(p).is_some() && !follower.contains(*p)).collect();
            let crowd = pins.iter().any(|p| {
                let net = net_of(p).expect("connected pin");
                self.on_net.get(&net).map(|v| v.iter().any(|c| !self.placed.contains(c) && !self.is_bank(c))).unwrap_or(false)
            });
            for (k, p) in pins.iter().enumerate() {
                let y = shape.pins[*p][1];
                let mut shift = 0;
                if crowd && pins.len() > 1 {
                    let mean = pins.iter().map(|q| shape.pins[*q][1] as f64).sum::<f64>() / pins.len() as f64;
                    shift = round_even((k as f64 - (pins.len() as f64 - 1.0) / 2.0) * 14.0 - (y as f64 - mean));
                }
                let net = net_of(p).expect("connected pin");
                let rf = pin_ref(name, p);
                let n_pins = 1 + extra.get(&net).copied().unwrap_or(0);
                let (ln, u, d) = self.lane(&mut cell, &net, LaneAt { rf: &rf, s, shift }, n_pins, None, &none, 0, false);
                if s < 0 {
                    ext_l = ext_l.max(ln);
                } else {
                    ext_r = ext_r.max(ln);
                }
                up = up.max(u - y - shift);
                down = down.max(d + y + shift);
            }
        }
        let skip: BTreeSet<String> = left.iter().chain(right.iter()).cloned().collect();
        self.shape_ends(&mut cell, name, shape, &skip);
        let xs: Vec<i32> = shape.pins.values().map(|p| p[0]).collect();
        cell.x0 = xs.iter().min().unwrap_or(&0) - ext_l - 4;
        cell.x1 = xs.iter().max().unwrap_or(&0) + ext_r + 4;
        cell.y0 = -up - 6;
        cell.y1 = down + 4;
        cell.title = Some(format!("{}{} · {}", inst.refdes, shape.unit.as_deref().unwrap_or(""), Self::part_label(inst)));
        cell
    }

    // ── a one-pin part: a test point, a probe ──
    fn single(&mut self, name: &str) -> Cell {
        let mut cell = Cell::new(name);
        self.placed.insert(name.to_string());
        let inst = self.inst(name);
        let mut body = part(name, Pt::Abs([0, 0]), 0);
        body.symbol = Some("box".into());
        body.w = Some(6);
        body.pins = Some(SidePins { left: inst.pins.keys().cloned().collect(), ..Default::default() });
        body.label = Some("above".into());
        cell.parts.push(body);
        let mut ext = 4;
        for (p, v) in &inst.pins {
            if let Some(net) = &v.net {
                cell.flags.push(flag(Pt::Ref(pin_ref(name, p)), net, Some("label"), Some("left"), 2));
                ext = ext.max(4 + self.label_len(net));
            }
        }
        (cell.x0, cell.x1, cell.y0, cell.y1) = (-ext - 2, 10, -4, 8);
        cell
    }

    // ── a two-pin part nothing else claimed ──
    fn orphan(&mut self, name: &str) -> Cell {
        let mut cell = Cell::new(name);
        self.placed.insert(name.to_string());
        let [(p1, n1), (p2, n2)] = self.two[name].clone();
        cell.parts.push(part(name, Pt::Abs([0, 0]), 0));
        let (mut ext_l, mut ext_r) = (0, 0);
        let (mut up, mut down) = (4, 4);
        let none = BTreeSet::new();
        for (s, p, net) in [(-1, p1, n1), (1, p2, n2)] {
            let Some(net) = net else { continue };
            let rf = pin_ref(name, &p);
            let ext = if self.is_rail(&net) {
                cell.flags.push(flag(Pt::Ref(rf), &net, None, None, 2));
                up = up.max(6);
                down = down.max(6);
                3
            } else {
                let (ln, u, d) = self.lane(&mut cell, &net, LaneAt { rf: &rf, s, shift: 0 }, 1, None, &none, 0, false);
                up = up.max(u);
                down = down.max(d);
                ln
            };
            if s < 0 {
                ext_l = ext;
            } else {
                ext_r = ext;
            }
        }
        (cell.x0, cell.x1) = (-(3 + ext_l + 3), 3 + ext_r + 3);
        (cell.y0, cell.y1) = (-up - 2, down + 2);
        cell
    }

    /// Hang `names` from supply rails drawn under the cell. Returns the new bottom.
    fn bank(&mut self, cell: &mut Cell, names: &[String], mut y: i32) -> i32 {
        let mut by_rail: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
        for c in names {
            let [(_, n1), (_, n2)] = &self.two[c];
            let (n1, n2) = (n1.clone().unwrap_or_default(), n2.clone().unwrap_or_default());
            let first_is_top = !self.is_gnd(&n1);
            by_rail.entry(if first_is_top { n1 } else { n2 }).or_default().push((c.clone(), first_is_top));
        }
        for (net, caps) in by_rail {
            y += 8;
            let mut x = cell.x0 + 6;
            let mut pts = vec![Pt::Abs([x, y])];
            cell.flags.push(flag(Pt::Abs([x, y]), &net, None, None, 3));
            for (c, first) in caps {
                x += 9;
                self.placed.insert(c.clone());
                let [(p1, n1), (p2, n2)] = self.two[&c].clone();
                let (tp, bp, bnet) = if first { (p1, p2, n2) } else { (p2, p1, n1) };
                let bnet = bnet.unwrap_or_default();
                cell.parts.push(part(&c, Pt::Abs([x, y + 6]), if first { 90 } else { 270 }));
                pts.push(Pt::Abs([x, y]));
                cell.wires.push(vec![Pt::Abs([x, y]), Pt::Ref(pin_ref(&c, &tp))]);
                if self.is_gnd(&bnet) {
                    cell.flags.push(flag(Pt::Ref(pin_ref(&c, &bp)), &bnet, None, None, 1));
                } else {
                    cell.flags.push(flag(Pt::Ref(pin_ref(&c, &bp)), &bnet, Some("label"), Some("down"), 1));
                }
            }
            cell.wires.push(pts);
            cell.x1 = cell.x1.max(x + 8);
            y += 12;
        }
        y
    }

    // ── everything ──
    fn run(&mut self) -> Vec<DrawnSheet> {
        let view = self.view;
        let mut anchors: Vec<String> =
            view.instances.iter().filter(|(n, i)| i.pins.len() >= 2 && !self.two.contains_key(*n)).map(|(n, _)| n.clone()).collect();
        anchors.sort_by_key(|n| (std::cmp::Reverse(self.size(n)), n.clone()));
        self.shaped =
            anchors.iter().filter(|n| !view.instances[*n].shapes.is_empty() && view.instances[*n].pins.len() > 2).map(|n| (n.clone(), view.instances[n].shapes.as_slice())).collect();
        let boxes: Vec<String> = anchors.iter().filter(|a| !self.shaped.contains_key(*a)).cloned().collect();
        let mut twos: Vec<String> = self.two.keys().cloned().collect();
        twos.sort_by_key(|c| natural(c));
        // Rail-to-rail parts belong to the anchor whose name they share.
        let banks: Vec<String> = twos.iter().filter(|c| self.is_bank(c) && !self.is_link(c)).cloned().collect();
        for c in &banks {
            let (mut best, mut score) = (None, 0);
            let y: Vec<&str> = c.split('_').collect();
            for a in &boxes {
                let x: Vec<&str> = a.split('_').collect();
                let k = x.iter().zip(&y).take_while(|(p, q)| p == q).count();
                if k >= 1.max(x.len() - 1) && k > score {
                    best = Some(a.clone());
                    score = k;
                }
            }
            // What the board says outright comes first: the part the
            // capacitor was placed for, or the largest piece of it when it
            // is a block that expanded into several parts.
            let hinted = self.hints.decouples.get(c).filter(|o| anchors.contains(*o)).cloned();
            let told = hinted.or_else(|| view.instances[c].decouples.as_ref().and_then(|d| {
                if anchors.contains(d) {
                    return Some(d.clone());
                }
                let prefix = format!("{d}_");
                anchors
                    .iter()
                    .filter(|a| view.instances[*a].parent.as_ref() == Some(d) || a.starts_with(&prefix))
                    .max_by_key(|a| (self.size(a), std::cmp::Reverse((*a).clone())))
                    .cloned()
            }));
            // Capacitors the board spreads over a rail belong to no part.
            if told.is_none() && view.instances[c].hints.get("placement").map(String::as_str) == Some("distributed") {
                continue;
            }
            // Else the part it sits inside, else the only IC on its rail.
            let best = told.or(best).or_else(|| {
                let parent = view.instances[c].parent.clone().filter(|p| anchors.contains(p));
                parent.or_else(|| {
                    let rails: Vec<String> = self.two[c].iter().filter_map(|(_, n)| n.clone()).filter(|n| !self.is_gnd(n)).collect();
                    let [rail] = rails.as_slice() else { return None };
                    let mut on: Vec<&String> = anchors
                        .iter()
                        .filter(|a| view.instances[*a].class != "connector")
                        .filter(|a| view.instances[*a].pins.values().any(|v| v.net.as_ref() == Some(rail)))
                        .collect();
                    if on.len() == 1 {
                        return on.pop().cloned();
                    }
                    // Several parts share the rail: the one the capacitor
                    // is named for (`c_gate` for `gate`), else the one
                    // regulator that makes the rail, for a few bulk parts.
                    let padded = format!("_{}_", c.to_lowercase());
                    let mut named: Vec<&String> = on.iter().copied().filter(|a| padded.contains(&format!("_{}_", a.to_lowercase()))).collect();
                    named.sort_by_key(|a| std::cmp::Reverse(a.len()));
                    if let Some(a) = named.first() {
                        return Some((*a).clone());
                    }
                    let makers: Vec<&String> = on
                        .iter()
                        .copied()
                        .filter(|a| self.is_stage(a))
                        .filter(|a| view.instances[*a].pins.iter().any(|(p, v)| v.net.as_ref() == Some(rail) && !is_input_pin(p)))
                        .collect();
                    let [maker] = makers.as_slice() else { return None };
                    Some((*maker).clone())
                })
            });
            if let Some(best) = best {
                self.decap_owner.insert(c.clone(), best.clone());
                for (_, n) in self.two[c].clone() {
                    let n = n.unwrap_or_default();
                    if !self.is_gnd(&n) {
                        self.decaps.entry(best.clone()).or_default().entry(n).or_default().push(c.clone());
                    }
                }
            }
        }
        // Satellites: a connector or small part that mostly talks to one
        // larger box sits at the end of that box's lanes.
        let mut host_of: BTreeMap<String, String> = BTreeMap::new();
        let mut hosts: BTreeSet<String> = BTreeSet::new();
        let mut taken: BTreeSet<(String, String)> = BTreeSet::new();
        let mut small_first = anchors.clone();
        small_first.sort_by_key(|n| (self.size(n), n.clone()));
        for b in &small_first {
            if hosts.contains(b) {
                continue;
            }
            let (mine, need) = if let Some(views) = self.shaped.get(b) {
                let (left, right) = Self::side_pins(&views[0]);
                if views.len() != 1 || left.len() != 1 || !right.is_empty() {
                    continue;
                }
                let gate = self.inst(b).pins.get(&left[0]).and_then(|v| v.net.clone());
                let mine: BTreeSet<String> = self.signals(b).into_iter().filter(|n| Some(n) == gate.as_ref()).collect();
                (mine, 1)
            } else {
                // A connector or small part needs half its signals to go
                // to the host; a larger IC also at least four.
                let mine = self.signals(b);
                let small = self.inst(b).class == "connector" || self.size(b) <= SMALL;
                let need = (if small { 1 } else { 4 }).max((mine.len() + 1) / 2);
                (mine, need)
            };
            let (mut best, mut share): (Option<String>, BTreeSet<String>) = (None, BTreeSet::new());
            for h in &boxes {
                let larger = (self.size(h), b) > (self.size(b), h);
                if h == b || host_of.contains_key(h) || !larger {
                    continue;
                }
                let theirs = self.signals(h);
                let mut s: BTreeSet<String> =
                    mine.intersection(&theirs).filter(|n| !taken.contains(&(h.clone(), (*n).clone()))).cloned().collect();
                if self.is_stage(h) {
                    s.retain(|n| !self.inst(h).pins.iter().filter(|(_, v)| v.net.as_ref() == Some(n)).all(|(p, _)| is_input_pin(p)));
                }
                if s.len() >= need && s.len() > share.len() {
                    best = Some(h.clone());
                    share = s;
                }
            }
            if let Some(best) = best {
                host_of.insert(b.clone(), best.clone());
                hosts.insert(best.clone());
                taken.extend(share.iter().map(|n| (best.clone(), n.clone())));
                self.sats.entry(best).or_default().push((b.clone(), share.into_iter().collect()));
            }
        }
        let mut cells: Vec<Cell> = Vec::new();
        for a in &anchors {
            if self.placed.contains(a) || host_of.contains_key(a) {
                continue;
            }
            if let Some(views) = self.shaped.get(a).copied() {
                for v in views {
                    let cell = self.shaped_cell(a, v);
                    cells.push(cell);
                }
            } else {
                let cell = self.build_box(a, None);
                cells.push(cell);
            }
        }
        for name in &twos {
            if !self.placed.contains(name) && self.is_link(name) {
                let cell = self.link(name);
                cells.push(cell);
            } else if !self.placed.contains(name) && !self.is_bank(name) {
                let cell = self.orphan(name);
                cells.push(cell);
            }
        }
        let mut all: Vec<String> = view.instances.keys().cloned().collect();
        all.sort_by_key(|n| natural(n));
        for name in &all {
            if view.instances[name].pins.len() < 2 && !self.placed.contains(name) {
                let cell = self.single(name);
                cells.push(cell);
            }
        }
        let mut loose: Vec<String> = Vec::new();
        let mut by_cell: Vec<(String, Vec<String>)> = Vec::new();
        for c in twos.iter().filter(|c| !self.placed.contains(*c)) {
            let owner = self.decap_owner.get(c).map(|o| host_of.get(o).unwrap_or(o).clone());
            match owner {
                Some(owner) => match by_cell.iter_mut().find(|(o, _)| *o == owner) {
                    Some((_, v)) => v.push(c.clone()),
                    None => by_cell.push((owner, vec![c.clone()])),
                },
                None => loose.push(c.clone()),
            }
        }
        for cell in cells.iter_mut() {
            if let Some(k) = by_cell.iter().position(|(o, _)| *o == cell.name) {
                let (_, names) = by_cell.remove(k);
                let y1 = cell.y1;
                cell.y1 = self.bank(cell, &names, y1) + 2;
            }
        }
        loose.extend(by_cell.into_iter().flat_map(|(_, cs)| cs));
        if !loose.is_empty() {
            let mut rest = Cell::new("rails");
            let caps_only = loose.iter().all(|c| self.inst(c).class == "capacitor");
            let spread = loose.iter().all(|c| self.inst(c).hints.get("placement").map(String::as_str) == Some("distributed"));
            rest.title = Some(if spread { "DISTRIBUTED DECOUPLING" } else if caps_only { "RAIL DECOUPLING" } else { "ACROSS THE RAILS" }.into());
            let per = ((SHEET_W - 30) / 9) as usize;
            let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for c in &loose {
                let [(_, n1), (_, n2)] = &self.two[c];
                let (n1, n2) = (n1.clone().unwrap_or_default(), n2.clone().unwrap_or_default());
                groups.entry(if self.is_gnd(&n1) { n2 } else { n1 }).or_default().push(c.clone());
            }
            let mut y = 0;
            for caps in groups.values() {
                for chunk in caps.chunks(per) {
                    y = self.bank(&mut rest, chunk, y);
                }
            }
            (rest.y0, rest.y1) = (0, y + 4);
            cells.push(rest);
        }
        self.pack(&cells)
    }

    /// The supply rails a power cell delivers: those it touches other than
    /// on a regulator's input pins.
    fn made_rails(&self, cell: &Cell) -> Vec<String> {
        let stages: Vec<&str> = cell.parts.iter().map(|p| p.inst.as_str()).filter(|i| self.is_stage(i)).collect();
        if stages.is_empty() {
            return Vec::new();
        }
        let taken: BTreeSet<&String> =
            stages.iter().flat_map(|i| self.inst(i).pins.iter()).filter(|(p, _)| is_input_pin(p)).filter_map(|(_, v)| v.net.as_ref()).collect();
        let mut out: Vec<String> = Vec::new();
        for p in &cell.parts {
            for v in self.inst(&p.inst).pins.values() {
                if let Some(n) = &v.net {
                    if self.supply(n) && !taken.contains(n) && !out.contains(n) {
                        out.push(n.clone());
                    }
                }
            }
        }
        out
    }

    /// Sort cells into functional groups, one or more sheets each:
    /// everything that makes or switches a supply rail; then one group per
    /// large IC or hierarchy block with the cells that share most signal
    /// nets with it. Returns (group name, cell indices in drawing order).
    fn groups(&self, cells: &[Cell]) -> Vec<(String, Vec<usize>)> {
        let view = self.view;
        let n = cells.len();
        let order: BTreeMap<&str, usize> = cells.iter().enumerate().map(|(k, c)| (c.name.as_str(), k)).collect();
        let pins_of = |c: &Cell, inst: &str| -> Vec<(&String, &super::brief::PinView)> {
            let only = if inst == c.name { c.unit_pins.as_ref() } else { None };
            view.instances[inst].pins.iter().filter(|(k, _)| only.map(|o| o.contains(*k)).unwrap_or(true)).collect()
        };
        let nets: Vec<BTreeSet<String>> = cells
            .iter()
            .map(|c| c.parts.iter().flat_map(|p| pins_of(c, &p.inst)).filter_map(|(_, v)| v.net.clone()).collect())
            .collect();
        let signal: Vec<BTreeSet<String>> = nets.iter().map(|s| s.iter().filter(|n| !self.is_rail(n)).cloned().collect()).collect();
        let feeds = |k: usize| nets[k].iter().any(|n| self.supply(n));
        // A regulator, or a part that joins two supply rails (a power switch).
        let stage: Vec<bool> = cells
            .iter()
            .map(|c| {
                c.parts.iter().any(|p| {
                    self.is_stage(&p.inst)
                        || (self.shaped.contains_key(&p.inst)
                            && pins_of(c, &p.inst)
                                .iter()
                                .filter(|(_, v)| v.dir != "power")
                                .filter_map(|(_, v)| v.net.as_ref())
                                .filter(|n| self.supply(n))
                                .collect::<BTreeSet<_>>()
                                .len()
                                > 1)
                })
            })
            .collect();
        let is_inst = |k: usize| view.instances.contains_key(&cells[k].name);
        let hub = |k: usize| {
            let name = &cells[k].name;
            is_inst(k)
                && !self.two.contains_key(name)
                && !self.shaped.contains_key(name)
                && view.instances[name].class != "connector"
                && !stage[k]
        };
        // The board's own hierarchy: a block with several parts inside it
        // is a group of its own, whatever its size.
        let mut kids: BTreeMap<&str, usize> = BTreeMap::new();
        for i in view.instances.values() {
            if let Some(p) = i.parent.as_deref().filter(|p| !p.is_empty()) {
                *kids.entry(p).or_default() += 1;
            }
        }
        let block = |k: usize| is_inst(k) && kids.get(cells[k].name.as_str()).copied().unwrap_or(0) >= 4 && !stage[k] && cells[k].unit_pins.is_none();
        let mut hubs: Vec<usize> = (0..n).filter(|k| block(*k) || (hub(*k) && self.size(&cells[*k].name) >= SMALL)).collect();
        if hubs.is_empty() {
            let mut cand: Vec<usize> = (0..n).filter(|k| hub(*k)).collect();
            cand.sort_by_key(|k| std::cmp::Reverse(self.size(&cells[*k].name)));
            hubs = cand.into_iter().take(1).collect();
        }
        let power: Vec<usize> = (0..n).filter(|k| stage[*k] || cells[*k].name == "rails").collect();
        let had_power = !power.is_empty();
        let mut groups: Vec<(String, Vec<usize>)> = vec![("power".to_string(), power.clone())];
        groups.extend(hubs.iter().map(|h| (cells[*h].name.clone(), vec![*h])));
        let mut rest: Vec<usize> = (0..n).filter(|k| !power.contains(k) && !hubs.contains(k)).collect();
        for g in groups.iter_mut().skip(1) {
            let parent_is = |k: usize| view.instances.get(&cells[k].name).and_then(|i| i.parent.as_deref()) == Some(g.0.as_str());
            let inside: Vec<usize> = rest.iter().copied().filter(|k| parent_is(*k)).collect();
            rest.retain(|k| !inside.contains(k));
            g.1.extend(inside);
        }
        let n_groups = groups.len();
        while !rest.is_empty() {
            let mut best: Option<(usize, usize, usize)> = None;
            for c in &rest {
                for (gi, g) in groups.iter().enumerate() {
                    let all: BTreeSet<&String> = g.1.iter().flat_map(|m| signal[*m].iter()).collect();
                    let k = signal[*c].iter().filter(|n| all.contains(n)).count();
                    if k > 0 && best.map(|b| k > b.0).unwrap_or(true) {
                        best = Some((k, *c, gi));
                    }
                }
            }
            if best.is_none() {
                // Nothing shares a signal with what is placed: a part that
                // sits on a supply rail belongs with the power circuits.
                match rest.iter().copied().find(|c| feeds(*c) && (had_power || !groups[0].1.is_empty() || n_groups == 1)) {
                    Some(c) => best = Some((0, c, 0)),
                    None => break,
                }
            }
            let (_, c, gi) = best.expect("a cell to place");
            groups[gi].1.push(c);
            rest.retain(|k| *k != c);
        }
        if !rest.is_empty() {
            groups.push(("other".to_string(), rest));
        }
        let key = |k: usize| {
            let name = cells[k].name.as_str();
            (name == "rails", self.two.contains_key(name), view.instances.get(name).map(|i| i.class == "connector").unwrap_or(false))
        };
        // Power cells in the order the power flows: a cell that makes a
        // rail comes before the cells that take it in.
        let members = groups[0].1.clone();
        let made: BTreeMap<usize, BTreeSet<String>> = members.iter().map(|k| (*k, self.made_rails(&cells[*k]).into_iter().collect())).collect();
        fn depth(c: usize, among: &[usize], gives: &BTreeMap<usize, BTreeSet<String>>, takes: &dyn Fn(usize) -> BTreeSet<String>, seen: &mut Vec<usize>) -> usize {
            let ins = takes(c);
            seen.push(c);
            let mut deepest = 0;
            for o in among {
                if !seen.contains(o) && gives[o].iter().any(|n| ins.contains(n)) {
                    deepest = deepest.max(depth(*o, among, gives, takes, seen));
                }
            }
            seen.pop();
            1 + deepest
        }
        let power_in = |c: usize| -> BTreeSet<String> { nets[c].iter().filter(|n| self.supply(n) && !made[&c].contains(*n)).cloned().collect() };
        let rank: BTreeMap<usize, usize> = members.iter().map(|k| (*k, depth(*k, &members, &made, &power_in, &mut Vec::new()))).collect();
        // Other cells in the order the signal flows: a cell that drives a
        // net comes before the cells that take it in.
        let drives: BTreeMap<usize, BTreeSet<String>> = (0..n)
            .map(|k| {
                let c = &cells[k];
                let out = if is_inst(k) {
                    view.instances[&c.name]
                        .pins
                        .iter()
                        .filter(|(p, v)| v.dir == "out" && c.unit_pins.as_ref().map(|o| o.contains(*p)).unwrap_or(true))
                        .filter_map(|(_, v)| v.net.clone())
                        .filter(|n| !self.is_rail(n))
                        .collect()
                } else {
                    BTreeSet::new()
                };
                (k, out)
            })
            .collect();
        let signal_in = |c: usize| -> BTreeSet<String> { signal[c].difference(&drives[&c]).cloned().collect() };
        let mut out = Vec::new();
        for (name, mut members) in groups {
            if members.is_empty() {
                continue;
            }
            if name == "power" {
                members.sort_by_key(|k| (cells[*k].name == "rails", rank[k], order[cells[*k].name.as_str()]));
            } else {
                let among = members.clone();
                let flow: BTreeMap<usize, usize> = among
                    .iter()
                    .map(|k| (*k, if among.len() <= 12 { depth(*k, &among, &drives, &signal_in, &mut Vec::new()) } else { 0 }))
                    .collect();
                members.sort_by_key(|k| (key(*k), flow[k], order[cells[*k].name.as_str()]));
            }
            out.push((name, members));
        }
        out
    }

    fn group_title(&self, name: &str, cells: &[&Cell], nth: usize) -> String {
        let view = self.view;
        let again = if nth > 1 { format!(" ({nth})") } else { String::new() };
        if name == "power" {
            let mut made: Vec<String> = Vec::new();
            for c in cells {
                for n in self.made_rails(c) {
                    let shown = self.shown(&n);
                    if !made.contains(&shown) {
                        made.push(shown);
                    }
                }
            }
            if made.is_empty() && cells.iter().all(|c| c.name == "rails") {
                return "Power · decoupling".into();
            }
            if made.is_empty() && !cells.iter().any(|c| c.parts.iter().any(|p| self.is_stage(&p.inst))) {
                return format!("Circuit{again}");
            }
            if made.is_empty() {
                return format!("Power{again}");
            }
            made.truncate(4);
            return format!("Power · {}", made.join(", "));
        }
        if name == "other" {
            return format!("Other circuits{again}");
        }
        let inst = &view.instances[name];
        let mut label = Self::part_label(inst).to_string();
        if view.instances.values().filter(|o| Self::part_label(o) == label).count() > 1 {
            label = format!("{} {}", inst.refdes, label);
        }
        let kinds: BTreeSet<&str> = cells
            .iter()
            .flat_map(|c| c.parts.iter())
            .filter(|p| p.inst != name && !self.two.contains_key(&p.inst))
            .map(|p| view.instances[&p.inst].class.as_str())
            .collect();
        let extra = [("connector", "connectors"), ("opamp", "analog"), ("crystal", "clock"), ("oscillator", "clock")]
            .iter()
            .find(|(k, _)| kinds.contains(k))
            .map(|(_, w)| *w);
        match (nth > 1, extra) {
            (true, Some(e)) => format!("{label} · {e}"),
            (true, None) => format!("{label} · continued"),
            (false, Some(e)) => format!("{label} and {e}"),
            (false, None) => label,
        }
    }

    /// Shelf packing, one functional group after another: rows of cells, a
    /// new sheet when one is full or a new group starts.
    fn pack(&self, cells: &[Cell]) -> Vec<DrawnSheet> {
        let shelve = |name: &str, members: &[usize], max_h: i32, sheets: &mut Vec<(String, Vec<Placed>)>| {
            let mut cur: Vec<Placed> = Vec::new();
            let (mut x, mut y, mut row_h) = (8, 12, 0);
            let mut col: Option<(i32, i32, i32)> = None;
            // Short cells stack in columns as tall as the tallest cell,
            // which sets the height of its row anyway.
            let tallest = members.iter().map(|k| cells[*k].y1 - cells[*k].y0 + 8).max().unwrap_or(0);
            for &k in members {
                let c = &cells[k];
                let (w, h) = (c.x1 - c.x0 + 6, c.y1 - c.y0 + 8);
                if let Some((cx, cy, cw)) = col {
                    let floor = if y + tallest <= max_h { y + row_h.max(tallest) } else { y + row_h };
                    if cy + h <= floor && w <= cw.max(SHEET_W - cx) {
                        // Room under the last cell of this row: stack it there.
                        cur.push(Placed { cell: k, ox: cx - c.x0 + 3, oy: cy - c.y0 + 5, px: cx, py: cy, w, h });
                        x = x.max(cx + w + 4);
                        col = Some((cx, cy + h + 4, cw.max(w)));
                        row_h = row_h.max(cy + h - y);
                        continue;
                    }
                }
                if x > 8 && x + w > SHEET_W {
                    (x, y, row_h) = (8, y + row_h + 4, 0);
                }
                if !cur.is_empty() && y + h > max_h {
                    sheets.push((name.to_string(), std::mem::take(&mut cur)));
                    (x, y, row_h) = (8, 12, 0);
                }
                cur.push(Placed { cell: k, ox: x - c.x0 + 3, oy: y - c.y0 + 5, px: x, py: y, w, h });
                col = Some((x, y + h + 4, w));
                x += w + 4;
                row_h = row_h.max(h);
            }
            if !cur.is_empty() {
                sheets.push((name.to_string(), cur));
            }
        };
        let mut groups = self.groups(cells);
        // Hinted sheets come first, as given; what they leave out keeps
        // the grouping the rules made.
        let mut titles: BTreeMap<String, String> = BTreeMap::new();
        if !self.hints.sheets.is_empty() {
            let mut used: BTreeSet<usize> = BTreeSet::new();
            let mut hinted: Vec<(String, Vec<usize>)> = Vec::new();
            for (k, (title, parts)) in self.hints.sheets.iter().enumerate() {
                let mut members: Vec<usize> = Vec::new();
                for inst in parts {
                    for (ci, c) in cells.iter().enumerate() {
                        if c.parts.iter().any(|p| &p.inst == inst) && used.insert(ci) {
                            members.push(ci);
                        }
                    }
                }
                if !members.is_empty() {
                    let key = format!("hint:{k}");
                    titles.insert(key.clone(), title.clone());
                    hinted.push((key, members));
                }
            }
            for g in groups.iter_mut() {
                g.1.retain(|k| !used.contains(k));
            }
            groups.retain(|g| !g.1.is_empty());
            hinted.extend(groups);
            groups = hinted;
        }
        let mut sheets: Vec<(String, Vec<Placed>)> = Vec::new();
        // A board that fits on one sheet is drawn on one sheet, named for
        // its largest group.
        if groups.len() > 1 && titles.is_empty() {
            // Groups in the order the signals flow, so that what one drives
            // stands to the left of what takes it.
            // Many parts declare every pin `inout`, so anything that is
            // not an input may be what drives a net.
            let nets_of = |m: &[usize], input: bool| -> BTreeSet<&String> {
                m.iter()
                    .flat_map(|k| cells[*k].parts.iter())
                    .filter_map(|p| self.view.instances.get(&p.inst))
                    .flat_map(|i| i.pins.values())
                    .filter(|v| (v.dir == "in") == input)
                    .filter_map(|v| v.net.as_ref())
                    .filter(|n| !self.is_rail(n))
                    .collect()
            };
            let gives: Vec<BTreeSet<&String>> = groups.iter().map(|(_, m)| nets_of(m, false)).collect();
            let takes: Vec<BTreeSet<&String>> = groups.iter().map(|(_, m)| nets_of(m, true)).collect();
            fn rank(g: usize, gives: &[BTreeSet<&String>], takes: &[BTreeSet<&String>], seen: &mut Vec<usize>) -> usize {
                seen.push(g);
                let mut deepest = 0;
                for o in 0..gives.len() {
                    if !seen.contains(&o) && gives[o].iter().any(|n| takes[g].contains(n)) {
                        deepest = deepest.max(rank(o, gives, takes, seen));
                    }
                }
                seen.pop();
                1 + deepest
            }
            let mut ordered: Vec<usize> = (0..groups.len()).collect();
            if groups.len() <= 12 {
                let ranks: Vec<usize> = (0..groups.len()).map(|g| rank(g, &gives, &takes, &mut Vec::new())).collect();
                ordered.sort_by_key(|g| (groups[*g].0 != "power", ranks[*g], *g));
            }
            let everything: Vec<usize> = ordered.iter().flat_map(|g| groups[*g].1.iter().copied()).collect();
            let weight = |m: &[usize]| m.iter().map(|k| cells[*k].parts.len()).sum::<usize>();
            let lead = groups.iter().rev().max_by_key(|(_, m)| weight(m)).map(|(n, _)| n.clone()).unwrap_or_default();
            // A small board may use a taller sheet to stay in one piece.
            let small = weight(&everything) <= 40;
            shelve(&lead, &everything, if small { SHEET_H + 50 } else { SHEET_H }, &mut sheets);
            if sheets.len() > 1 {
                sheets.clear();
            }
        }
        if sheets.is_empty() {
            for (name, members) in &groups {
                shelve(name, members, SHEET_H, &mut sheets);
            }
        }
        let mut out: Vec<DrawnSheet> = Vec::new();
        let mut power: Vec<bool> = Vec::new();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (name, placed) in &sheets {
            let nth = {
                let n = seen.entry(name.clone()).or_default();
                *n += 1;
                *n
            };
            let width = placed.iter().map(|p| p.px + p.w).max().unwrap_or(0) + 8;
            let height = placed.iter().map(|p| p.py + p.h).max().unwrap_or(0) + 16;
            let members: Vec<&Cell> = placed.iter().map(|p| &cells[p.cell]).collect();
            let mut title = match titles.get(name) {
                Some(t) if nth > 1 => format!("{t} ({nth})"),
                Some(t) => t.clone(),
                None => self.group_title(name, &members, nth),
            };
            while names.contains(&title) {
                title.push_str(" ·");
            }
            names.insert(title.clone());
            let mut sheet = DrawnSheet {
                name: title,
                size: [width.max(60), height.max(40)],
                boxes: Vec::new(),
                parts: Vec::new(),
                blocks: Vec::new(),
                uses: Vec::new(),
                wires: Vec::new(),
                flags: Vec::new(),
                notes: Vec::new(),
            };
            for p in placed {
                let c = &cells[p.cell];
                if let Some(title) = c.title.as_ref().filter(|t| !t.is_empty()) {
                    sheet.boxes.push(GroupBox { title: title.clone(), rect: [p.px, p.py, p.px + p.w, p.py + p.h] });
                }
                let mut shifted = Cell::default();
                shifted.merge(c, p.ox, p.oy);
                sheet.parts.extend(shifted.parts);
                sheet.wires.extend(shifted.wires);
                sheet.flags.extend(shifted.flags);
            }
            power.push(name == "power" || titles.get(name).map(|t| t.to_lowercase().contains("power")).unwrap_or(false));
            out.push(sheet);
        }
        let mut all = self.overview(&out, &power);
        all.extend(out);
        all
    }

    /// A first sheet with every other sheet as a block and the nets they
    /// share: power sheets on the left, the rest on the right, pins facing
    /// a channel in which each net has one vertical track.
    fn overview(&self, sheets: &[DrawnSheet], power: &[bool]) -> Vec<DrawnSheet> {
        let view = self.view;
        if sheets.len() < 2 {
            return Vec::new();
        }
        let mut seen: Vec<String> = Vec::new();
        let mut on: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (si, sh) in sheets.iter().enumerate() {
            for p in &sh.parts {
                let only: Option<&BTreeMap<String, [i32; 2]>> = p.unit.as_ref().and_then(|u| {
                    self.shaped.get(&p.inst).and_then(|views| views.iter().find(|v| v.unit.as_ref() == Some(u))).map(|v| &v.pins)
                });
                for (k, v) in &view.instances[&p.inst].pins {
                    let Some(net) = &v.net else { continue };
                    if !self.is_gnd(net) && only.map(|o| o.contains_key(k)).unwrap_or(true) {
                        if !on.contains_key(net) {
                            seen.push(net.clone());
                        }
                        on.entry(net.clone()).or_default().insert(si);
                    }
                }
            }
        }
        let mut shared: Vec<String> = seen.into_iter().filter(|n| on[n].len() > 1).collect();
        shared.sort_by_key(|n| (!self.is_rail(n), natural(&self.shown(n))));
        if shared.is_empty() {
            return Vec::new();
        }
        // A sheet of the nets between sheets is only worth drawing while
        // they can be followed: past that, it shows the supply rails.
        let signals = shared.iter().filter(|n| !self.is_rail(n)).count();
        let hidden = if signals > 16 { signals } else { 0 };
        if hidden > 0 {
            shared.retain(|n| self.is_rail(n));
        }
        let mut left: Vec<usize> = (0..sheets.len()).filter(|k| power[*k]).collect();
        if left.is_empty() {
            left.push(0);
        }
        let mut right: Vec<usize> = (0..sheets.len()).filter(|k| !left.contains(k)).collect();
        if right.is_empty() {
            right.push(left.pop().expect("two sheets"));
        }
        let nets_of = |si: usize| -> Vec<&String> { shared.iter().filter(|n| on[*n].contains(&si)).collect() };
        let width = |si: usize| -> i32 {
            let widest = nets_of(si).iter().map(|n| chars(&self.shown(n)) as f64 * 0.62 + 3.0).fold(chars(&sheets[si].name) as f64 * 0.7, f64::max);
            even((widest + 2.0) as i32)
        };
        let mut pins_at: BTreeMap<&String, Vec<(usize, i32)>> = BTreeMap::new();
        let mut column = |col: &[usize], mut y: i32| -> (Vec<(usize, i32)>, i32, i32) {
            let w = col.iter().map(|si| width(*si)).max().unwrap_or(6);
            let mut placed = Vec::new();
            for si in col {
                let nets = nets_of(*si);
                placed.push((*si, y));
                for (k, n) in nets.iter().enumerate() {
                    pins_at.entry(*n).or_default().push((*si, y + 2 + 2 * k as i32));
                }
                y += 2 * nets.len() as i32 + 2 + 8;
            }
            (placed, w, y)
        };
        let (lcol, lw, lh) = column(&left, 12);
        let (rcol, rw, rh) = column(&right, 13);
        let x0 = 10;
        // Tracks: nets that stay in the left column nearest to it (short
        // ones first), nets that stay in the right column nearest to that
        // (short ones last), nets that cross over in between.
        let span = |n: &String| -> (i32, i32) {
            let ys = pins_at[n].iter().map(|(_, y)| *y);
            (ys.clone().min().unwrap_or(0), ys.max().unwrap_or(0))
        };
        let place = |n: &String| -> (i32, i32) {
            let (lo, hi) = span(n);
            let in_left = pins_at[n].iter().filter(|(si, _)| left.contains(si)).count();
            if in_left == pins_at[n].len() {
                (0, hi - lo)
            } else if in_left == 0 {
                (2, lo - hi)
            } else {
                (1, lo)
            }
        };
        let mut by_track: Vec<&String> = shared.iter().collect();
        by_track.sort_by_key(|n| place(n));
        let track: BTreeMap<&String, i32> = by_track.iter().enumerate().map(|(k, n)| (*n, x0 + lw + 2 + 4 + 2 * k as i32)).collect();
        let rx = x0 + lw + 2 + 4 + 2 * shared.len() as i32 + 4;
        let mut ov = DrawnSheet {
            name: "Overview".into(),
            size: [(rx + rw + 14).max(if hidden > 0 { 90 } else { 0 }), lh.max(rh) + 18],
            boxes: Vec::new(),
            parts: Vec::new(),
            blocks: Vec::new(),
            uses: Vec::new(),
            wires: Vec::new(),
            flags: Vec::new(),
            notes: Vec::new(),
        };
        let pins = |si: usize| -> Vec<String> { nets_of(si).into_iter().cloned().collect() };
        for (si, y) in &lcol {
            let side = SidePins { right: pins(*si), ..Default::default() };
            ov.blocks.push(BlockPlace { sheet: sheets[*si].name.clone(), at: Pt::Abs([x0, *y]), pins: Some(side), w: Some(lw) });
        }
        for (si, y) in &rcol {
            let side = SidePins { left: pins(*si), ..Default::default() };
            ov.blocks.push(BlockPlace { sheet: sheets[*si].name.clone(), at: Pt::Abs([rx, *y]), pins: Some(side), w: Some(rw) });
        }
        for n in &shared {
            let (lo, hi) = span(n);
            if lo != hi {
                ov.wires.push(vec![Pt::Abs([track[n], lo]), Pt::Abs([track[n], hi])]);
            }
            for (si, y) in &pins_at[n] {
                ov.wires.push(vec![Pt::Ref(format!("{}.{}", sheets[*si].name, n)), Pt::Abs([track[n], *y])]);
            }
        }
        ov.notes.push(Note { text: "Ground is on every sheet and is not drawn here.".into(), at: [x0, lh.max(rh) + 2] });
        if hidden > 0 {
            ov.notes.push(Note {
                text: format!("{hidden} signal nets run between sheets; they are named on the sheets and not drawn here."),
                at: [x0, lh.max(rh) + 5],
            });
        }
        vec![ov]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn natural_order_reads_numbers() {
        let mut v = vec!["R10", "R2", "C1", "R1"];
        v.sort_by_key(|s| natural(s));
        assert_eq!(v, ["C1", "R1", "R2", "R10"]);
        assert_eq!(natural("a1").cmp(&natural("a1b")), Ordering::Less);
    }

    #[test]
    fn input_pins_of_a_power_stage() {
        for p in ["VIN", "in", "EN2", "VCC", "UVLO", "VDD1"] {
            assert!(is_input_pin(p), "{p}");
        }
        for p in ["SW", "VOUT", "FB", "BOOT", "INN", "ENA"] {
            assert!(!is_input_pin(p), "{p}");
        }
    }

    #[test]
    fn rows_keep_each_lane_its_band() {
        let (rows, ys) = assemble(&[("A".into(), 1, 12), ("B".into(), 12, 1)], 0);
        assert_eq!(ys, [2, 26]);
        assert_eq!(rows.len(), 13);
        assert_eq!(rows[0], "A");
        assert_eq!(rows[12], "B");
    }

    #[test]
    fn rounding_matches_half_to_even() {
        assert_eq!(round_even(0.5), 0);
        assert_eq!(round_even(1.5), 2);
        assert_eq!(round_even(-0.5), 0);
        assert_eq!(round_even(-7.0), -7);
    }
}
