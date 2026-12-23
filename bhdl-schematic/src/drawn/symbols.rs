//! Symbol geometry. The author never types a pin coordinate: a part's
//! symbol comes from the standard library, and this module says where its
//! pins land on the grid and what ink it puts down.
//!
//! Nothing is drawn from Rust tables. A discrete part's ink is a `shape`
//! written in BHDL (`bhdl-stdlib/symbols/`), named by the part's
//! `symbol <Entity> { body <shape>; }` block; an IC is a box whose pin
//! sides come from the same block. A layout may override either for one
//! drawing.
//!
//! Local frame: grid units, x right, y down.

use std::collections::{BTreeMap, HashMap};

use bhdl_common::symbol::{
    select_body, ShapeDefinition, ShapePrim, SideEntry, SymbolBody, SymbolDefinition, SymbolSide as DefSide,
};

use super::brief::InstView;
use super::layout::{PartPlace, SidePins};

/// Pin pitch and pin stub length of a box symbol.
pub const PITCH: i32 = 2;

/// The shapes shipped with the toolchain, compiled in so a board that
/// imports no symbol file still draws its discretes properly.
const BUILTIN_SHAPES: &str = include_str!("../../../bhdl-stdlib/symbols/discrete.bhdl");

/// Every `symbol` and `shape` definition a drawing can use.
#[derive(Debug, Clone, Default)]
pub struct SymbolLibrary {
    /// `symbol <Entity> { ... }` blocks, keyed by entity name.
    pub symbols: HashMap<String, SymbolDefinition>,
    /// `shape <name> { ... }` blocks, keyed by shape name.
    pub shapes: HashMap<String, ShapeDefinition>,
}

impl SymbolLibrary {
    /// The definitions a board's own source and imports supplied, over the
    /// built-in shapes.
    pub fn new(
        symbols: &HashMap<String, SymbolDefinition>,
        shapes: &HashMap<String, ShapeDefinition>,
    ) -> Result<Self, String> {
        let mut lib = Self::builtin()?;
        lib.symbols = symbols.clone();
        lib.shapes.extend(shapes.iter().map(|(k, v)| (k.clone(), v.clone())));
        Ok(lib)
    }

    /// Only the built-in shapes.
    pub fn builtin() -> Result<Self, String> {
        let shapes = bhdl_analyzer::parse_shape_library(BUILTIN_SHAPES)
            .map_err(|e| format!("built-in symbol shapes: {e}"))?;
        Ok(Self { symbols: HashMap::new(), shapes })
    }

    /// The symbol block for an entity. A specialised entity
    /// (`TPS54331_3V3`) uses its base entity's block.
    fn symbol_for(&self, entity: &str) -> Option<&SymbolDefinition> {
        self.symbols.get(entity).or_else(|| {
            self.symbols
                .values()
                .filter(|d| {
                    entity
                        .strip_prefix(d.entity_name.as_str())
                        .map(|rest| rest.starts_with('_') || rest.starts_with('<'))
                        .unwrap_or(false)
                })
                .max_by_key(|d| d.entity_name.len())
        })
    }
}

#[derive(Debug, Clone)]
pub enum Prim {
    Line([f64; 2], [f64; 2]),
    /// Open or closed polyline; `fill` paints the body colour.
    Poly { pts: Vec<[f64; 2]>, closed: bool, fill: bool },
    Circle { c: [f64; 2], r: f64, fill: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone)]
pub struct SymPin {
    /// Physical pins this drawn pin stands for (one, or several sharing a net).
    pub names: Vec<String>,
    pub at: [i32; 2],
    /// Name written inside a box body, with the side it sits on.
    pub label: Option<(String, Side)>,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub kind: String,
    pub prims: Vec<Prim>,
    pub pins: Vec<SymPin>,
    /// Body bounding box x0, y0, x1, y1 (no pin stubs).
    pub body: [f64; 4],
    pub is_box: bool,
    /// Fixed text inside the body ("+", "−").
    pub glyphs: Vec<([f64; 2], String)>,
    /// Where the shape itself puts the part's labels: text containing
    /// `{refdes}` or `{value}`.
    pub labels: Vec<([f64; 2], String)>,
    /// Pins the shape cannot be drawn without: 2 for a passive, 3 for a
    /// transistor or an amplifier.
    pub terminals: usize,
}

