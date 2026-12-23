//! Resolve an authored layout against the netlist, and PROVE it.
//!
//! Resolution turns the layout's symbolic points into grid geometry.
//! Verification then forgets what the author meant: it re-extracts
//! connectivity from the ink alone (wire segments touching pins, wires
//! touching wires, same-named flags) and compares it with the netlist.
//! A short, an open, an undrawn pin or an unplaced part is an ERROR; ink
//! that is legal but hard to read (text over a wire, a wire through a
//! symbol) is a WARNING and counted, so an authoring loop has a number to
//! drive to zero.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::brief::NetView;
use super::layout::{DrawnLayout, PartPlace, Pt};
use super::symbols::{self, Side, Symbol, SymbolLibrary};

pub type P = (i32, i32);
/// Pixels per grid unit.
pub const G: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagStyle {
    Gnd,
    Pwr,
    Label,
    Port,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone)]
pub struct RText {
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub size: f64,
    pub anchor: Anchor,
    /// CSS class: ref | val | pin | net | pwr | note | box
    pub class: &'static str,
    /// Part this text belongs to (its own body never counts as a collision).
    pub owner: Option<usize>,
}

impl RText {
    /// x0, y0, x1, y1 in px.
    pub fn bbox(&self) -> [f64; 4] {
        let w = text_width(&self.text, self.size, self.class);
        let x0 = match self.anchor {
            Anchor::Start => self.x,
            Anchor::Middle => self.x - w / 2.0,
            Anchor::End => self.x - w,
        };
        [x0, self.y - self.size * 0.8, x0 + w, self.y + self.size * 0.2]
    }
}

#[derive(Debug, Clone)]
pub struct RPart {
    pub inst: String,
    pub sym: Symbol,
}

#[derive(Debug, Clone)]
pub struct RFlag {
    pub at: P,
    pub net: String,
    pub style: FlagStyle,
    pub dir: Dir,
    /// Outline of a port flag, px.
    pub outline: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, Default)]
pub struct RSheet {
    pub name: String,
    pub size: [i32; 2],
    pub boxes: Vec<(String, [i32; 4])>,
    pub parts: Vec<RPart>,
    pub segs: Vec<(P, P)>,
    pub junctions: Vec<P>,
    /// Ends of drawn pins that the netlist leaves unconnected (marked ×).
    pub no_connects: Vec<P>,
    pub flags: Vec<RFlag>,
    pub texts: Vec<RText>,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Connectivity or coverage faults — the drawing does not match the netlist.
    pub errors: Vec<String>,
    /// Readability faults — correct ink that reads badly.
    pub warnings: Vec<String>,
    pub parts_placed: usize,
    pub parts_total: usize,
    pub nets_total: usize,
    /// Nets drawn entirely as wires (no flag).
    pub nets_wired: usize,
    pub crossings: usize,
}

impl Report {
    pub fn verified(&self) -> bool {
        self.errors.is_empty()
    }
    pub fn summary(&self) -> String {
        format!(
            "{} — {}/{} parts, {} nets ({} fully wired, {} by flag), {} wire crossings, {} readability warnings",
            if self.verified() { "connectivity VERIFIED against netlist".to_string() } else { format!("{} CONNECTIVITY ERRORS", self.errors.len()) },
            self.parts_placed,
            self.parts_total,
            self.nets_total,
            self.nets_wired,
            self.nets_total - self.nets_wired,
            self.crossings,
            self.warnings.len(),
        )
    }
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub board: String,
    pub sheets: Vec<RSheet>,
    pub report: Report,
}

/// Average glyph advance in em — bold classes run wider.
fn glyph_em(class: &str) -> f64 {
    match class {
        "ref" | "net" | "pwr" | "box" => 0.7,
        _ => 0.58,
    }
}

/// Estimated width of a run of text in px. Advances follow the sans face
/// the SVG asks for: capitals and digits are wider than lower case, and a
/// label that is all capitals ("CSD87350Q5D") runs well past the average.
fn text_width(text: &str, size: f64, class: &str) -> f64 {
    let bold = if glyph_em(class) > 0.6 { 1.1 } else { 1.0 };
    let em: f64 = text
        .chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.3,
            ' ' | 'f' | 't' | 'r' | 'I' | '(' | ')' | '[' | ']' | '-' | '/' => 0.38,
            'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.9,
            c if c.is_ascii_uppercase() || c.is_ascii_digit() => 0.67,
            c if c.is_ascii() => 0.6,
            _ => 0.72,
        })
        .sum();
    em * size * bold
}

struct Uf(Vec<usize>);
impl Uf {
    fn find(&mut self, mut a: usize) -> usize {
        while self.0[a] != a {
            self.0[a] = self.0[self.0[a]];
            a = self.0[a];
        }
        a
    }
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a] = b;
        }
    }
}

fn inside(p: P, s: &(P, P)) -> bool {
    let ((x1, y1), (x2, y2)) = *s;
    if x1 == x2 {
        p.0 == x1 && p.1 > y1.min(y2) && p.1 < y1.max(y2)
    } else {
        p.1 == y1 && p.0 > x1.min(x2) && p.0 < x1.max(x2)
    }
}

