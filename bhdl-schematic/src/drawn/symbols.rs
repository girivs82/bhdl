//! Symbol geometry. The author never types a pin coordinate: a symbol is
//! chosen from the part's class (or named in the layout), and this module
//! says where its pins land on the grid and what ink it puts down.
//!
//! Local frame: grid units, x right, y down. Two-pin symbols lie
//! horizontally with the first pin at (−3, 0) and the second at (3, 0).

use super::brief::InstView;
use super::layout::PartPlace;

/// Half-length of a two-pin symbol (pin to centre), grid units.
pub const HALF: f64 = 3.0;
/// Pin pitch and pin stub length of a box symbol.
pub const PITCH: i32 = 2;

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
    /// Extra glyphs inside the body ("+", "−").
    pub glyphs: Vec<([f64; 2], String)>,
}

/// Which symbol a part gets when the layout does not say.
pub fn default_kind(inst: &InstView) -> String {
    let class = inst.class.as_str();
    let entity = inst.entity.as_str();
    let n = inst.pins.len();
    let k = match class {
        "resistor" => "resistor",
        "capacitor" => "capacitor",
        "inductor" | "ferrite_bead" => "inductor",
        "led" => "led",
        "diode" => "diode",
        "tvs_diode" | "protection" => "zener",
        "varistor" => "varistor",
        "fuse" => "fuse",
        "crystal" => "crystal",
        "pushbutton" | "switch" => "switch",
        "mosfet" => {
            if inst.hints.get("channel").map(|c| c.contains('p')).unwrap_or(false) { "pmos" } else { "nmos" }
        }
        _ => {
            if entity == "LED" {
                "led"
            } else if entity.contains("Diode") {
                "diode"
            } else if n == 2 {
                "generic2"
            } else {
                "box"
            }
        }
    };
    k.to_string()
}

fn two_pin_order(inst: &InstView) -> Result<(String, String, Option<String>), String> {
    let names: Vec<&String> = inst.pins.keys().collect();
    let has = |n: &str| inst.pins.contains_key(n);
    let pair = [("1", "2"), ("A", "K"), ("A", "B"), ("+", "-"), ("P", "N")]
        .iter()
        .find(|(a, b)| has(a) && has(b))
        .map(|(a, b)| (a.to_string(), b.to_string()));
    let (a, b) = match pair {
        Some(p) => p,
        None if names.len() == 2 => (names[0].clone(), names[1].clone()),
        None => return Err(format!("no two-pin symbol fits pins {names:?}")),
    };
    let rest: Vec<&&String> = names.iter().filter(|n| ***n != a && ***n != b).collect();
    let connected_rest: Vec<String> = rest
        .iter()
        .filter(|n| inst.pins[n.as_str()].net.is_some())
        .map(|n| n.to_string())
        .collect();
    match connected_rest.len() {
        0 => Ok((a, b, None)),
        1 => Ok((a, b, Some(connected_rest[0].clone()))),
        _ => Err(format!("two-pin symbol cannot carry pins {connected_rest:?}; use symbol \"box\"")),
    }
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64, fill: bool) -> Prim {
    Prim::Poly { pts: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], closed: true, fill }
}

fn leads(inner: f64) -> Vec<Prim> {
    vec![Prim::Line([-HALF, 0.0], [-inner, 0.0]), Prim::Line([inner, 0.0], [HALF, 0.0])]
}