/// The shape a part gets when neither its entity nor the layout names one.
fn class_shape(inst: &InstView) -> &'static str {
    match inst.class.replace('-', "_").as_str() {
        "resistor" => "resistor",
        "capacitor" => "capacitor",
        "inductor" | "ferrite_bead" => "inductor",
        "led" => "led",
        "diode" => "diode",
        "tvs_diode" | "protection" => "zener",
        "varistor" => "varistor",
        "fuse" => "fuse",
        "crystal" => "crystal",
        "pushbutton" | "switch" => "push_button",
        _ if inst.pins.len() == 2 => "generic2",
        _ => "box",
    }
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64, fill: bool) -> Prim {
    Prim::Poly { pts: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], closed: true, fill }
}

/// Bind a shape's pins to an instance's pins.
///
/// `explicit` is the entity's own map (or the layout's). A shape pin that
/// it leaves out takes the instance pin of the same name. Only when the
/// part has no symbol block at all (`guess`) are the usual two-terminal
/// name pairs tried.
fn bind_pins(
    shape: &ShapeDefinition,
    inst: &InstView,
    explicit: &BTreeMap<String, String>,
    guess: bool,
) -> Result<Vec<Option<String>>, String> {
    let mut bound: Vec<Option<String>> = Vec::new();
    for sp in &shape.pins {
        let target = match explicit.get(&sp.name) {
            Some(t) if inst.pins.contains_key(t) => Some(t.clone()),
            Some(t) => {
                return Err(format!(
                    "shape \"{}\" pin {} is mapped to pin \"{t}\", which {} does not have",
                    shape.name, sp.name, inst.entity
                ))
            }
            None if inst.pins.contains_key(&sp.name) => Some(sp.name.clone()),
            None => None,
        };
        bound.push(target);
    }
    for unknown in explicit.keys().filter(|k| !shape.pins.iter().any(|sp| &sp.name == *k)) {
        return Err(format!("shape \"{}\" has no pin \"{unknown}\" to map", shape.name));
    }
    let taken = |bound: &Vec<Option<String>>, n: &str| bound.iter().flatten().any(|b| b == n);
    if guess {
        let open: Vec<usize> = (0..shape.pins.len()).filter(|&i| bound[i].is_none() && !shape.pins[i].optional).collect();
        if open.len() == 2 {
            let has = |n: &str| inst.pins.contains_key(n) && !taken(&bound, n);
            let pair = [("1", "2"), ("A", "K"), ("A", "B"), ("+", "-"), ("P", "N"), ("pos", "neg")]
                .iter()
                .find(|(a, b)| has(a) && has(b))
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .or_else(|| {
                    let free: Vec<&String> = inst.pins.keys().filter(|n| !taken(&bound, n)).collect();
                    (free.len() == 2).then(|| (free[0].clone(), free[1].clone()))
                });
            if let Some((a, b)) = pair {
                bound[open[0]] = Some(a);
                bound[open[1]] = Some(b);
            }
        }
        // One connected pin left over and one spare leg: a grounded case.
        let spare: Vec<usize> = (0..shape.pins.len()).filter(|&i| bound[i].is_none() && shape.pins[i].optional).collect();
        let left_over: Vec<&String> = inst
            .pins
            .iter()
            .filter(|(n, p)| p.net.is_some() && !taken(&bound, n))
            .map(|(n, _)| n)
            .collect();
        if spare.len() == 1 && left_over.len() == 1 {
            bound[spare[0]] = Some(left_over[0].clone());
        }
    }
    for (sp, b) in shape.pins.iter().zip(&bound) {
        if b.is_none() && !sp.optional {
            return Err(format!(
                "shape \"{}\" needs its pin {} bound, and {} has no pin of that name; map it in the part's `symbol` block ({} has pins {:?})",
                shape.name,
                sp.name,
                inst.entity,
                inst.entity,
                inst.pins.keys().collect::<Vec<_>>()
            ));
        }
    }
    Ok(bound)
}

