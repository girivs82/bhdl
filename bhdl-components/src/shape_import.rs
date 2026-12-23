//! Importers that turn someone else's symbol drawing into a BHDL `shape`
//! (see the specification, §9.1). They are authoring aids: the result is
//! BHDL text for a person to review and commit, never something the
//! toolchain reads at build time.
//!
//! * [`kicad_symbol_to_shape`]: one unit of a symbol from a `.kicad_sym`
//!   library. KiCad works in millimetres with y up; a shape works in
//!   50 mil grid units with y down.
//! * [`svg_to_shape`]: the strokes of an SVG file, with pins named on the
//!   command line or marked in the drawing.

use bhdl_common::symbol::{ShapeDefinition, ShapePin, ShapePrim};

use crate::kicad::parser::{KiCadGraphic, KiCadPin, KiCadSymbol};

/// One grid unit (50 mil) in millimetres.
const GRID_MM: f64 = 1.27;

/// A shape, and what the importer could not carry over.
#[derive(Debug, Clone)]
pub struct Imported {
    pub shape: ShapeDefinition,
    pub notes: Vec<String>,
}

/// Make a string usable as a shape or pin name: letters, digits and `_`.
pub fn sanitize_name(raw: &str) -> String {
    let stripped = raw.trim().trim_start_matches("~{").trim_end_matches('}').trim_matches('~');
    let mut out = String::new();
    for ch in stripped.chars() {
        match ch {
            c if c.is_ascii_alphanumeric() || c == '_' => out.push(c),
            '+' => out.push('P'),
            '-' if out.is_empty() || stripped.ends_with('-') => out.push('N'),
            _ => out.push('_'),
        }
    }
    let mut out = out.trim_matches('_').to_string();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    // A name that starts with a digit must be all digits (a pin number).
    if out.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) && !out.chars().all(|c| c.is_ascii_digit()) {
        format!("P{out}")
    } else {
        out
    }
}

fn on_grid(v: f64) -> Option<i32> {
    let r = v.round();
    ((v - r).abs() < 0.02).then_some(r as i32)
}

/// The circle through three points, as centre, radius and the sweep from
/// the first to the last that passes the middle one. Degrees, y down.
fn arc_through(a: [f64; 2], m: [f64; 2], b: [f64; 2]) -> Option<([f64; 2], f64, f64, f64)> {
    let d = 2.0 * (a[0] * (m[1] - b[1]) + m[0] * (b[1] - a[1]) + b[0] * (a[1] - m[1]));
    if d.abs() < 1e-9 {
        return None;
    }
    let sq = |p: [f64; 2]| p[0] * p[0] + p[1] * p[1];
    let cx = (sq(a) * (m[1] - b[1]) + sq(m) * (b[1] - a[1]) + sq(b) * (a[1] - m[1])) / d;
    let cy = (sq(a) * (b[0] - m[0]) + sq(m) * (a[0] - b[0]) + sq(b) * (m[0] - a[0])) / d;
    let r = ((a[0] - cx).powi(2) + (a[1] - cy).powi(2)).sqrt();
    let ang = |p: [f64; 2]| (p[1] - cy).atan2(p[0] - cx).to_degrees();
    let (from, mid, mut to) = (ang(a), ang(m), ang(b));
    // Go the way round that passes the middle point.
    let forward = |x: f64| (x - from).rem_euclid(360.0);
    if forward(mid) <= forward(to) {
        to = from + forward(to);
    } else {
        to = from - (360.0 - forward(to));
    }
    Some(([cx, cy], r, from, to))
}