fn seg_hits_rect(s: &(P, P), r: [f64; 4]) -> bool {
    let (x1, y1, x2, y2) = (s.0 .0 as f64 * G, s.0 .1 as f64 * G, s.1 .0 as f64 * G, s.1 .1 as f64 * G);
    let (sx0, sx1, sy0, sy1) = (x1.min(x2), x1.max(x2), y1.min(y2), y1.max(y2));
    sx0 < r[2] && sx1 > r[0] && sy0 < r[3] && sy1 > r[1]
}

fn rects_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

fn shrink(r: [f64; 4], d: f64) -> [f64; 4] {
    [r[0] + d, r[1] + d, r[2] - d, r[3] - d]
}

fn parse_dir(s: &str) -> Option<Dir> {
    Some(match s {
        "up" => Dir::Up,
        "down" => Dir::Down,
        "left" => Dir::Left,
        "right" => Dir::Right,
        _ => return None,
    })
}

/// `"U3.PD4@2,-1"` → (`"U3.PD4"`, [2, -1]).
fn split_offset(r: &str) -> Result<(&str, [i32; 2]), String> {
    let Some((name, off)) = r.split_once('@') else { return Ok((r, [0, 0])) };
    let bad = || format!("\"{r}\": offset must be @dx,dy");
    let (dx, dy) = off.split_once(',').ok_or_else(bad)?;
    Ok((name, [dx.trim().parse().map_err(|_| bad())?, dy.trim().parse().map_err(|_| bad())?]))
}

/// Where a part or a stamp lands: a grid point (in its template's frame),
/// or a pin already placed on this sheet, plus an offset.
/// Split `instance.pin`. Both names may hold dots (a sheet called "3.3V",
/// an interface pin called "q.V"), so the split is the one that names a
/// drawn pin; without one, the last dot.
fn split_pin<'a>(name: &'a str, pin_at: &HashMap<(String, String), (usize, P)>) -> Option<(&'a str, &'a str)> {
    name.match_indices('.')
        .map(|(i, _)| (&name[..i], &name[i + 1..]))
        .find(|(inst, pin)| pin_at.contains_key(&(inst.to_string(), pin.to_string())))
        .or_else(|| name.rsplit_once('.'))
}

fn anchor(
    at: &Pt,
    origin: [i32; 2],
    sheet: usize,
    pin_at: &HashMap<(String, String), (usize, P)>,
) -> Result<[i32; 2], String> {
    match at {
        Pt::Abs([x, y]) => Ok([x + origin[0], y + origin[1]]),
        Pt::Ref(r) => {
            let (name, off) = split_offset(r)?;
            let (inst, pin) = split_pin(name, pin_at).ok_or_else(|| format!("\"{r}\" is not instance.pin"))?;
            match pin_at.get(&(inst.to_string(), pin.to_string())) {
                Some((s, p)) if *s == sheet => Ok([p.0 + off[0], p.1 + off[1]]),
                _ => Err(format!("anchor {name} is not a pin placed earlier on this sheet")),
            }
        }
    }
}

/// Replace `$name` with the stamp's argument, longest name first.
fn substitute(s: &str, args: &std::collections::BTreeMap<String, String>) -> String {
    let mut keys: Vec<&String> = args.keys().collect();
    keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
    let mut out = s.to_string();
    for k in keys {
        out = out.replace(&format!("${k}"), &args[k]);
    }
    out
}

/// Resolve and verify. Never fails: every problem lands in the report, and
/// whatever could be resolved is still returned so it can be drawn and looked at.
pub fn resolve(layout: &DrawnLayout, view: &NetView, lib: &SymbolLibrary) -> Resolved {
    if layout.sheets.iter().all(|s| s.blocks.is_empty()) {
        return resolve_with(layout, view, view, lib);
    }
    // Sheet blocks: resolve the circuit sheets first to learn which nets
    // each one carries, then stand every sheet in as a part whose pins are
    // the nets it shares with another sheet.
    let mut circuit = layout.clone();
    circuit.sheets.iter_mut().for_each(|s| s.blocks.clear());
    let first = resolve_with(&circuit, view, view, lib);
    let mut on_sheet: Vec<BTreeSet<String>> = vec![BTreeSet::new(); first.sheets.len()];
    for (si, sheet) in first.sheets.iter().enumerate() {
        for part in &sheet.parts {
            let Some(inst) = view.instances.get(&part.inst) else { continue };
            for name in part.sym.pins.iter().flat_map(|p| &p.names) {
                if let Some(net) = inst.pins.get(name).and_then(|p| p.net.clone()) {
                    on_sheet[si].insert(net);
                }
            }
        }
        on_sheet[si].extend(sheet.flags.iter().map(|f| f.net.clone()));
    }
    let mut with_blocks = view.clone();
    for (si, sheet) in layout.sheets.iter().enumerate() {
        let mut pins = BTreeMap::new();
        for net in &on_sheet[si] {
            let shared = on_sheet.iter().enumerate().any(|(sj, nets)| sj != si && nets.contains(net));
            let Some(info) = view.nets.get(net).filter(|_| shared) else { continue };
            let dir = match info.class {
                "power" => "power",
                "ground" => "ground",
                _ => "inout",
            };
            pins.insert(net.clone(), super::brief::PinView { net: Some(net.clone()), dir });
        }
        with_blocks.instances.entry(sheet.name.clone()).or_insert(super::brief::InstView {
            refdes: sheet.name.clone(),
            class: "sheet".into(),
            entity: format!("sheet {}", si + 1),
            value: String::new(),
            parent: None,
            decouples: None,
            hints: BTreeMap::new(),
            attrs: BTreeMap::new(),
            pins,
            shapes: Vec::new(),
        });
    }
    resolve_with(layout, &with_blocks, view, lib)
}