/// A circular arc as a polyline. Degrees from +x towards +y.
fn arc_points(c: [f64; 2], r: f64, from: f64, to: f64) -> Vec<[f64; 2]> {
    let steps = ((to - from).abs() / 15.0).ceil().max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            let a = (from + (to - from) * i as f64 / steps as f64).to_radians();
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

/// Build a shape's symbol in its local frame.
fn build_shape(
    shape: &ShapeDefinition,
    inst: &InstView,
    explicit: &BTreeMap<String, String>,
    guess: bool,
) -> Result<Symbol, String> {
    let bound = bind_pins(shape, inst, explicit, guess)?;
    let mut prims = Vec::new();
    let (mut glyphs, mut labels) = (Vec::new(), Vec::new());
    // Extent of the body strokes.
    let mut ext = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut grow = |p: [f64; 2]| {
        ext = [ext[0].min(p[0]), ext[1].min(p[1]), ext[2].max(p[0]), ext[3].max(p[1])];
    };
    for prim in &shape.prims {
        match prim {
            ShapePrim::Line { pts, closed, fill } => {
                pts.iter().for_each(|p| grow(*p));
                if pts.len() == 2 && !closed {
                    prims.push(Prim::Line(pts[0], pts[1]));
                } else {
                    prims.push(Prim::Poly { pts: pts.clone(), closed: *closed, fill: *fill });
                }
            }
            ShapePrim::Rect { a, b, fill } => {
                grow(*a);
                grow(*b);
                prims.push(rect(a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1]), *fill));
            }
            ShapePrim::Circle { c, r, fill } => {
                grow([c[0] - r, c[1] - r]);
                grow([c[0] + r, c[1] + r]);
                prims.push(Prim::Circle { c: *c, r: *r, fill: *fill });
            }
            ShapePrim::Arc { c, r, from, to } => {
                let pts = arc_points(*c, *r, *from, *to);
                pts.iter().for_each(|p| grow(*p));
                prims.push(Prim::Poly { pts, closed: false, fill: false });
            }
            ShapePrim::Text { at, text } => {
                if text.contains("{refdes}") || text.contains("{value}") {
                    labels.push((*at, text.clone()));
                } else {
                    glyphs.push((*at, text.clone()));
                }
            }
        }
    }
    // Leads go down after the body so a filled outline does not hide them.
    let mut pins = Vec::new();
    for (sp, target) in shape.pins.iter().zip(bound) {
        let Some(target) = target else { continue };
        match sp.lead.len() {
            0 | 1 => {}
            2 => prims.push(Prim::Line(sp.lead[0], sp.lead[1])),
            _ => prims.push(Prim::Poly { pts: sp.lead.clone(), closed: false, fill: false }),
        }
        pins.push(SymPin { names: vec![target], at: sp.at, label: None });
    }
    let body = shape.bounds.unwrap_or_else(|| {
        if ext[0].is_finite() {
            ext
        } else {
            let (xs, ys): (Vec<f64>, Vec<f64>) = shape.pins.iter().map(|p| (p.at[0] as f64, p.at[1] as f64)).unzip();
            let lo = |v: &Vec<f64>| v.iter().cloned().fold(f64::INFINITY, f64::min);
            let hi = |v: &Vec<f64>| v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            [lo(&xs), lo(&ys), hi(&xs), hi(&ys)]
        }
    });
    Ok(Symbol {
        kind: shape.name.clone(),
        prims,
        pins,
        body,
        is_box: false,
        glyphs,
        labels,
        terminals: shape.pins.iter().filter(|p| !p.optional).count(),
    })
}