/// Convert one unit of a KiCad symbol.
///
/// `unit` is KiCad's unit number (1 for a single-unit part); graphics and
/// pins that KiCad shares between all units (unit 0) are included. Only
/// the normal body style is read, not the De Morgan alternative.
///
/// Pins are named by their KiCad pin name, or by number when the name is
/// blank or used twice. `rename` maps a KiCad name or number to the name
/// the shape should use.
pub fn kicad_symbol_to_shape(
    symbol: &KiCadSymbol,
    unit: i32,
    shape_name: &str,
    rename: &dyn Fn(&str) -> Option<String>,
) -> Result<Imported, String> {
    let mut notes = Vec::new();
    let mut pins: Vec<&KiCadPin> = symbol.pins.iter().collect();
    let mut graphics: Vec<&KiCadGraphic> = symbol.graphics.iter().collect();
    let mut have: Vec<i32> = symbol.units.iter().map(|u| u.unit_id).filter(|u| *u > 0).collect();
    have.sort();
    have.dedup();
    if have.is_empty() {
        have.push(1);
    }
    if !have.contains(&unit) {
        return Err(format!("symbol {} has no unit {unit}; its units are {have:?}", symbol.name));
    }
    for u in &symbol.units {
        if u.convert_id <= 1 && (u.unit_id == unit || u.unit_id == 0) {
            pins.extend(u.pins.iter());
            graphics.extend(u.graphics.iter());
        }
    }
    if pins.is_empty() {
        return Err(format!("unit {unit} of symbol {} has no pins", symbol.name));
    }
    // mm, y up  →  grid units, y down
    let pt = |x: f64, y: f64| [x / GRID_MM, -y / GRID_MM];

    let mut shape = ShapeDefinition { name: sanitize_name(shape_name), pins: Vec::new(), prims: Vec::new(), bounds: None };
    if shape.name.is_empty() {
        return Err(format!("\"{shape_name}\" leaves no usable shape name"));
    }
    for pin in &pins {
        let by_name = sanitize_name(&pin.name);
        let shared = pins.iter().filter(|p| sanitize_name(&p.name) == by_name).count() > 1;
        let natural = if by_name.is_empty() || shared { sanitize_name(&pin.number) } else { by_name };
        let name = rename(&pin.name).or_else(|| rename(&pin.number)).unwrap_or(natural);
        if name.is_empty() {
            return Err(format!("a pin of {} has neither a usable name nor a number", symbol.name));
        }
        if shape.pins.iter().any(|p| p.name == name) {
            return Err(format!("two pins of {} would both be called {name}; rename one", symbol.name));
        }
        let at = pt(pin.x, pin.y);
        let (Some(ax), Some(ay)) = (on_grid(at[0]), on_grid(at[1])) else {
            return Err(format!(
                "pin {name} of {} is at ({:.3}, {:.3}) mm, which is not on the 50 mil grid",
                symbol.name, pin.x, pin.y
            ));
        };
        // KiCad's angle is the direction the pin runs from its connection
        // point towards the body, y up.
        let a = (pin.orientation as f64).to_radians();
        let inner = pt(pin.x + pin.length * a.cos(), pin.y + pin.length * a.sin());
        let lead = if pin.length > 0.0 { vec![[ax as f64, ay as f64], inner] } else { Vec::new() };
        shape.pins.push(ShapePin { name, at: [ax, ay], lead, optional: false });
    }
    for g in graphics {
        match g {
            KiCadGraphic::Rectangle { start_x, start_y, end_x, end_y, fill_type, .. } => {
                shape.prims.push(ShapePrim::Rect { a: pt(*start_x, *start_y), b: pt(*end_x, *end_y), fill: fill_type != "none" });
            }
            KiCadGraphic::Circle { center_x, center_y, radius, fill_type, .. } => {
                shape.prims.push(ShapePrim::Circle { c: pt(*center_x, *center_y), r: radius / GRID_MM, fill: fill_type != "none" });
            }
            KiCadGraphic::Arc { start_x, start_y, mid_x, mid_y, end_x, end_y, .. } => {
                let (a, m, b) = (pt(*start_x, *start_y), pt(*mid_x, *mid_y), pt(*end_x, *end_y));
                match arc_through(a, m, b) {
                    Some((c, r, from, to)) => shape.prims.push(ShapePrim::Arc { c, r, from, to }),
                    None => shape.prims.push(ShapePrim::Line { pts: vec![a, m, b], closed: false, fill: false }),
                }
            }
            KiCadGraphic::Polyline { points, .. } => {
                let mut pts: Vec<[f64; 2]> = points.iter().map(|(x, y)| pt(*x, *y)).collect();
                let closed = pts.len() > 3 && pts.first() == pts.last();
                if closed {
                    pts.pop();
                }
                if pts.len() >= 2 {
                    shape.prims.push(ShapePrim::Line { pts, closed, fill: false });
                }
            }
            KiCadGraphic::Text { text, x, y, effects, .. } => {
                if !effects.hide && !text.trim().is_empty() && text.trim() != "~" {
                    shape.prims.push(ShapePrim::Text { at: pt(*x, *y), text: text.clone() });
                }
            }
        }
    }
    if symbol.units.iter().any(|u| u.convert_id > 1) {
        notes.push("the alternative (De Morgan) body style was not imported".to_string());
    }
    if shape.prims.iter().any(|p| matches!(p, ShapePrim::Line { closed: true, .. })) {
        notes.push("closed outlines come in unfilled; add `fill` where the body should be painted".to_string());
    }
    Ok(Imported { shape, notes })
}