/// A sheet block as a box part: its pins are nets. Display aliases apply
/// unless the author renamed a pin.
fn block_as_part(block: &super::layout::BlockPlace, layout: &DrawnLayout, view: &NetView) -> PartPlace {
    let shown = |net: &str| match layout.net_names.get(net) {
        Some(alias) => format!("{alias}={net}"),
        None => net.to_string(),
    };
    let pins = match &block.pins {
        Some(given) => {
            let side = |v: &Vec<String>| v.iter().map(|e| if e.contains('=') || e.is_empty() { e.clone() } else { shown(e) }).collect();
            super::layout::SidePins { left: side(&given.left), right: side(&given.right), top: side(&given.top), bottom: side(&given.bottom) }
        }
        None => {
            let mut sides = super::layout::SidePins::default();
            if let Some(inst) = view.instances.get(&block.sheet) {
                for want in ["power", "ground", "inout"] {
                    for (net, pin) in inst.pins.iter().filter(|(_, p)| p.dir == want) {
                        if want == "inout" { sides.right.push(shown(net)) } else { sides.left.push(shown(net)) }
                    }
                }
            }
            sides
        }
    };
    PartPlace {
        inst: block.sheet.clone(),
        at: block.at.clone(),
        rot: 0,
        flip: false,
        symbol: Some("box".into()),
        pins: Some(pins),
        w: block.w,
        map: BTreeMap::new(),
        unit: None,
        unused: None,
        label: None,
    }
}