/// A `symbol` block's sides as a layout's side lists: pins the instance
/// does not have are dropped, a labelled group is set off by a gap.
fn sides_from_def(def_sides: &[DefSide], inst: &InstView, hide_unused: bool) -> SidePins {
    let mut out = SidePins::default();
    // A pin is drawn if the part has it and, when unused pins are hidden,
    // the netlist connects it.
    let shown = |name: &String| inst.pins.get(name).map(|p| !hide_unused || p.net.is_some()).unwrap_or(false);
    for side in def_sides {
        let list = match side.side {
            bhdl_common::symbol::PinSide::Left => &mut out.left,
            bhdl_common::symbol::PinSide::Right => &mut out.right,
            bhdl_common::symbol::PinSide::Top => &mut out.top,
            bhdl_common::symbol::PinSide::Bottom => &mut out.bottom,
        };
        let gap = |list: &mut Vec<String>| {
            if list.last().map(|l| !l.is_empty()).unwrap_or(false) {
                list.push(String::new());
            }
        };
        for entry in &side.entries {
            match entry {
                SideEntry::Pin { name } if shown(name) => list.push(name.clone()),
                // A run of hidden pins leaves one gap, so the pins around it
                // do not read as neighbours.
                SideEntry::Pin { name } if hide_unused && inst.pins.contains_key(name) => gap(list),
                SideEntry::Pin { .. } => {}
                SideEntry::Merged { label, pins } => {
                    let present: Vec<&str> = pins.iter().filter(|p| shown(p)).map(|p| p.as_str()).collect();
                    if !present.is_empty() {
                        list.push(format!("{label}={}", present.join(",")));
                    }
                }
                SideEntry::Group { pins, .. } => {
                    let present: Vec<&String> = pins.iter().filter(|p| shown(p)).collect();
                    if present.is_empty() {
                        continue;
                    }
                    gap(list);
                    list.extend(present.into_iter().cloned());
                    list.push(String::new());
                }
            }
        }
        while list.last().map(|l| l.is_empty()).unwrap_or(false) {
            list.pop();
        }
    }
    out
}

fn text_units(s: &str) -> f64 {
    // 10 px pin-name font ≈ 0.58 em per glyph, 10 px per unit.
    s.chars().count() as f64 * 0.58
}

/// Parse one side entry: `""` gap, `"PB5"`, `"D13=PB5"`, `"VBUS=A4,B4"`.
fn side_entry(e: &str) -> Option<(String, Vec<String>)> {
    let e = e.trim();
    if e.is_empty() {
        return None;
    }
    match e.split_once('=') {
        Some((label, pins)) => Some((label.trim().to_string(), pins.split(',').map(|p| p.trim().to_string()).collect())),
        None => Some((e.to_string(), vec![e.to_string()])),
    }
}