/// Options for [`svg_to_shape`].
#[derive(Debug, Clone)]
pub struct SvgOptions {
    pub name: String,
    /// SVG user units per grid unit.
    pub scale: f64,
    /// Pins as (name, x, y) in SVG user units. Added to any pin marked in
    /// the drawing by an element whose id is `pin-<name>`.
    pub pins: Vec<(String, f64, f64)>,
    /// The SVG point that becomes the shape's origin. Default: the middle
    /// of the pins.
    pub origin: Option<[f64; 2]>,
}

fn svg_numbers(s: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<f64>| {
        if let Ok(v) = cur.parse::<f64>() {
            out.push(v);
        }
        cur.clear();
    };
    for ch in s.chars() {
        match ch {
            '0'..='9' | '.' | 'e' | 'E' => cur.push(ch),
            '-' | '+' if cur.is_empty() || cur.ends_with('e') || cur.ends_with('E') => cur.push(ch),
            '-' | '+' => {
                flush(&mut cur, &mut out);
                cur.push(ch);
            }
            _ => flush(&mut cur, &mut out),
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// The sub-paths of an SVG path, curves flattened. Each is (points, closed).
fn svg_path(d: &str) -> Result<Vec<(Vec<[f64; 2]>, bool)>, String> {
    let mut subpaths: Vec<(Vec<[f64; 2]>, bool)> = Vec::new();
    let mut cur = [0.0, 0.0];
    let mut start = cur;
    let mut i = 0;
    let bytes: Vec<char> = d.chars().collect();
    while i < bytes.len() {
        let cmd = bytes[i];
        if !cmd.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && !(bytes[j].is_ascii_alphabetic() && bytes[j] != 'e' && bytes[j] != 'E') {
            j += 1;
        }
        let args = svg_numbers(&bytes[i + 1..j].iter().collect::<String>());
        i = j;
        let rel = cmd.is_ascii_lowercase();
        let need = match cmd.to_ascii_uppercase() {
            'M' | 'L' => 2,
            'H' | 'V' => 1,
            'C' => 6,
            'Q' => 4,
            'Z' => 0,
            other => return Err(format!("path command {other} is not supported; convert arcs and smooth curves to plain curves or lines first")),
        };
        if need == 0 {
            if let Some(last) = subpaths.last_mut() {
                last.1 = true;
            }
            cur = start;
            continue;
        }
        if args.len() % need != 0 || args.is_empty() {
            return Err(format!("path command {cmd} has {} numbers, expected a multiple of {need}", args.len()));
        }
        for (k, c) in args.chunks(need).enumerate() {
            let abs = |x: f64, y: f64| if rel { [cur[0] + x, cur[1] + y] } else { [x, y] };
            match cmd.to_ascii_uppercase() {
                'M' if k == 0 => {
                    cur = abs(c[0], c[1]);
                    start = cur;
                    subpaths.push((vec![cur], false));
                }
                'M' | 'L' => {
                    cur = abs(c[0], c[1]);
                    subpaths.last_mut().ok_or("path does not start with M")?.0.push(cur);
                }
                'H' => {
                    cur = [if rel { cur[0] + c[0] } else { c[0] }, cur[1]];
                    subpaths.last_mut().ok_or("path does not start with M")?.0.push(cur);
                }
                'V' => {
                    cur = [cur[0], if rel { cur[1] + c[0] } else { c[0] }];
                    subpaths.last_mut().ok_or("path does not start with M")?.0.push(cur);
                }
                'C' | 'Q' => {
                    let p0 = cur;
                    let (p1, p2, p3) = if cmd.to_ascii_uppercase() == 'C' {
                        (abs(c[0], c[1]), abs(c[2], c[3]), abs(c[4], c[5]))
                    } else {
                        // A quadratic curve as the cubic with the same shape.
                        let (q, e) = (abs(c[0], c[1]), abs(c[2], c[3]));
                        let third = |a: [f64; 2], b: [f64; 2]| [a[0] + (b[0] - a[0]) * 2.0 / 3.0, a[1] + (b[1] - a[1]) * 2.0 / 3.0];
                        (third(p0, q), third(e, q), e)
                    };
                    let path = &mut subpaths.last_mut().ok_or("path does not start with M")?.0;
                    for s in 1..=8 {
                        let t = s as f64 / 8.0;
                        let u = 1.0 - t;
                        let f = |a: f64, b: f64, cc: f64, d: f64| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * cc + t * t * t * d;
                        path.push([f(p0[0], p1[0], p2[0], p3[0]), f(p0[1], p1[1], p2[1], p3[1])]);
                    }
                    cur = p3;
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(subpaths)
}

/// Convert the strokes of an SVG drawing.
///
/// Reads `line`, `polyline`, `polygon`, `rect`, `circle`, `path` and
/// `text`. Transforms are not applied, so flatten them in the drawing
/// program first. An element whose id is `pin-<name>` marks a pin at its
/// centre (or first point) and is not drawn.
pub fn svg_to_shape(svg: &str, opts: &SvgOptions) -> Result<Imported, String> {
    use xml::reader::{EventReader, XmlEvent};

    if opts.scale <= 0.0 {
        return Err("scale must be positive".to_string());
    }
    let mut notes = Vec::new();
    let mut pins: Vec<(String, f64, f64)> = opts.pins.clone();
    // Strokes in SVG coordinates until the origin is known.
    let mut prims: Vec<ShapePrim> = Vec::new();
    let mut text_at: Option<[f64; 2]> = None;
    for event in EventReader::from_str(svg) {
        let event = event.map_err(|e| format!("not well-formed SVG: {e}"))?;
        match event {
            XmlEvent::StartElement { name, attributes, .. } => {
                let attr = |k: &str| attributes.iter().find(|a| a.name.local_name == k).map(|a| a.value.clone());
                let num = |k: &str| attr(k).and_then(|v| svg_numbers(&v).first().copied()).unwrap_or(0.0);
                if attr("transform").is_some() {
                    return Err(format!(
                        "<{}> has a transform; flatten transforms in the drawing program first",
                        name.local_name
                    ));
                }
                let style = attr("style").unwrap_or_default();
                let fill = match attr("fill") {
                    Some(f) => f != "none",
                    None => style.contains("fill:") && !style.contains("fill:none"),
                };
                let pin_name = attr("id").and_then(|id| id.strip_prefix("pin-").map(sanitize_name));
                let mut pin_here = |x: f64, y: f64| -> bool {
                    match &pin_name {
                        Some(n) => {
                            pins.push((n.clone(), x, y));
                            true
                        }
                        None => false,
                    }
                };
                match name.local_name.as_str() {
                    "line" => {
                        let (a, b) = ([num("x1"), num("y1")], [num("x2"), num("y2")]);
                        if !pin_here(a[0], a[1]) {
                            prims.push(ShapePrim::Line { pts: vec![a, b], closed: false, fill: false });
                        }
                    }
                    "polyline" | "polygon" => {
                        let n = svg_numbers(&attr("points").unwrap_or_default());
                        let pts: Vec<[f64; 2]> = n.chunks_exact(2).map(|c| [c[0], c[1]]).collect();
                        if pts.len() >= 2 && !pin_here(pts[0][0], pts[0][1]) {
                            let closed = name.local_name == "polygon";
                            prims.push(ShapePrim::Line { pts, closed, fill: closed && fill });
                        }
                    }
                    "rect" => {
                        let (x, y, w, h) = (num("x"), num("y"), num("width"), num("height"));
                        if !pin_here(x + w / 2.0, y + h / 2.0) {
                            prims.push(ShapePrim::Rect { a: [x, y], b: [x + w, y + h], fill });
                        }
                    }
                    "circle" => {
                        let c = [num("cx"), num("cy")];
                        if !pin_here(c[0], c[1]) {
                            prims.push(ShapePrim::Circle { c, r: num("r"), fill });
                        }
                    }
                    "path" => {
                        let subpaths = svg_path(&attr("d").unwrap_or_default())?;
                        let first = subpaths.first().and_then(|s| s.0.first().copied());
                        if let Some(p) = first {
                            if !pin_here(p[0], p[1]) {
                                for (pts, closed) in subpaths {
                                    if pts.len() >= 2 {
                                        prims.push(ShapePrim::Line { pts, closed, fill: closed && fill });
                                    }
                                }
                            }
                        }
                    }
                    "text" => text_at = Some([num("x"), num("y")]),
                    "ellipse" | "image" | "use" => {
                        notes.push(format!("<{}> was skipped: not supported", name.local_name));
                    }
                    _ => {}
                }
            }
            XmlEvent::Characters(text) => {
                if let Some(at) = text_at.take() {
                    if !text.trim().is_empty() {
                        prims.push(ShapePrim::Text { at, text: text.trim().to_string() });
                    }
                }
            }
            XmlEvent::EndElement { .. } => text_at = None,
            _ => {}
        }
    }
    if pins.is_empty() {
        return Err("no pins: give --pin NAME@x,y, or mark them in the drawing with id=\"pin-NAME\"".to_string());
    }
    let origin = opts.origin.unwrap_or_else(|| {
        let (xs, ys): (Vec<f64>, Vec<f64>) = pins.iter().map(|p| (p.1, p.2)).unzip();
        let mid = |v: &Vec<f64>| (v.iter().cloned().fold(f64::INFINITY, f64::min) + v.iter().cloned().fold(f64::NEG_INFINITY, f64::max)) / 2.0;
        let centre = [mid(&xs), mid(&ys)];
        // The middle of the pins, unless that leaves them off the grid.
        let fits = |o: [f64; 2]| pins.iter().all(|p| on_grid((p.1 - o[0]) / opts.scale).is_some() && on_grid((p.2 - o[1]) / opts.scale).is_some());
        if fits(centre) { centre } else { [pins[0].1, pins[0].2] }
    });
    let to = |p: [f64; 2]| [(p[0] - origin[0]) / opts.scale, (p[1] - origin[1]) / opts.scale];

    let mut shape = ShapeDefinition { name: sanitize_name(&opts.name), pins: Vec::new(), prims: Vec::new(), bounds: None };
    if shape.name.is_empty() {
        return Err(format!("\"{}\" leaves no usable shape name", opts.name));
    }
    for (name, x, y) in &pins {
        let at = to([*x, *y]);
        let (Some(ax), Some(ay)) = (on_grid(at[0]), on_grid(at[1])) else {
            return Err(format!(
                "pin {name} lands at ({:.2}, {:.2}) grid units, off the grid; move it, or change --scale or --origin",
                at[0], at[1]
            ));
        };
        if shape.pins.iter().any(|p| &p.name == name) {
            return Err(format!("pin {name} is given twice"));
        }
        shape.pins.push(ShapePin { name: name.clone(), at: [ax, ay], lead: Vec::new(), optional: false });
    }
    for prim in prims {
        shape.prims.push(match prim {
            ShapePrim::Line { pts, closed, fill } => ShapePrim::Line { pts: pts.into_iter().map(to).collect(), closed, fill },
            ShapePrim::Rect { a, b, fill } => ShapePrim::Rect { a: to(a), b: to(b), fill },
            ShapePrim::Circle { c, r, fill } => ShapePrim::Circle { c: to(c), r: r / opts.scale, fill },
            ShapePrim::Arc { c, r, from, to: end } => ShapePrim::Arc { c: to(c), r: r / opts.scale, from, to: end },
            ShapePrim::Text { at, text } => ShapePrim::Text { at: to(at), text },
        });
    }
    if shape.prims.is_empty() {
        return Err("the drawing has no strokes this importer can read".to_string());
    }
    notes.push("an SVG has no pin leads: the strokes that reach the pins are part of the body".to_string());
    Ok(Imported { shape, notes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kicad::parser::KiCadSymbolParser;

    fn sample() -> Vec<KiCadSymbol> {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/sample_data/basic_components.kicad_sym")).unwrap();
        KiCadSymbolParser::new().parse_symbol_library(&text).unwrap()
    }

    #[test]
    fn kicad_resistor_becomes_a_two_pin_shape_on_the_grid() {
        let lib = sample();
        let r = lib.iter().find(|s| s.name == "R").expect("sample library has R");
        let got = kicad_symbol_to_shape(r, 1, "kicad_r", &|_| None).unwrap();
        let s = got.shape;
        assert_eq!(s.pins.len(), 2);
        // KiCad draws it upright with y up: pin 1 at (0, 3.81 mm) is three
        // units ABOVE the origin, which is negative y on paper.
        let p1 = s.pins.iter().find(|p| p.name == "1").unwrap();
        assert_eq!(p1.at, [0, -3]);
        assert_eq!(p1.lead.last().copied().map(|p| [p[0].round(), p[1].round()]), Some([0.0, -2.0]));
        assert!(s.prims.iter().any(|p| matches!(p, ShapePrim::Rect { .. })));
        // Turned a quarter turn anticlockwise it matches the stdlib
        // convention: pin 1 on the left.
        let flat = s.rotated(270);
        assert_eq!(flat.pins.iter().find(|p| p.name == "1").unwrap().at, [-3, 0]);
        assert_eq!(flat.pins.iter().find(|p| p.name == "2").unwrap().at, [3, 0]);
    }

    #[test]
    fn kicad_unit_that_does_not_exist_is_an_error() {
        let lib = sample();
        let r = lib.iter().find(|s| s.name == "R").unwrap();
        let err = kicad_symbol_to_shape(r, 7, "r", &|_| None).unwrap_err();
        assert!(err.contains("no unit 7"), "{err}");
    }

    #[test]
    fn svg_strokes_and_marked_pins_become_a_shape() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 60 20">
            <circle id="pin-1" cx="0" cy="10" r="1"/>
            <circle id="pin-2" cx="60" cy="10" r="1"/>
            <path d="M0 10 H14 M46 10 h14"/>
            <rect x="14" y="4" width="32" height="12" fill="#fff"/>
            <path d="M20 16 Q30 0 40 16 Z" fill="none"/>
        </svg>"##;
        let opts = SvgOptions { name: "my part".into(), scale: 10.0, pins: vec![], origin: None };
        let s = svg_to_shape(svg, &opts).unwrap().shape;
        assert_eq!(s.name, "my_part");
        assert_eq!(s.pins.iter().map(|p| (p.name.as_str(), p.at)).collect::<Vec<_>>(), vec![("1", [-3, 0]), ("2", [3, 0])]);
        assert!(s.prims.iter().any(|p| matches!(p, ShapePrim::Rect { a, b, fill: true } if *a == [-1.6, -0.6] && *b == [1.6, 0.6])));
        // The curve is flattened into a closed outline.
        assert!(s.prims.iter().any(|p| matches!(p, ShapePrim::Line { pts, closed: true, .. } if pts.len() == 9)));
    }

    #[test]
    fn svg_pin_off_the_grid_or_a_transform_is_refused() {
        let off = r#"<svg><line x1="0" y1="0" x2="25" y2="0"/></svg>"#;
        let opts = SvgOptions { name: "s".into(), scale: 10.0, pins: vec![("1".into(), 0.0, 0.0), ("2".into(), 25.0, 0.0)], origin: None };
        assert!(svg_to_shape(off, &opts).unwrap_err().contains("off the grid"));
        let turned = r#"<svg><g transform="rotate(90)"><line x1="0" y1="0" x2="20" y2="0"/></g></svg>"#;
        let opts = SvgOptions { name: "s".into(), scale: 10.0, pins: vec![("1".into(), 0.0, 0.0)], origin: None };
        assert!(svg_to_shape(turned, &opts).unwrap_err().contains("transform"));
    }

    #[test]
    fn an_arc_through_three_points_passes_the_middle_one() {
        // Upper half circle on paper (y down): from the left, over the top, to the right.
        let (c, r, from, to) = arc_through([-1.0, 0.0], [0.0, -1.0], [1.0, 0.0]).unwrap();
        assert!(c[0].abs() < 1e-9 && c[1].abs() < 1e-9 && (r - 1.0).abs() < 1e-9);
        let mid = ((from + to) / 2.0).to_radians();
        assert!((mid.cos()).abs() < 1e-6 && (mid.sin() + 1.0).abs() < 1e-6, "from {from} to {to}");
    }
}