/// `view` is what the drawing may place (parts, and sheets standing in as
/// blocks); `real` is the netlist the drawing has to cover.
fn resolve_with(layout: &DrawnLayout, view: &NetView, real: &NetView, lib: &SymbolLibrary) -> Resolved {
    let is_block = |inst: &str| !real.instances.contains_key(inst) && view.instances.contains_key(inst);
    let mut report = Report::default();
    let mut sheets: Vec<RSheet> = Vec::new();
    // (instance, physical pin) → (sheet, point)
    let mut pin_at: HashMap<(String, String), (usize, P)> = HashMap::new();
    let mut placed: BTreeSet<String> = BTreeSet::new();

    // Per sheet: wires and flags after template expansion.
    let mut expanded: Vec<(Vec<Vec<Pt>>, Vec<super::layout::Flag>)> = Vec::new();

    // ── Pass 1: symbols ──
    for (si, ls) in layout.sheets.iter().enumerate() {
        let mut sheet = RSheet { name: ls.name.clone(), size: ls.size, ..Default::default() };
        for b in &ls.boxes {
            sheet.boxes.push((b.title.clone(), b.rect));
            sheet.texts.push(RText {
                x: b.rect[0] as f64 * G + 6.0,
                y: b.rect[1] as f64 * G + 14.0,
                text: b.title.clone(),
                size: 11.0,
                anchor: Anchor::Start,
                class: "box",
                owner: None,
            });
        }
        for n in &ls.notes {
            for (i, line) in n.text.lines().enumerate() {
                sheet.texts.push(RText {
                    x: n.at[0] as f64 * G,
                    y: n.at[1] as f64 * G + 12.0 * i as f64,
                    text: line.to_string(),
                    size: 9.5,
                    anchor: Anchor::Start,
                    class: "note",
                    owner: None,
                });
            }
        }
        // Parts first, then template stamps (a stamp may anchor on a part's
        // pin). Stamps contribute wires and flags to the sheet's own.
        let mut wires = ls.wires.clone();
        let mut flags = ls.flags.clone();
        let mut todo: Vec<(PartPlace, [i32; 2])> = ls.parts.iter().map(|p| (p.clone(), [0, 0])).collect();
        for block in &ls.blocks {
            if block.sheet == ls.name {
                report.errors.push(format!("sheet \"{}\": a sheet cannot hold a block of itself", ls.name));
            } else if real.instances.contains_key(&block.sheet) {
                report.errors.push(format!(
                    "sheet \"{}\": \"{}\" names both a sheet and a part; rename the sheet",
                    ls.name, block.sheet
                ));
            } else if !layout.sheets.iter().any(|s| s.name == block.sheet) {
                report.errors.push(format!("sheet \"{}\": there is no sheet named \"{}\"", ls.name, block.sheet));
            } else {
                todo.push((block_as_part(block, layout, view), [0, 0]));
            }
        }
        let mut pending_uses = ls.uses.iter();
        loop {
            for (place, origin) in todo.drain(..) {
                let at = match anchor(&place.at, origin, si, &pin_at) {
                    Ok(a) => a,
                    Err(e) => {
                        report.errors.push(format!("sheet \"{}\": {}: {e}", ls.name, place.inst));
                        continue;
                    }
                };
                let Some(inst) = view.instances.get(&place.inst) else {
                    report.errors.push(format!("sheet \"{}\": part \"{}\" is not in the netlist", ls.name, place.inst));
                    continue;
                };
                let sym = match symbols::build(inst, &place, at, lib) {
                    Ok(s) => s,
                    Err(e) => {
                        report.errors.push(format!("sheet \"{}\": {} ({}): {e}", ls.name, place.inst, inst.refdes));
                        continue;
                    }
                };
                for pin in &sym.pins {
                    let nets: BTreeSet<_> = pin.names.iter().map(|n| inst.pins[n].net.clone()).collect();
                    if nets.len() > 1 {
                        report.errors.push(format!(
                            "{}: pins {:?} are drawn as one pin but sit on different nets",
                            place.inst, pin.names
                        ));
                    }
                    if nets.len() == 1 && nets.contains(&None) {
                        sheet.no_connects.push((pin.at[0], pin.at[1]));
                    }
                    for n in &pin.names {
                        if pin_at.insert((place.inst.clone(), n.clone()), (si, (pin.at[0], pin.at[1]))).is_some() {
                            report.errors.push(format!("{}.{n} is drawn twice", place.inst));
                        }
                    }
                }
                placed.insert(place.inst.clone());
                let pi = sheet.parts.len();
                part_texts(&mut sheet.texts, pi, inst, &place, &sym);
                sheet.parts.push(RPart { inst: place.inst.clone(), sym });
            }
            let Some(u) = pending_uses.next() else { break };
            let Some(t) = layout.templates.get(&u.template) else {
                report.errors.push(format!("sheet \"{}\": no template named \"{}\"", ls.name, u.template));
                continue;
            };
            let origin = match anchor(&u.at, [0, 0], si, &pin_at) {
                Ok(o) => o,
                Err(e) => {
                    report.errors.push(format!("sheet \"{}\": stamp of \"{}\": {e}", ls.name, u.template));
                    continue;
                }
            };
            let sub = |s: &str| substitute(s, &u.args);
            let pt = |p: &Pt| match p {
                Pt::Abs([x, y]) => Pt::Abs([x + origin[0], y + origin[1]]),
                Pt::Ref(r) => {
                    let r = sub(r);
                    // Absolute row/column tokens live in the template's frame too.
                    let shifted = |key: &str, off: i32| {
                        r.strip_prefix(key).and_then(|v| v.parse::<i32>().ok()).map(|v| format!("{key}{}", v + off))
                    };
                    Pt::Ref(shifted("x=", origin[0]).or_else(|| shifted("y=", origin[1])).unwrap_or(r))
                }
            };
            for p in &t.parts {
                let mut p = p.clone();
                p.inst = sub(&p.inst);
                if let Pt::Ref(r) = &p.at {
                    p.at = Pt::Ref(sub(r));
                }
                for v in p.map.values_mut() {
                    *v = sub(v);
                }
                todo.push((p, origin));
            }
            for w in &t.wires {
                wires.push(w.iter().map(&pt).collect());
            }
            for f in &t.flags {
                let mut f = f.clone();
                f.at = pt(&f.at);
                f.net = f.net.as_deref().map(&sub);
                flags.push(f);
            }
        }
        expanded.push((wires, flags));
        sheets.push(sheet);
    }

    // ── Pass 2: wires and flags ──
    let pin_net = |inst: &str, pin: &str| -> Option<String> {
        view.instances.get(inst).and_then(|i| i.pins.get(pin)).and_then(|p| p.net.clone())
    };
    let lookup_pin = |si: usize, r: &str, sheet_name: &str| -> Result<(P, String, String), String> {
        let (name, off) = split_offset(r)?;
        let (inst, pin) = split_pin(name, &pin_at).ok_or_else(|| format!("\"{r}\" is not instance.pin"))?;
        match pin_at.get(&(inst.to_string(), pin.to_string())) {
            Some((s, p)) if *s == si => Ok(((p.0 + off[0], p.1 + off[1]), inst.to_string(), pin.to_string())),
            Some(_) => Err(format!("{r} is drawn on another sheet than \"{sheet_name}\"")),
            None => Err(format!("{r} is not a drawn pin")),
        }
    };
    for (si, ls) in layout.sheets.iter().enumerate() {
        let mut segs: Vec<(P, P)> = Vec::new();
        for (wi, wire) in expanded[si].0.iter().enumerate() {
            let mut cur: Option<P> = None;
            for tok in wire {
                let step: Result<(P, bool), String> = match tok {
                    Pt::Abs([x, y]) => Ok(((*x, *y), false)),
                    Pt::Ref(s) => {
                        let (vfirst, body) = match s.strip_prefix('^') {
                            Some(b) => (true, b),
                            None => (false, s.as_str()),
                        };
                        let rel = |key: &str| body.strip_prefix(key).and_then(|v| v.trim().parse::<i32>().ok());
                        match (cur, rel("x="), rel("y="), rel("dx="), rel("dy=")) {
                            (Some(c), Some(x), ..) => Ok(((x, c.1), false)),
                            (Some(c), _, Some(y), ..) => Ok(((c.0, y), false)),
                            (Some(c), _, _, Some(dx), _) => Ok(((c.0 + dx, c.1), false)),
                            (Some(c), _, _, _, Some(dy)) => Ok(((c.0, c.1 + dy), false)),
                            (None, a, b, c, d) if a.or(b).or(c).or(d).is_some() => {
                                Err(format!("\"{s}\" cannot start a wire"))
                            }
                            _ => lookup_pin(si, body, &ls.name).map(|(p, _, _)| (p, vfirst)),
                        }
                    }
                };
                match step {
                    Err(e) => {
                        report.errors.push(format!("sheet \"{}\" wire #{wi}: {e}", ls.name));
                        cur = None;
                    }
                    Ok((p, vfirst)) => {
                        if let Some(c) = cur {
                            if c.0 != p.0 && c.1 != p.1 {
                                let elbow = if vfirst { (c.0, p.1) } else { (p.0, c.1) };
                                segs.push((c, elbow));
                                segs.push((elbow, p));
                            } else if c != p {
                                segs.push((c, p));
                            }
                        }
                        cur = Some(p);
                    }
                }
            }
        }
        let mut flags = Vec::new();
        for (fi, f) in expanded[si].1.iter().enumerate() {
            let at: Result<(P, Option<String>), String> = match &f.at {
                Pt::Abs([x, y]) => Ok(((*x, *y), None)),
                Pt::Ref(r) => lookup_pin(si, r, &ls.name)
                    .map(|(p, inst, pin)| (p, if r.contains('@') { None } else { pin_net(&inst, &pin) })),
            };
            let (p, pin_net_name) = match at {
                Ok(v) => v,
                Err(e) => {
                    report.errors.push(format!("sheet \"{}\" flag #{fi}: {e}", ls.name));
                    continue;
                }
            };
            let net = match (&f.net, pin_net_name) {
                (Some(n), Some(pn)) if *n != pn => {
                    report.errors.push(format!(
                        "sheet \"{}\" flag #{fi}: says net \"{n}\" but its pin is on \"{pn}\"",
                        ls.name
                    ));
                    continue;
                }
                (Some(n), _) => n.clone(),
                (None, Some(pn)) => pn,
                (None, None) => {
                    report.errors.push(format!("sheet \"{}\" flag #{fi}: no net given and none known at that point", ls.name));
                    continue;
                }
            };
            let Some(info) = view.nets.get(&net) else {
                report.errors.push(format!("sheet \"{}\" flag #{fi}: net \"{net}\" is not in the netlist", ls.name));
                continue;
            };
            let style = match f.style.as_deref() {
                Some("gnd") => FlagStyle::Gnd,
                Some("pwr") => FlagStyle::Pwr,
                Some("label") => FlagStyle::Label,
                Some("port") => FlagStyle::Port,
                Some(other) => {
                    report.errors.push(format!("sheet \"{}\" flag #{fi}: unknown style \"{other}\"", ls.name));
                    continue;
                }
                None => match info.class {
                    "ground" => FlagStyle::Gnd,
                    "power" => FlagStyle::Pwr,
                    _ => FlagStyle::Label,
                },
            };
            let dir = match f.dir.as_deref().map(parse_dir) {
                Some(Some(d)) => d,
                Some(None) => {
                    report.errors.push(format!("sheet \"{}\" flag #{fi}: bad dir", ls.name));
                    continue;
                }
                None => match style {
                    FlagStyle::Gnd => Dir::Down,
                    FlagStyle::Pwr => Dir::Up,
                    _ => Dir::Right,
                },
            };
            let end = match dir {
                Dir::Up => (p.0, p.1 - f.len),
                Dir::Down => (p.0, p.1 + f.len),
                Dir::Left => (p.0 - f.len, p.1),
                Dir::Right => (p.0 + f.len, p.1),
            };
            if end != p {
                segs.push((p, end));
            }
            let shown = layout.net_names.get(&net).cloned().unwrap_or_else(|| net.clone());
            let outline = flag_text(&mut sheets[si].texts, end, &shown, style, dir);
            flags.push(RFlag { at: end, net, style, dir, outline });
        }
        sheets[si].segs = segs;
        sheets[si].flags = flags;
    }

    // ── Pass 3: connectivity from the ink ──
    // net → set of (sheet, component root), and which of those carry a flag.
    let mut net_comps: BTreeMap<String, BTreeSet<(usize, usize)>> = BTreeMap::new();
    let mut net_flagged: BTreeMap<String, BTreeSet<(usize, usize)>> = BTreeMap::new();
    for (si, sheet) in sheets.iter_mut().enumerate() {
        let mut idx: HashMap<P, usize> = HashMap::new();
        let mut id = |p: P, idx: &mut HashMap<P, usize>| -> usize {
            let n = idx.len();
            *idx.entry(p).or_insert(n)
        };
        let mut ends: HashMap<P, usize> = HashMap::new();
        for s in &sheet.segs {
            id(s.0, &mut idx);
            id(s.1, &mut idx);
            *ends.entry(s.0).or_default() += 1;
            *ends.entry(s.1).or_default() += 1;
        }
        // drawn pins on this sheet: point → [(inst, pin, net)]
        let mut pins_here: Vec<(P, String, String)> = Vec::new();
        for part in &sheet.parts {
            for pin in &part.sym.pins {
                for n in &pin.names {
                    let p = (pin.at[0], pin.at[1]);
                    id(p, &mut idx);
                    pins_here.push((p, part.inst.clone(), n.clone()));
                }
            }
        }
        for f in &sheet.flags {
            id(f.at, &mut idx);
        }
        let mut uf = Uf((0..idx.len()).collect());
        for s in &sheet.segs {
            uf.union(idx[&s.0], idx[&s.1]);
        }
        let mut junctions: BTreeSet<P> = BTreeSet::new();
        let pin_pts: BTreeSet<P> = pins_here.iter().map(|(p, _, _)| *p).collect();
        let pts: Vec<P> = idx.keys().copied().collect();
        for p in pts {
            let mut through = 0;
            for s in &sheet.segs {
                if inside(p, s) {
                    uf.union(idx[&p], idx[&s.0]);
                    through += 1;
                }
            }
            let e = ends.get(&p).copied().unwrap_or(0);
            let is_pin = pin_pts.contains(&p);
            if through > 0 && e == 0 && is_pin {
                report.warnings.push(format!(
                    "sheet \"{}\": a wire runs over a pin at ({}, {}) without ending there",
                    sheet.name, p.0, p.1
                ));
            }
            if e + 2 * through + usize::from(is_pin) >= 3 {
                junctions.insert(p);
            }
        }
        sheet.junctions = junctions.into_iter().collect();

        let mut comp_nets: BTreeMap<usize, BTreeMap<String, Vec<String>>> = BTreeMap::new();
        for (p, inst, pin) in &pins_here {
            let Some(net) = pin_net(inst, pin) else { continue };
            let root = uf.find(idx[p]);
            comp_nets.entry(root).or_default().entry(net.clone()).or_default().push(format!("{inst}.{pin}"));
            if is_block(inst) {
                // A block pin is the net itself, as it leaves that sheet:
                // connected by name, like a label.
                net_flagged.entry(net.clone()).or_default().insert((si, root));
                if ends.get(p).copied().unwrap_or(0) == 0 && !sheet.segs.iter().any(|s| inside(*p, s)) && !sheet.flags.iter().any(|f| f.at == *p) {
                    report.warnings.push(format!("sheet \"{}\": block pin {inst}.{pin} is not wired to anything", sheet.name));
                }
            }
            net_comps.entry(net).or_default().insert((si, root));
        }
        for f in &sheet.flags {
            let root = uf.find(idx[&f.at]);
            comp_nets.entry(root).or_default().entry(f.net.clone()).or_default().push(format!("flag {}", f.net));
            net_comps.entry(f.net.clone()).or_default().insert((si, root));
            net_flagged.entry(f.net.clone()).or_default().insert((si, root));
        }
        for nets in comp_nets.values() {
            if nets.len() > 1 {
                let detail: Vec<String> = nets.iter().map(|(n, who)| format!("{n} [{}]", who.join(", "))).collect();
                report.errors.push(format!("sheet \"{}\": SHORT — one piece of wire joins {}", sheet.name, detail.join(" and ")));
            }
        }
        // Wire ends that touch nothing.
        let mut roots_with_owner: BTreeSet<usize> = comp_nets.keys().copied().collect();
        for s in &sheet.segs {
            let r = uf.find(idx[&s.0]);
            if roots_with_owner.insert(r) {
                report.warnings.push(format!(
                    "sheet \"{}\": wire near ({}, {}) connects to no pin and no flag",
                    sheet.name, s.0 .0, s.0 .1
                ));
            }
        }
        // Crossings: perpendicular segments meeting strictly inside both.
        for (i, a) in sheet.segs.iter().enumerate() {
            for b in &sheet.segs[i + 1..] {
                let (h, v) = if a.0 .1 == a.1 .1 && b.0 .0 == b.1 .0 {
                    (a, b)
                } else if b.0 .1 == b.1 .1 && a.0 .0 == a.1 .0 {
                    (b, a)
                } else {
                    continue;
                };
                let x = (v.0 .0, h.0 .1);
                if inside(x, h) && inside(x, v) {
                    report.crossings += 1;
                }
            }
        }
    }

    // ── Pass 4: coverage and opens ──
    report.parts_total = real.instances.len();
    report.parts_placed = placed.iter().filter(|p| real.instances.contains_key(*p)).count();
    for (name, inst) in &real.instances {
        if !placed.contains(name) {
            report.errors.push(format!("part {} ({}, {}) is not placed on any sheet", name, inst.refdes, inst.entity));
            continue;
        }
        for (pin, pv) in &inst.pins {
            if pv.net.is_some() && !pin_at.contains_key(&(name.clone(), pin.clone())) {
                report.errors.push(format!(
                    "pin {name}.{pin} (net {}) is connected in the netlist but not drawn",
                    pv.net.as_deref().unwrap_or("")
                ));
            }
        }
    }
    report.nets_total = view.nets.len();
    for net in view.nets.keys() {
        let comps = net_comps.get(net).cloned().unwrap_or_default();
        let flagged = net_flagged.get(net).cloned().unwrap_or_default();
        let unflagged = comps.difference(&flagged).count();
        let islands = unflagged + usize::from(!flagged.is_empty());
        if islands > 1 {
            report.errors.push(format!(
                "OPEN — net {net} is drawn as {islands} separate pieces ({unflagged} of them carry no {net} flag)"
            ));
        } else if flagged.is_empty() {
            report.nets_wired += 1;
        }
    }

    // ── Pass 5: readability ──
    for sheet in &sheets {
        let lim = [0.0, 0.0, sheet.size[0] as f64 * G, sheet.size[1] as f64 * G];
        let bodies: Vec<[f64; 4]> = sheet
            .parts
            .iter()
            .map(|p| [p.sym.body[0] * G, p.sym.body[1] * G, p.sym.body[2] * G, p.sym.body[3] * G])
            .collect();
        let mut warn = |m: String| report.warnings.push(format!("sheet \"{}\": {m}", sheet.name));
        for (i, a) in bodies.iter().enumerate() {
            if a[0] < lim[0] || a[1] < lim[1] || a[2] > lim[2] || a[3] > lim[3] {
                warn(format!("{} lies outside the sheet", sheet.parts[i].inst));
            }
            for (j, b) in bodies.iter().enumerate().skip(i + 1) {
                if rects_overlap(*a, *b) {
                    warn(format!("{} overlaps {}", sheet.parts[i].inst, sheet.parts[j].inst));
                }
            }
            for s in &sheet.segs {
                if seg_hits_rect(s, shrink(*a, 1.0)) {
                    warn(format!("a wire near ({}, {}) runs through {}", s.0 .0, s.0 .1, sheet.parts[i].inst));
                }
            }
        }
        // The title block sits in the bottom right corner (see svg.rs);
        // nothing drawn may lie under it.
        let title = [lim[2] - 8.0 - 330.0, lim[3] - 8.0 - 54.0, lim[2] - 8.0, lim[3] - 8.0];
        for (name, r) in &sheet.boxes {
            let b = [r[0] as f64 * G, r[1] as f64 * G, r[2] as f64 * G, r[3] as f64 * G];
            if rects_overlap(title, b) {
                warn(format!("the title block covers part of the group \"{name}\"; grow the sheet or move the group"));
            }
        }
        for (i, b) in bodies.iter().enumerate() {
            if rects_overlap(title, *b) {
                warn(format!("the title block covers {}", sheet.parts[i].inst));
            }
        }
        if let Some(s) = sheet.segs.iter().find(|s| seg_hits_rect(s, title)) {
            warn(format!("the title block covers a wire near ({}, {})", s.0 .0, s.0 .1));
        }
        for (i, t) in sheet.texts.iter().enumerate() {
            let tb = shrink(t.bbox(), 0.8);
            for u in &sheet.texts[i + 1..] {
                if rects_overlap(tb, shrink(u.bbox(), 0.8)) {
                    warn(format!("text \"{}\" overlaps text \"{}\"", t.text, u.text));
                }
            }
            for (pi, b) in bodies.iter().enumerate() {
                if t.owner != Some(pi) && rects_overlap(tb, *b) {
                    warn(format!("text \"{}\" overlaps {}", t.text, sheet.parts[pi].inst));
                }
            }
            if let Some(s) = sheet.segs.iter().find(|s| seg_hits_rect(s, tb)) {
                warn(format!("text \"{}\" is struck through by a wire near ({}, {})", t.text, s.0 .0, s.0 .1));
            }
        }
    }

    Resolved { board: real.board.clone(), sheets, report }
}