/// Build a box symbol. Pin sides come from the layout if it gives them,
/// else from the part's `symbol` block (`declared`); `complete` adds the
/// connected pins the block left out, inputs and power on the left.
fn build_box(inst: &InstView, place: &PartPlace, declared: Option<SidePins>, complete: bool) -> Result<Symbol, String> {
    let sides = place.pins.clone().unwrap_or_else(|| {
        let mut s = declared.unwrap_or_default();
        if complete {
            let listed: Vec<String> = [&s.left, &s.right, &s.top, &s.bottom]
                .iter()
                .flat_map(|v| v.iter())
                .filter_map(|e| side_entry(e))
                .flat_map(|(_, names)| names)
                .collect();
            for (name, pin) in &inst.pins {
                if pin.net.is_none() || listed.contains(name) {
                    continue;
                }
                if matches!(pin.dir, "in" | "power" | "ground") { s.left.push(name.clone()) } else { s.right.push(name.clone()) }
            }
        }
        s
    });
    let parse = |v: &Vec<String>| -> Vec<Option<(String, Vec<String>)>> { v.iter().map(|e| side_entry(e)).collect() };
    let (l, r, t, b) = (parse(&sides.left), parse(&sides.right), parse(&sides.top), parse(&sides.bottom));
    for (label, names) in l.iter().chain(&r).chain(&t).chain(&b).flatten() {
        for n in names {
            if !inst.pins.contains_key(n) {
                return Err(format!("pin \"{n}\" (drawn as \"{label}\") does not exist"));
            }
        }
    }
    let widest = |v: &Vec<Option<(String, Vec<String>)>>| v.iter().flatten().map(|(lab, _)| text_units(lab)).fold(0.0, f64::max);
    let rows = l.len().max(r.len()) as i32;
    let cols = t.len().max(b.len()) as i32;
    // A library box with several pins along an edge keeps a row free for
    // their names, clear of the side pins' names.
    let edge_row = |v: &Vec<Option<(String, Vec<String>)>>| if place.pins.is_none() && rows > 0 && v.iter().flatten().count() > 1 { 2 } else { 0 };
    let (pad_top, pad_bottom) = (edge_row(&t), edge_row(&b));
    let h = (rows * PITCH + 2 + pad_top + pad_bottom).max(4);
    let fit = (widest(&l) + widest(&r) + 3.0).ceil() as i32;
    // Pins along the top and bottom sit a label's width apart when the
    // sides come from the library; a layout spaces its own with `""`.
    let col_pitch = if place.pins.is_some() {
        PITCH
    } else {
        let need = (widest(&t).max(widest(&b)) + 1.0).ceil() as i32;
        (need + need % 2).max(PITCH)
    };
    let mut w = place.w.unwrap_or(fit).max((cols - 1).max(0) * col_pitch + 4).max(cols * PITCH + 2).max(6);
    if w % 2 != 0 {
        w += 1;
    }
    let (wf, hf) = (w as f64, h as f64);
    let mut prims = vec![rect(0.0, 0.0, wf, hf, true)];
    let mut pins = Vec::new();
    let mut add = |entry: &Option<(String, Vec<String>)>, at: [i32; 2], inner: [f64; 2], side: Side| {
        if let Some((label, names)) = entry {
            prims.push(Prim::Line([at[0] as f64, at[1] as f64], inner));
            pins.push(SymPin { names: names.clone(), at, label: Some((label.clone(), side)) });
        }
    };
    for (i, e) in l.iter().enumerate() {
        let y = 2 + pad_top + PITCH * i as i32;
        add(e, [-PITCH, y], [0.0, y as f64], Side::Left);
    }
    for (i, e) in r.iter().enumerate() {
        let y = 2 + pad_top + PITCH * i as i32;
        add(e, [w + PITCH, y], [wf, y as f64], Side::Right);
    }
    // Top and bottom pins are centred on the body.
    let centre = |count: usize| (w - col_pitch * (count as i32 - 1)).max(0) / 2;
    for (i, e) in t.iter().enumerate() {
        let x = centre(t.len()) + col_pitch * i as i32;
        add(e, [x, -PITCH], [x as f64, 0.0], Side::Top);
    }
    for (i, e) in b.iter().enumerate() {
        let x = centre(b.len()) + col_pitch * i as i32;
        add(e, [x, h + PITCH], [x as f64, hf], Side::Bottom);
    }
    let terminals = pins.len();
    Ok(Symbol {
        kind: "box".into(),
        prims,
        pins,
        body: [0.0, 0.0, wf, hf],
        is_box: true,
        glyphs: Vec::new(),
        labels: Vec::new(),
        terminals,
    })
}

fn xf(p: [f64; 2], rot: i32, flip: bool) -> [f64; 2] {
    let (mut x, mut y) = (p[0], if flip { -p[1] } else { p[1] });
    for _ in 0..(rot.rem_euclid(360) / 90) {
        (x, y) = (-y, x);
    }
    [x, y]
}

/// Build a part's symbol in WORLD grid coordinates.
///
/// What is drawn, in order of precedence: the layout's `symbol`; the unit
/// of the part's `symbol` block that the layout's `unit` names; the block's
/// `body` (the one whose `when` matches the instance, else the plain one);
/// a box with the block's pin sides; the shape for the part's class; a box.
/// The shapes a part is drawn with when it is not a box: one per unit of
/// its symbol, or one for the whole part. This is what the layout brief
/// tells an author (or a layout program) about where the pins will be.
pub fn shapes_of(name: &str, inst: &InstView, lib: &SymbolLibrary) -> Vec<super::brief::ShapeView> {
    if inst.pins.len() < 2 {
        return Vec::new();
    }
    let units: Vec<Option<String>> = match lib.symbol_for(&inst.entity) {
        Some(d) if !d.units.is_empty() => d.units.iter().map(|u| Some(u.label.clone())).collect(),
        _ => vec![None],
    };
    let mut out = Vec::new();
    for unit in units {
        let place = PartPlace {
            inst: name.to_string(),
            at: super::layout::Pt::Abs([0, 0]),
            rot: 0,
            flip: false,
            symbol: None,
            pins: None,
            w: None,
            map: BTreeMap::new(),
            unit: unit.clone(),
            unused: None,
            label: None,
        };
        if let Ok(sym) = build(inst, &place, [0, 0], lib) {
            if !sym.is_box {
                let pins = sym.pins.iter().flat_map(|p| p.names.iter().map(move |n| (n.clone(), p.at))).collect();
                out.push(super::brief::ShapeView { unit, pins });
            }
        }
    }
    out
}