fn two_pin_prims(kind: &str) -> Option<(Vec<Prim>, [f64; 4])> {
    let mut p;
    let body;
    match kind {
        "resistor" | "generic2" => {
            p = leads(1.6);
            p.push(rect(-1.6, -0.6, 1.6, 0.6, true));
            body = [-1.6, -0.6, 1.6, 0.6];
        }
        "varistor" => {
            p = leads(1.6);
            p.push(rect(-1.6, -0.6, 1.6, 0.6, true));
            p.push(Prim::Poly { pts: vec![[-2.0, 1.1], [-1.4, 1.1], [1.4, -1.1]], closed: false, fill: false });
            body = [-1.6, -1.1, 1.6, 1.1];
        }
        "fuse" => {
            p = vec![Prim::Line([-HALF, 0.0], [HALF, 0.0])];
            p.insert(0, rect(-1.5, -0.55, 1.5, 0.55, true));
            body = [-1.5, -0.55, 1.5, 0.55];
        }
        "capacitor" => {
            p = leads(0.3);
            p.push(Prim::Line([-0.3, -1.1], [-0.3, 1.1]));
            p.push(Prim::Line([0.3, -1.1], [0.3, 1.1]));
            body = [-0.3, -1.1, 0.3, 1.1];
        }
        "capacitor_polarized" => {
            p = leads(0.3);
            p.push(Prim::Line([-0.3, -1.1], [-0.3, 1.1]));
            p.push(Prim::Poly {
                pts: vec![[0.65, -1.1], [0.4, -0.6], [0.3, 0.0], [0.4, 0.6], [0.65, 1.1]],
                closed: false,
                fill: false,
            });
            p.push(Prim::Line([-1.3, -0.8], [-0.7, -0.8]));
            p.push(Prim::Line([-1.0, -1.1], [-1.0, -0.5]));
            body = [-0.3, -1.1, 0.65, 1.1];
        }
        "inductor" => {
            p = leads(1.6);
            for h in 0..4 {
                let cx = -1.2 + 0.8 * h as f64;
                let pts = (0..=8)
                    .map(|i| {
                        let a = std::f64::consts::PI * (1.0 - i as f64 / 8.0);
                        [cx + 0.4 * a.cos(), -0.55 * a.sin()]
                    })
                    .collect();
                p.push(Prim::Poly { pts, closed: false, fill: false });
            }
            body = [-1.6, -0.6, 1.6, 0.2];
        }
        "diode" | "led" | "zener" | "schottky" => {
            p = leads(0.8);
            p.push(Prim::Poly { pts: vec![[-0.8, -0.8], [-0.8, 0.8], [0.8, 0.0]], closed: true, fill: true });
            p.push(Prim::Line([0.8, -0.8], [0.8, 0.8]));
            match kind {
                "zener" => {
                    p.push(Prim::Line([0.8, -0.8], [0.45, -1.0]));
                    p.push(Prim::Line([0.8, 0.8], [1.15, 1.0]));
                }
                "schottky" => {
                    p.push(Prim::Poly { pts: vec![[0.8, -0.8], [0.45, -0.8], [0.45, -0.55]], closed: false, fill: false });
                    p.push(Prim::Poly { pts: vec![[0.8, 0.8], [1.15, 0.8], [1.15, 0.55]], closed: false, fill: false });
                }
                "led" => {
                    for dx in [-0.5, 0.25] {
                        let (a, b) = ([dx, -1.0], [dx + 0.6, -1.75]);
                        p.push(Prim::Line(a, b));
                        p.push(Prim::Poly {
                            pts: vec![[b[0] - 0.32, b[1] + 0.08], b, [b[0] - 0.06, b[1] + 0.34]],
                            closed: false,
                            fill: false,
                        });
                    }
                }
                _ => {}
            }
            body = [-0.8, if kind == "led" { -1.75 } else { -0.8 }, 0.8, 0.8];
        }
        "crystal" => {
            p = leads(0.9);
            p.push(Prim::Line([-0.9, -0.9], [-0.9, 0.9]));
            p.push(Prim::Line([0.9, -0.9], [0.9, 0.9]));
            p.push(rect(-0.45, -1.15, 0.45, 1.15, true));
            body = [-0.9, -1.15, 0.9, 1.15];
        }
        "switch" => {
            p = leads(1.0);
            p.push(Prim::Circle { c: [-1.0, 0.0], r: 0.22, fill: true });
            p.push(Prim::Circle { c: [1.0, 0.0], r: 0.22, fill: true });
            p.push(Prim::Line([-1.15, -0.75], [1.15, -0.75]));
            p.push(Prim::Line([0.0, -0.75], [0.0, -1.5]));
            p.push(Prim::Line([-0.45, -1.5], [0.45, -1.5]));
            body = [-1.2, -1.5, 1.2, 0.25];
        }
        _ => return None,
    }
    Some((p, body))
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

fn build_box(inst: &InstView, place: &PartPlace) -> Result<Symbol, String> {
    let sides = place.pins.clone().unwrap_or_else(|| {
        // No arrangement given: inputs/power left, the rest right, in name order.
        let mut s = super::layout::SidePins::default();
        for (name, pin) in &inst.pins {
            if pin.net.is_none() {
                continue;
            }
            if matches!(pin.dir, "in" | "power" | "ground") { s.left.push(name.clone()) } else { s.right.push(name.clone()) }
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
    let h = (rows * PITCH + 2).max(4);
    let fit = (widest(&l) + widest(&r) + 3.0).ceil() as i32;
    let mut w = place.w.unwrap_or(fit).max(cols * PITCH + 2).max(6);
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
        let y = 2 + PITCH * i as i32;
        add(e, [-PITCH, y], [0.0, y as f64], Side::Left);
    }
    for (i, e) in r.iter().enumerate() {
        let y = 2 + PITCH * i as i32;
        add(e, [w + PITCH, y], [wf, y as f64], Side::Right);
    }
    // Top and bottom pins are centred on the body.
    let centre = |count: usize| (w - PITCH * (count as i32 - 1)).max(0) / 2;
    for (i, e) in t.iter().enumerate() {
        let x = centre(t.len()) + PITCH * i as i32;
        add(e, [x, -PITCH], [x as f64, 0.0], Side::Top);
    }
    for (i, e) in b.iter().enumerate() {
        let x = centre(b.len()) + PITCH * i as i32;
        add(e, [x, h + PITCH], [x as f64, hf], Side::Bottom);
    }
    Ok(Symbol { kind: "box".into(), prims, pins, body: [0.0, 0.0, wf, hf], is_box: true, glyphs: Vec::new() })
}

fn build_opamp(inst: &InstView, place: &PartPlace) -> Result<Symbol, String> {
    let role = |r: &str| -> Result<Option<String>, String> {
        match place.map.get(r) {
            None => Ok(None),
            Some(p) if inst.pins.contains_key(p) => Ok(Some(p.clone())),
            Some(p) => Err(format!("op-amp role \"{r}\" names pin \"{p}\", which does not exist")),
        }
    };
    let need = |r: &str| role(r)?.ok_or_else(|| format!("op-amp symbol needs map[\"{r}\"]"));
    let (plus, minus, out) = (need("+")?, need("-")?, need("out")?);
    // Inverting input on top by default; `flip` puts the non-inverting one there.
    let (top, bot, gtop, gbot) = if place.flip { (plus, minus, "+", "−") } else { (minus, plus, "−", "+") };
    let mut prims = vec![
        Prim::Poly { pts: vec![[2.0, -4.0], [2.0, 4.0], [10.0, 0.0]], closed: true, fill: true },
        Prim::Line([0.0, -2.0], [2.0, -2.0]),
        Prim::Line([0.0, 2.0], [2.0, 2.0]),
        Prim::Line([10.0, 0.0], [12.0, 0.0]),
    ];
    let mut pins = vec![
        SymPin { names: vec![top], at: [0, -2], label: None },
        SymPin { names: vec![bot], at: [0, 2], label: None },
        SymPin { names: vec![out], at: [12, 0], label: None },
    ];
    if let Some(vp) = role("v+")? {
        prims.push(Prim::Line([6.0, -2.0], [6.0, -4.0]));
        pins.push(SymPin { names: vec![vp], at: [6, -4], label: None });
    }
    if let Some(vn) = role("v-")? {
        prims.push(Prim::Line([6.0, 2.0], [6.0, 4.0]));
        pins.push(SymPin { names: vec![vn], at: [6, 4], label: None });
    }
    Ok(Symbol {
        kind: "opamp".into(),
        prims,
        pins,
        body: [2.0, -4.0, 10.0, 4.0],
        is_box: false,
        glyphs: vec![([3.2, -2.0], gtop.into()), ([3.2, 2.0], gbot.into())],
    })
}

fn build_mosfet(inst: &InstView, p_channel: bool) -> Result<Symbol, String> {
    for n in ["G", "D", "S"] {
        if !inst.pins.contains_key(n) {
            return Err(format!("FET symbol needs a pin named \"{n}\""));
        }
    }
    // Gate left, drain up, source down. Arrow on the source leg: into the
    // channel for N, out of it for P.
    let tip = if p_channel { [-0.3, 1.2] } else { [-1.5, 1.2] };
    let back = if p_channel { -0.95 } else { -0.85 };
    let prims = vec![
        Prim::Circle { c: [-0.8, 0.0], r: 2.3, fill: true },
        Prim::Line([-4.0, 0.0], [-2.1, 0.0]),
        Prim::Line([-2.1, -1.4], [-2.1, 1.4]),
        Prim::Line([-1.5, -1.8], [-1.5, 1.8]),
        Prim::Poly { pts: vec![[-1.5, -1.2], [0.0, -1.2], [0.0, -4.0]], closed: false, fill: false },
        Prim::Poly { pts: vec![[-1.5, 1.2], [0.0, 1.2], [0.0, 4.0]], closed: false, fill: false },
        Prim::Poly { pts: vec![[back, 0.85], tip, [back, 1.55]], closed: false, fill: false },
    ];
    let pin = |n: &str, at| SymPin { names: vec![n.to_string()], at, label: None };
    Ok(Symbol {
        kind: if p_channel { "pmos" } else { "nmos" }.into(),
        prims,
        pins: vec![pin("G", [-4, 0]), pin("D", [0, -4]), pin("S", [0, 4])],
        body: [-3.1, -2.3, 1.5, 2.3],
        is_box: false,
        glyphs: Vec::new(),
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
pub fn build(inst: &InstView, place: &PartPlace, at: [i32; 2]) -> Result<Symbol, String> {
    if place.rot % 90 != 0 {
        return Err(format!("rot must be a multiple of 90, got {}", place.rot));
    }
    let kind = place.symbol.clone().unwrap_or_else(|| default_kind(inst));
    let (mut sym, rot, flip) = match kind.as_str() {
        "box" => (build_box(inst, place)?, 0, false),
        "opamp" => (build_opamp(inst, place)?, 0, false),
        "nmos" => (build_mosfet(inst, false)?, place.rot, place.flip),
        "pmos" => (build_mosfet(inst, true)?, place.rot, place.flip),
        k => {
            let (prims, body) = two_pin_prims(k).ok_or_else(|| format!("unknown symbol \"{k}\""))?;
            let (a, b, third) = two_pin_order(inst)?;
            let mut pins = vec![
                SymPin { names: vec![a], at: [-3, 0], label: None },
                SymPin { names: vec![b], at: [3, 0], label: None },
            ];
            let mut prims = prims;
            if let Some(t) = third {
                // A grounded case / shield: a third leg straight down.
                prims.push(Prim::Line([0.0, body[3]], [0.0, 3.0]));
                pins.push(SymPin { names: vec![t], at: [0, 3], label: None });
            }
            (Symbol { kind: k.to_string(), prims, pins, body, is_box: false, glyphs: Vec::new() }, place.rot, place.flip)
        }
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
    let (c0, c1) = (w([sym.body[0], sym.body[1]]), w([sym.body[2], sym.body[3]]));
    sym.body = [c0[0].min(c1[0]), c0[1].min(c1[1]), c0[0].max(c1[0]), c0[1].max(c1[1])];
    Ok(sym)
}