/// Refdes / value / pin-name text for one placed part.
fn part_texts(
    texts: &mut Vec<RText>,
    owner: usize,
    inst: &super::brief::InstView,
    place: &PartPlace,
    sym: &Symbol,
) {
    let b = [sym.body[0] * G, sym.body[1] * G, sym.body[2] * G, sym.body[3] * G];
    let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
    // "U6A" for a lettered unit, "U1-PWR" for a named one.
    let refdes = match place.unit.as_deref() {
        Some(u) if u.chars().count() > 1 => format!("{}-{u}", inst.refdes),
        u => format!("{}{}", inst.refdes, u.unwrap_or("")),
    };
    let value = if sym.is_box || sym.terminals >= 3 {
        // An IC is named by its part; a value ("5V") only qualifies it.
        let part = inst.hints.get("part_no").cloned().unwrap_or_else(|| inst.entity.clone());
        if inst.value.is_empty() { part } else { format!("{part} {}", inst.value) }
    } else if !inst.value.is_empty() {
        inst.value.clone()
    } else {
        inst.hints.get("part_no").cloned().unwrap_or_default()
    };
    let mut put = |x: f64, y: f64, text: &str, anchor: Anchor, class: &'static str| {
        if !text.is_empty() {
            texts.push(RText { x, y, text: text.to_string(), size: if class == "pin" { 9.5 } else { 10.5 }, anchor, class, owner: Some(owner) });
        }
    };
    for g in &sym.glyphs {
        put(g.0[0] * G, g.0[1] * G + 3.5, &g.1, Anchor::Middle, "pin");
    }
    for pin in &sym.pins {
        if let Some((label, side)) = &pin.label {
            let (x, y) = (pin.at[0] as f64 * G, pin.at[1] as f64 * G);
            let stub = symbols::PITCH as f64 * G;
            match side {
                Side::Left => put(x + stub + 4.0, y + 3.5, label, Anchor::Start, "pin"),
                Side::Right => put(x - stub - 4.0, y + 3.5, label, Anchor::End, "pin"),
                Side::Top => put(x, y + stub + 12.0, label, Anchor::Middle, "pin"),
                Side::Bottom => put(x, y - stub - 5.0, label, Anchor::Middle, "pin"),
            }
        }
    }
    let mode = place.label.as_deref();
    if mode == Some("none") {
        return;
    }
    if sym.is_box {
        let has_top = sym.pins.iter().any(|p| matches!(p.label, Some((_, Side::Top))));
        // A body with pins on top has no free edge for its name: write it inside.
        if mode == Some("inside") || (mode.is_none() && has_top) {
            put(cx, cy - 3.0, &refdes, Anchor::Middle, "ref");
            put(cx, cy + 10.0, &value, Anchor::Middle, "val");
            return;
        }
        let below = mode == Some("below");
        let y = if below { b[3] + 14.0 } else { b[1] - 6.0 };
        put(b[0], y, &refdes, Anchor::Start, "ref");
        put(b[0] + refdes.chars().count() as f64 * 10.5 * glyph_em("ref") * 1.12 + 7.0, y, &value, Anchor::Start, "val");
        return;
    }
    if !sym.labels.is_empty() {
        // The shape says where its labels go.
        for (at, template) in &sym.labels {
            let class = if template.contains("{refdes}") { "ref" } else { "val" };
            let text = template.replace("{refdes}", &refdes).replace("{value}", &value);
            put(at[0] * G, at[1] * G, &text, Anchor::Start, class);
        }
        return;
    }
    // Discrete: lay text on a side of the body that no pin leaves from.
    let side_used = |test: &dyn Fn(f64, f64) -> bool| sym.pins.iter().any(|p| test(p.at[0] as f64 * G, p.at[1] as f64 * G));
    let (pins_above, pins_below) = (side_used(&|_, y| y < b[1]), side_used(&|_, y| y > b[3]));
    let horizontal = !(pins_above && pins_below);
    if horizontal {
        match mode {
            Some("below") => {
                put(cx, b[3] + 13.0, &refdes, Anchor::Middle, "ref");
                put(cx, b[3] + 25.0, &value, Anchor::Middle, "val");
            }
            Some("top") => {
                put(cx, b[1] - 17.0, &refdes, Anchor::Middle, "ref");
                put(cx, b[1] - 5.0, &value, Anchor::Middle, "val");
            }
            // A third leg above or below (a FET's gate): text goes opposite.
            _ if pins_above && sym.terminals >= 3 => {
                put(cx, b[3] + 13.0, &refdes, Anchor::Middle, "ref");
                put(cx, b[3] + 25.0, &value, Anchor::Middle, "val");
            }
            _ if pins_below && sym.terminals >= 3 => {
                put(cx, b[1] - 17.0, &refdes, Anchor::Middle, "ref");
                put(cx, b[1] - 5.0, &value, Anchor::Middle, "val");
            }
            _ => {
                put(cx, b[1] - 5.0, &refdes, Anchor::Middle, "ref");
                put(cx, b[3] + 13.0, &value, Anchor::Middle, "val");
            }
        }
    } else if mode == Some("left") {
        put(b[0] - 6.0, cy - 2.0, &refdes, Anchor::End, "ref");
        put(b[0] - 6.0, cy + 10.0, &value, Anchor::End, "val");
    } else {
        put(b[2] + 6.0, cy - 2.0, &refdes, Anchor::Start, "ref");
        put(b[2] + 6.0, cy + 10.0, &value, Anchor::Start, "val");
    }
}