pub fn build(inst: &InstView, place: &PartPlace, at: [i32; 2], lib: &SymbolLibrary) -> Result<Symbol, String> {
    if place.rot % 90 != 0 {
        return Err(format!("rot must be a multiple of 90, got {}", place.rot));
    }
    let def = lib.symbol_for(&inst.entity);
    let attr = |k: &str| inst.attrs.get(k).cloned();
    let known_shapes = || {
        let mut names: Vec<&str> = lib.shapes.keys().map(|k| k.as_str()).collect();
        names.sort();
        names.join(", ")
    };
    // The unit this placement draws, when the part is declared in units.
    let unit = match (def, place.symbol.as_deref(), place.unit.as_deref()) {
        (Some(d), None, Some(u)) if !d.units.is_empty() => Some(d.units.iter().find(|x| x.label == u).ok_or_else(|| {
            format!(
                "{} has no unit \"{u}\"; its units are {:?}",
                inst.entity,
                d.units.iter().map(|x| x.label.as_str()).collect::<Vec<_>>()
            )
        })?),
        (Some(d), None, None) if !d.units.is_empty() && d.bodies.is_empty() && d.sides.is_empty() => {
            return Err(format!(
                "{} is drawn in units {:?}; say which with \"unit\"",
                inst.entity,
                d.units.iter().map(|x| x.label.as_str()).collect::<Vec<_>>()
            ))
        }
        _ => None,
    };

    enum Pick<'a> {
        Shape(&'a ShapeDefinition, BTreeMap<String, String>, bool),
        Box(Option<SidePins>, bool),
    }
    let shape_named = |name: &str| -> Result<&ShapeDefinition, String> {
        lib.shapes.get(name).ok_or_else(|| format!("unknown shape \"{name}\"; known shapes: {}", known_shapes()))
    };
    let from_body = |body: &SymbolBody| -> Result<Pick, String> {
        // `rectangle` is the plain IC body.
        if body.shape == "rectangle" || body.shape == "box" {
            return Ok(Pick::Box(None, true));
        }
        let shape = lib.shapes.get(&body.shape).ok_or_else(|| {
            format!(
                "the symbol for {} names shape \"{}\", which is not defined; known shapes: {}",
                inst.entity,
                body.shape,
                known_shapes()
            )
        })?;
        let mut map: BTreeMap<String, String> = body.pin_map.iter().cloned().collect();
        map.extend(place.map.clone());
        Ok(Pick::Shape(shape, map, false))
    };
    let hide = place.unused.as_deref() == Some("hide");
    let pick = if let Some(name) = place.symbol.as_deref() {
        if name == "box" {
            Pick::Box(def.map(|d| sides_from_def(&d.sides, inst, hide)), true)
        } else {
            Pick::Shape(shape_named(name)?, place.map.clone(), true)
        }
    } else if let Some(u) = unit {
        match select_body(&u.bodies, &attr) {
            Some(body) => from_body(body)?,
            None => Pick::Box(Some(sides_from_def(&u.sides, inst, hide)), false),
        }
    } else if let Some(d) = def.filter(|d| !d.bodies.is_empty() || !d.sides.is_empty()) {
        match select_body(&d.bodies, &attr) {
            Some(body) => match from_body(body)? {
                Pick::Box(_, complete) => Pick::Box(Some(sides_from_def(&d.sides, inst, hide)), complete),
                shape => shape,
            },
            None => Pick::Box(Some(sides_from_def(&d.sides, inst, hide)), true),
        }
    } else {
        match class_shape(inst) {
            "box" => Pick::Box(None, true),
            name => Pick::Shape(shape_named(name)?, place.map.clone(), true),
        }
    };
    let (mut sym, rot, flip) = match pick {
        Pick::Box(declared, complete) => (build_box(inst, place, declared, complete)?, 0, false),
        Pick::Shape(shape, map, guess) => (build_shape(shape, inst, &map, guess)?, place.rot, place.flip),
    };
    let (ox, oy) = (at[0] as f64, at[1] as f64);
    let w = |p: [f64; 2]| {
        let q = xf(p, rot, flip);
        [q[0] + ox, q[1] + oy]
    };
    for prim in &mut sym.prims {
        match prim {
            Prim::Line(a, b) => {
                *a = w(*a);
                *b = w(*b);
            }
            Prim::Poly { pts, .. } => pts.iter_mut().for_each(|p| *p = w(*p)),
            Prim::Circle { c, .. } => *c = w(*c),
        }
    }
    for pin in &mut sym.pins {
        let q = w([pin.at[0] as f64, pin.at[1] as f64]);
        pin.at = [q[0].round() as i32, q[1].round() as i32];
    }
    for g in &mut sym.glyphs {
        g.0 = w(g.0);
    }
    // Label spots turn with the part but are not mirrored: the reference
    // stays above the value whichever way the part is flipped.
    for l in &mut sym.labels {
        let q = xf(l.0, rot, false);
        l.0 = [q[0] + ox, q[1] + oy];
    }
    let (c0, c1) = (w([sym.body[0], sym.body[1]]), w([sym.body[2], sym.body[3]]));
    sym.body = [c0[0].min(c1[0]), c0[1].min(c1[1]), c0[0].max(c1[0]), c0[1].max(c1[1])];
    Ok(sym)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_shapes_load_from_the_standard_library_file() {
        let lib = SymbolLibrary::builtin().expect("bhdl-stdlib/symbols/discrete.bhdl must parse");
        for name in ["resistor", "capacitor", "inductor", "diode", "led", "nmos", "pmos", "npn", "pnp", "opamp"] {
            let shape = lib.shapes.get(name).unwrap_or_else(|| panic!("shape {name} missing"));
            assert!(shape.pins.iter().filter(|p| !p.optional).count() >= 2, "{name}");
        }
        // The class fallback must only ever name a shape that exists.
        for class in ["resistor", "capacitor", "inductor", "ferrite_bead", "led", "diode", "tvs_diode", "varistor", "fuse", "crystal", "pushbutton"] {
            let inst = InstView {
                refdes: "X1".into(),
                class: class.into(),
                entity: "Unknown".into(),
                value: String::new(),
                parent: None,
                decouples: None,
                hints: BTreeMap::new(),
                attrs: BTreeMap::new(),
                pins: BTreeMap::new(),
                shapes: Vec::new(),
            };
            assert!(lib.shapes.contains_key(class_shape(&inst)), "class {class} names a missing shape");
        }
    }

    #[test]
    fn a_pin_off_the_grid_is_rejected() {
        let err = bhdl_analyzer::parse_shape_library("shape s { pin 1 at (0.5, 0); pin 2 at (3, 0); }").unwrap_err();
        assert!(err.contains("on the grid"), "{err}");
    }

    #[test]
    fn a_conditional_body_wins_only_when_its_attribute_matches() {
        let bodies = vec![
            SymbolBody { shape: "nmos".into(), pin_map: vec![], when: None },
            SymbolBody { shape: "pmos".into(), pin_map: vec![], when: Some(("channel".into(), "pmos".into())) },
        ];
        let pick = |v: &str| {
            let v = v.to_string();
            select_body(&bodies, &move |k: &str| (k == "channel").then(|| v.clone())).map(|b| b.shape.clone())
        };
        assert_eq!(pick("pmos").as_deref(), Some("pmos"));
        assert_eq!(pick("nmos").as_deref(), Some("nmos"));
    }
}