/// Text (and, for ports, the outline) of one flag. Returns the outline.
fn flag_text(texts: &mut Vec<RText>, at: P, shown: &str, style: FlagStyle, dir: Dir) -> Vec<[f64; 2]> {
    let (x, y) = (at.0 as f64 * G, at.1 as f64 * G);
    let size = 10.5;
    let w = shown.chars().count() as f64 * size * glyph_em("net");
    let mut push = |x: f64, y: f64, anchor: Anchor, class: &'static str| {
        texts.push(RText { x, y, text: shown.to_string(), size, anchor, class, owner: None });
    };
    match style {
        FlagStyle::Gnd => Vec::new(),
        FlagStyle::Pwr => {
            match dir {
                Dir::Up => push(x, y - 5.0, Anchor::Middle, "pwr"),
                Dir::Down => push(x, y + 14.0, Anchor::Middle, "pwr"),
                Dir::Left => push(x - 5.0, y + 3.5, Anchor::End, "pwr"),
                Dir::Right => push(x + 5.0, y + 3.5, Anchor::Start, "pwr"),
            }
            Vec::new()
        }
        FlagStyle::Label => {
            match dir {
                Dir::Up => push(x, y - 4.0, Anchor::Middle, "net"),
                Dir::Down => push(x, y + 12.0, Anchor::Middle, "net"),
                Dir::Left => push(x - 4.0, y + 3.5, Anchor::End, "net"),
                Dir::Right => push(x + 4.0, y + 3.5, Anchor::Start, "net"),
            }
            Vec::new()
        }
        FlagStyle::Port => {
            let h = 7.0;
            match dir {
                Dir::Left => {
                    push(x - 9.0, y + 3.5, Anchor::End, "net");
                    vec![[x, y], [x - 6.0, y - h], [x - 14.0 - w, y - h], [x - 14.0 - w, y + h], [x - 6.0, y + h]]
                }
                _ => {
                    push(x + 9.0, y + 3.5, Anchor::Start, "net");
                    vec![[x, y], [x + 6.0, y - h], [x + 14.0 + w, y - h], [x + 14.0 + w, y + h], [x + 6.0, y + h]]
                }
            }
        }
    }
}
