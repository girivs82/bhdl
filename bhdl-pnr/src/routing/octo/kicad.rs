//! Reading and writing KiCad board files (.kicad_pcb) and project rules (.kicad_pro).

use super::board::*;
use super::geom::*;
use super::sexpr::{self, Sx};
use std::collections::HashMap;
use std::path::Path;

fn pt_of(node: &Sx) -> Pt {
    Pt::from_mm(node.arg_f64(0).unwrap_or(0.0), node.arg_f64(1).unwrap_or(0.0))
}

fn child_pt(node: &Sx, key: &str) -> Option<Pt> {
    node.find(key).map(pt_of)
}

fn child_mm(node: &Sx, key: &str) -> Option<Nm> {
    node.find(key).and_then(|c| c.arg_f64(0)).map(mm)
}

struct Reader {
    layers: Vec<String>,
    nets: Vec<Net>,
    net_index: HashMap<String, NetId>,
    by_number: HashMap<i64, NetId>,
    net_numbers: Vec<Option<i64>>,
}

impl Reader {
    fn net_by_name(&mut self, name: &str) -> NetId {
        if name.is_empty() {
            return 0;
        }
        if let Some(&id) = self.net_index.get(name) {
            return id;
        }
        let id = self.nets.len() as NetId;
        self.nets.push(Net { name: name.to_string(), class: 0 });
        self.net_numbers.push(None);
        self.net_index.insert(name.to_string(), id);
        id
    }

    /// Net of an item. Files up to KiCad 9 write `(net 3 "GND")` or `(net 3)`;
    /// later ones write `(net "GND")`.
    fn net_of(&mut self, node: &Sx) -> NetId {
        let Some(n) = node.find("net") else { return 0 };
        match (n.arg(0), n.arg(1)) {
            (_, Some(name @ Sx::Str(_))) => self.net_by_name(&name.text().unwrap()),
            (Some(name @ Sx::Str(_)), _) => self.net_by_name(&name.text().unwrap()),
            (Some(num), _) => {
                let k = num.as_f64().unwrap_or(0.0) as i64;
                self.by_number.get(&k).copied().unwrap_or(0)
            }
            _ => 0,
        }
    }

    fn layer_index(&self, name: &str) -> Option<u8> {
        if let Some(i) = self.layers.iter().position(|l| l == name) {
            return Some(i as u8);
        }
        // Standard names still work where the file renamed its layers.
        match name {
            "F.Cu" => Some(0),
            "B.Cu" => Some(self.layers.len() as u8 - 1),
            _ => None,
        }
    }

    fn layer_mask(&self, node: Option<&Sx>) -> LayerMask {
        let mut m = 0;
        let Some(node) = node else { return 0 };
        let all = (1u32 << self.layers.len()) - 1;
        for item in node.items().iter().skip(1) {
            let Some(name) = item.text() else { continue };
            match name.as_str() {
                "*.Cu" => m |= all,
                "F&B.Cu" => m |= 1 | (1 << (self.layers.len() - 1)),
                other => {
                    if let Some(i) = self.layer_index(other) {
                        m |= 1 << i;
                    }
                }
            }
        }
        m
    }
}

/// Points along a circular arc through three points, as a polyline.
fn arc_points(start: Pt, mid: Pt, end: Pt) -> Vec<Pt> {
    let (ax, ay) = (start.x as f64, start.y as f64);
    let (bx, by) = (mid.x as f64, mid.y as f64);
    let (cx, cy) = (end.x as f64, end.y as f64);
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() < 1.0 {
        return vec![start, end];
    }
    let ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / d;
    let uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / d;
    let r = ((ax - ux).powi(2) + (ay - uy).powi(2)).sqrt();
    let a0 = (ay - uy).atan2(ax - ux);
    let a1 = (by - uy).atan2(bx - ux);
    let a2 = (cy - uy).atan2(cx - ux);
    let tau = std::f64::consts::TAU;
    let mut sweep = (a2 - a0).rem_euclid(tau);
    if (a1 - a0).rem_euclid(tau) > sweep {
        sweep -= tau;
    }
    let steps = ((sweep.abs() / (tau / 32.0)).ceil() as usize).max(2);
    let mut out = vec![start];
    for i in 1..steps {
        let a = a0 + sweep * i as f64 / steps as f64;
        out.push(Pt::new((ux + r * a.cos()).round() as Nm, (uy + r * a.sin()).round() as Nm));
    }
    out.push(end);
    out
}

fn circle_points(c: Pt, r: f64) -> Vec<Pt> {
    (0..32)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / 32.0;
            Pt::new(c.x + (r * a.cos()).round() as Nm, c.y + (r * a.sin()).round() as Nm)
        })
        .collect()
}

fn pts_of(node: &Sx) -> Vec<Pt> {
    let Some(pts) = node.find("pts") else { return vec![] };
    let mut out = Vec::new();
    for c in pts.items().iter().skip(1) {
        match c.head() {
            "xy" => out.push(pt_of(c)),
            "arc" => {
                if let (Some(s), Some(m), Some(e)) = (child_pt(c, "start"), child_pt(c, "mid"), child_pt(c, "end")) {
                    out.extend(arc_points(s, m, e));
                }
            }
            _ => {}
        }
    }
    out
}

/// A graphic item (gr_line, fp_rect, ...) as a list of polylines; `closed` shapes repeat their first point.
fn graphic_polyline(node: &Sx) -> Vec<Pt> {
    let kind = node.head();
    let kind = kind.strip_prefix("gr_").or_else(|| kind.strip_prefix("fp_")).unwrap_or(kind);
    match kind {
        "line" => match (child_pt(node, "start"), child_pt(node, "end")) {
            (Some(a), Some(b)) => vec![a, b],
            _ => vec![],
        },
        "rect" => match (child_pt(node, "start"), child_pt(node, "end")) {
            (Some(a), Some(b)) => vec![a, Pt::new(b.x, a.y), b, Pt::new(a.x, b.y), a],
            _ => vec![],
        },
        "arc" => match (child_pt(node, "start"), child_pt(node, "mid"), child_pt(node, "end")) {
            (Some(s), Some(m), Some(e)) => arc_points(s, m, e),
            // KiCad 5 and older: `start` is the centre, `end` the arc start, plus a sweep angle.
            (Some(c), None, Some(e)) => {
                let sweep = node.find("angle").and_then(|a| a.arg_f64(0)).unwrap_or(0.0);
                let rel = e - c;
                arc_points(e, c + rel.rotated(-sweep / 2.0), c + rel.rotated(-sweep))
            }
            _ => vec![],
        },
        "circle" => match (child_pt(node, "center"), child_pt(node, "end")) {
            (Some(c), Some(e)) => {
                let mut v = circle_points(c, c.dist(e));
                v.push(v[0]);
                v
            }
            _ => vec![],
        },
        "poly" => {
            let mut v = pts_of(node);
            if let Some(&f) = v.first() {
                v.push(f);
            }
            v
        }
        _ => vec![],
    }
}

fn item_layer(node: &Sx) -> String {
    node.find("layer").and_then(|l| l.arg_text(0)).unwrap_or_default()
}

fn read_pad(r: &mut Reader, node: &Sx, fp_rot: f64) -> Pad {
    let kind = match node.arg_text(1).as_deref() {
        Some("thru_hole") => PadKind::Thru,
        Some("np_thru_hole") => PadKind::Npth,
        _ => PadKind::Smd,
    };
    let shape_name = node.arg_text(2).unwrap_or_default();
    let at = node.find("at");
    let pos = at.map(pt_of).unwrap_or_default();
    let angle = at.and_then(|a| a.arg_f64(2)).unwrap_or(0.0);
    let size = node.find("size");
    let w = size.and_then(|s| s.arg_f64(0)).map(mm).unwrap_or(0);
    let h = size.and_then(|s| s.arg_f64(1)).map(mm).unwrap_or(w);
    let (hx, hy) = (w / 2, h / 2);

    let drill = node.find("drill");
    let off = drill.and_then(|d| d.find("offset")).map(pt_of).unwrap_or_default();
    let hole = drill.and_then(|d| {
        let oval = d.has_atom("oval");
        let first = if oval { 1 } else { 0 };
        let dx = mm(d.arg_f64(first)?);
        let dy = d.arg_f64(first + 1).map(mm).unwrap_or(dx);
        if dx <= 0 {
            return None;
        }
        Some(Shape::round_rect(Pt::new(0, 0), dx / 2, dy / 2, dx.min(dy) / 2, 0.0))
    });

    let mut shapes = Vec::new();
    let mut anchor = shape_name.clone();
    if shape_name == "custom" {
        anchor = node
            .find("options")
            .and_then(|o| o.find("anchor"))
            .and_then(|a| a.arg_text(0))
            .unwrap_or_else(|| "rect".into());
        if let Some(prims) = node.find("primitives") {
            for p in prims.items().iter().skip(1) {
                let half = child_mm(p, "width").unwrap_or(0) / 2;
                match p.head() {
                    "gr_poly" => {
                        let v = pts_of(p);
                        if !v.is_empty() {
                            shapes.push(Shape::poly(v, half));
                        }
                    }
                    "gr_circle" => {
                        if let (Some(c), Some(e)) = (child_pt(p, "center"), child_pt(p, "end")) {
                            shapes.push(Shape::disc(c, c.dist(e).round() as Nm + half));
                        }
                    }
                    _ => {
                        let v = graphic_polyline(p);
                        for s in v.windows(2) {
                            shapes.push(Shape::capsule(s[0], s[1], half));
                        }
                    }
                }
            }
        }
    }
    if w > 0 && kind != PadKind::Npth || (kind == PadKind::Npth && hole.is_none()) {
        let rr = match anchor.as_str() {
            "circle" | "oval" => hx.min(hy),
            "roundrect" => {
                let ratio = node.find("roundrect_rratio").and_then(|x| x.arg_f64(0)).unwrap_or(0.25);
                (ratio * w.min(h) as f64).round() as Nm
            }
            _ => 0,
        };
        if w > 0 {
            shapes.push(Shape::round_rect(off, hx, hy, rr, 0.0));
        }
    }
    let _ = fp_rot;
    Pad {
        number: node.arg_text(0).unwrap_or_default(),
        net: r.net_of(node),
        kind,
        pos,
        angle,
        shapes,
        hole,
        layers: r.layer_mask(node.find("layers")),
        pin_type: node.find("pintype").and_then(|p| p.arg_text(0)).unwrap_or_default(),
        pin_function: node.find("pinfunction").and_then(|p| p.arg_text(0)).unwrap_or_default(),
        zone_connect: node.find("zone_connect").and_then(|z| z.arg_f64(0)).map(|v| v as u8),
    }
}

fn is_yes(node: &Sx, key: &str) -> bool {
    node.has_atom(key) || node.find(key).map(|c| c.arg_text(0).as_deref() != Some("no")).unwrap_or(false)
}

fn read_footprint(r: &mut Reader, node: &Sx, idx: usize, outline: &mut Vec<(Pt, Pt)>) -> Footprint {
    let at = node.find("at");
    let pos = at.map(pt_of).unwrap_or_default();
    let rot = at.and_then(|a| a.arg_f64(2)).unwrap_or(0.0);
    let layer = item_layer(node);
    let mut reference = String::new();
    let mut value = String::new();
    let mut pads = Vec::new();
    let mut crt = BBox::empty();
    for c in node.items().iter().skip(1) {
        match c.head() {
            "property" => match c.arg_text(0).as_deref() {
                Some("Reference") => reference = c.arg_text(1).unwrap_or_default(),
                Some("Value") => value = c.arg_text(1).unwrap_or_default(),
                _ => {}
            },
            "fp_text" => match c.arg_text(0).as_deref() {
                Some("reference") => reference = c.arg_text(1).unwrap_or_default(),
                Some("value") => value = c.arg_text(1).unwrap_or_default(),
                _ => {}
            },
            "pad" => pads.push(read_pad(r, c, rot)),
            "fp_line" | "fp_rect" | "fp_arc" | "fp_circle" | "fp_poly" => {
                let l = item_layer(c);
                if l.ends_with(".CrtYd") {
                    for p in graphic_polyline(c) {
                        crt.add(p);
                    }
                } else if l == "Edge.Cuts" {
                    let v: Vec<Pt> = graphic_polyline(c).into_iter().map(|p| pos + p.rotated(rot)).collect();
                    for s in v.windows(2) {
                        outline.push((s[0], s[1]));
                    }
                }
            }
            _ => {}
        }
    }
    if crt.is_empty() {
        for p in &pads {
            for s in p.shapes.iter().chain(p.hole.iter()) {
                let b = s.moved(|q| q.rotated(p.angle - rot) + p.pos).bbox();
                crt.union(&b);
            }
        }
        if crt.is_empty() {
            crt = BBox { x0: -MM / 2, y0: -MM / 2, x1: MM / 2, y1: MM / 2 };
        }
        crt = crt.grown(mm(0.25));
    }
    Footprint {
        reference,
        value,
        lib: node.arg_text(0).unwrap_or_default(),
        pos,
        rot,
        back: layer == "B.Cu",
        locked: is_yes(node, "locked"),
        pads,
        courtyard: crt,
        sx_index: idx,
        orig_rot: rot,
    }
}

pub fn read_board(text: &str) -> Result<Board, String> {
    let root = sexpr::parse(text).map_err(|e| e.to_string())?;
    if root.head() != "kicad_pcb" {
        return Err("not a KiCad board file".into());
    }
    let file_version = root.find("version").and_then(|v| v.arg_f64(0)).unwrap_or(0.0) as i64;

    // Copper layers are the ones typed signal/power/mixed/jumper. Old files let users rename them.
    let mut copper: Vec<(i64, String)> = Vec::new();
    if let Some(layers) = root.find("layers") {
        for l in layers.items().iter().skip(1) {
            let name = l.arg_text(0).unwrap_or_default();
            let kind = l.arg_text(1).unwrap_or_default();
            if matches!(kind.as_str(), "signal" | "power" | "mixed" | "jumper") {
                let id = l.head().parse::<i64>().unwrap_or(0);
                let order = match name.as_str() {
                    "F.Cu" => i64::MIN,
                    "B.Cu" => i64::MAX,
                    inner if inner.starts_with("In") && inner.ends_with(".Cu") => {
                        inner.trim_start_matches("In").trim_end_matches(".Cu").parse().unwrap_or(id)
                    }
                    // Renamed layers of old files are numbered front (0) to back (31).
                    _ => id,
                };
                copper.push((order, name));
            }
        }
    }
    copper.sort();
    if copper.is_empty() {
        copper = vec![(0, "F.Cu".into()), (i64::MAX, "B.Cu".into())];
    }
    let mut r = Reader {
        layers: copper.into_iter().map(|c| c.1).collect(),
        nets: vec![Net { name: String::new(), class: 0 }],
        net_index: HashMap::new(),
        by_number: HashMap::new(),
        net_numbers: vec![Some(0)],
    };
    for n in root.find_all("net") {
        let num = n.arg_f64(0).unwrap_or(0.0) as i64;
        let name = n.arg_text(1).unwrap_or_default();
        if num == 0 || name.is_empty() {
            continue;
        }
        let id = r.net_by_name(&name);
        r.net_numbers[id as usize] = Some(num);
        r.by_number.insert(num, id);
    }

    let mut footprints = Vec::new();
    let mut tracks = Vec::new();
    let mut vias = Vec::new();
    let mut zones = Vec::new();
    let mut outline = Vec::new();
    for (idx, node) in root.items().iter().enumerate() {
        match node.head() {
            "footprint" | "module" => footprints.push(read_footprint(&mut r, node, idx, &mut outline)),
            "segment" | "arc" => {
                let Some(layer) = r.layer_index(&item_layer(node)) else { continue };
                let width = child_mm(node, "width").unwrap_or(mm(0.25));
                let net = r.net_of(node);
                let v = graphic_polyline(&Sx::list(
                    if node.head() == "arc" { "arc" } else { "line" },
                    node.items()[1..].to_vec(),
                ));
                for s in v.windows(2) {
                    tracks.push(Track { a: s[0], b: s[1], width, layer, net });
                }
            }
            "via" => {
                let m = r.layer_mask(node.find("layers"));
                let lo = m.trailing_zeros();
                let hi = 31 - m.leading_zeros().min(31);
                let span = if m == 0 { 0 } else { ((1u32 << (hi + 1)) - 1) & !((1u32 << lo) - 1) };
                vias.push(Via {
                    at: child_pt(node, "at").unwrap_or_default(),
                    dia: child_mm(node, "size").unwrap_or(mm(0.8)),
                    drill: child_mm(node, "drill").unwrap_or(mm(0.4)),
                    net: r.net_of(node),
                    layers: span,
                });
            }
            "zone" => {
                let mut layers = r.layer_mask(node.find("layers"));
                layers |= r.layer_mask(node.find("layer"));
                let net = match node.find("net_name").and_then(|n| n.arg_text(0)) {
                    Some(name) => r.net_by_name(&name),
                    None => r.net_of(node),
                };
                let keepout = node.find("keepout").map(|k| {
                    let no = |key: &str| k.find(key).and_then(|c| c.arg_text(0)).as_deref() == Some("not_allowed");
                    Keepout { tracks: no("tracks"), vias: no("vias"), copper: no("copperpour"), footprints: no("footprints") }
                });
                let cp = node.find("connect_pads");
                let connect = match cp.and_then(|c| c.arg(0)) {
                    Some(Sx::Atom(a)) if a == "yes" => 2,
                    Some(Sx::Atom(a)) if a == "no" => 0,
                    Some(Sx::Atom(a)) if a == "thru_hole_only" => 3,
                    _ => 1,
                };
                let fill = node.find("fill");
                let fills: Vec<Vec<Pt>> = node.find_all("filled_polygon").into_iter().map(pts_of).filter(|p| p.len() >= 3).collect();
                // The first `polygon` is the outline; KiCad reads any
                // further ones as holes in it.
                for poly in node.find_all("polygon").into_iter().take(1) {
                    let pts = pts_of(poly);
                    if pts.len() >= 3 {
                        zones.push(Zone {
                            net,
                            layers,
                            bbox: BBox::of(&pts),
                            outline: pts,
                            keepout: keepout.clone(),
                            clearance: cp.and_then(|c| child_mm(c, "clearance")).unwrap_or(mm(0.5)),
                            min_thickness: child_mm(node, "min_thickness").unwrap_or(mm(0.25)),
                            thermal_gap: fill.and_then(|f| child_mm(f, "thermal_gap")).unwrap_or(mm(0.5)),
                            thermal_bridge: fill.and_then(|f| child_mm(f, "thermal_bridge_width")).unwrap_or(mm(0.5)),
                            connect,
                            priority: node.find("priority").and_then(|p| p.arg_f64(0)).unwrap_or(0.0) as i64,
                            fills: fills.clone(),
                            fill_is_mask: false,
                        });
                    }
                }
            }
            h if h.starts_with("gr_") => {
                if item_layer(node) == "Edge.Cuts" {
                    let v = graphic_polyline(node);
                    for s in v.windows(2) {
                        outline.push((s[0], s[1]));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(Board {
        layers: r.layers,
        nets: r.nets,
        net_index: r.net_index,
        footprints,
        tracks,
        vias,
        zones,
        outline,
        rules: Rules::default(),
        root,
        net_numbers: r.net_numbers,
        file_version,
    })
}

fn glob_match(pat: &[u8], s: &[u8]) -> bool {
    match (pat.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => glob_match(&pat[1..], s) || (!s.is_empty() && glob_match(pat, &s[1..])),
        (Some(b'?'), Some(_)) => glob_match(&pat[1..], &s[1..]),
        (Some(a), Some(b)) if a == b => glob_match(&pat[1..], &s[1..]),
        _ => false,
    }
}

/// Apply net classes and design rules from a .kicad_pro project file.
pub fn apply_project(board: &mut Board, json: &str) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let f = |x: &serde_json::Value, key: &str| x.get(key).and_then(|n| n.as_f64()).map(mm);
    if let Some(rules) = v.pointer("/board/design_settings/rules") {
        if let Some(x) = f(rules, "min_copper_edge_clearance") {
            // Projects often leave this at zero; never route closer to the edge than to other copper.
            board.rules.edge_clearance = x;
        }
        if let Some(x) = f(rules, "min_hole_clearance") {
            board.rules.hole_clearance = x;
        }
        if let Some(x) = f(rules, "min_track_width") {
            if x > 0 {
                board.rules.min_track = x;
            }
        }
    }
    let mut index: HashMap<String, usize> = HashMap::new();
    if let Some(classes) = v.pointer("/net_settings/classes").and_then(|c| c.as_array()) {
        for c in classes {
            let name = c.get("name").and_then(|n| n.as_str()).unwrap_or("Default").to_string();
            let base = board.rules.classes[0].clone();
            let nc = NetClass {
                name: name.clone(),
                clearance: f(c, "clearance").unwrap_or(base.clearance),
                track_width: f(c, "track_width").unwrap_or(base.track_width),
                via_dia: f(c, "via_diameter").unwrap_or(base.via_dia),
                via_drill: f(c, "via_drill").unwrap_or(base.via_drill),
            };
            if name == "Default" {
                board.rules.classes[0] = nc;
                index.insert(name, 0);
            } else {
                index.insert(name, board.rules.classes.len());
                board.rules.classes.push(nc);
            }
        }
    }
    board.rules.edge_clearance = board.rules.edge_clearance.max(board.rules.classes[0].clearance);
    if let Some(pats) = v.pointer("/net_settings/netclass_patterns").and_then(|c| c.as_array()) {
        for p in pats {
            let (Some(class), Some(pat)) = (p.get("netclass").and_then(|x| x.as_str()), p.get("pattern").and_then(|x| x.as_str())) else {
                continue;
            };
            let Some(&ci) = index.get(class) else { continue };
            for n in board.nets.iter_mut().skip(1) {
                if glob_match(pat.as_bytes(), n.name.as_bytes()) {
                    n.class = ci;
                }
            }
        }
    }
    if let Some(map) = v.pointer("/net_settings/netclass_assignments").and_then(|c| c.as_object()) {
        for (net, class) in map {
            let class = match class {
                serde_json::Value::String(s) => Some(s.as_str()),
                serde_json::Value::Array(a) => a.first().and_then(|x| x.as_str()),
                _ => None,
            };
            if let (Some(&id), Some(&ci)) = (board.net_index.get(net), class.and_then(|c| index.get(c))) {
                board.nets[id as usize].class = ci;
            }
        }
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Board, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut board = read_board(&text)?;
    let pro = path.with_extension("kicad_pro");
    if let Ok(json) = std::fs::read_to_string(&pro) {
        apply_project(&mut board, &json)?;
    }
    Ok(board)
}

struct Ids(u64);

impl Ids {
    fn next(&mut self) -> String {
        let mut out = [0u64; 2];
        for o in &mut out {
            // splitmix64
            self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
            *o = z ^ (z >> 31);
        }
        format!(
            "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
            out[0] >> 32,
            (out[0] >> 16) & 0xffff,
            out[0] & 0xfff,
            0x8000 | (out[1] >> 48) & 0x3fff,
            out[1] & 0xffff_ffff_ffff
        )
    }
}

fn set_at(node: &mut Sx, pos: Option<Pt>, add_rot: f64, abs_rot: Option<f64>) {
    let Some(at) = node.find_mut("at") else { return };
    let old = at.clone();
    let p = pos.unwrap_or_else(|| pt_of(&old));
    let rot = abs_rot.unwrap_or_else(|| (old.arg_f64(2).unwrap_or(0.0) + add_rot).rem_euclid(360.0));
    let mut v = vec![Sx::mm(p.x), Sx::mm(p.y)];
    if rot != 0.0 {
        v.push(Sx::num(rot));
    }
    // Keep trailing keywords such as `unlocked`.
    for extra in old.items().iter().skip(1).filter(|x| x.as_f64().is_none()) {
        v.push(extra.clone());
    }
    *at = Sx::list("at", v);
}

/// Write footprint positions, tracks and vias from the model back into the file tree.
/// `replace_routing` drops every track and via the file had before.
pub fn write_board(board: &Board, replace_routing: bool) -> String {
    let mut root = board.root.clone();
    let items = root.items_mut().unwrap();

    for fp in &board.footprints {
        let node = &mut items[fp.sx_index];
        let delta = fp.rot - fp.orig_rot;
        set_at(node, Some(fp.pos), 0.0, Some(fp.rot));
        if delta != 0.0 {
            for c in node.items_mut().unwrap().iter_mut().skip(1) {
                if matches!(c.head(), "pad" | "property" | "fp_text") {
                    set_at(c, None, delta, None);
                }
            }
        }
    }

    if replace_routing {
        items.retain(|n| !matches!(n.head(), "segment" | "arc" | "via"));
    }
    let existing = if replace_routing { 0 } else { usize::MAX };
    let mut ids = Ids(0x6d61726761 ^ (board.tracks.len() as u64) << 20);
    let id_key = if board.file_version >= 20231014 { "uuid" } else { "tstamp" };
    let net_node = |net: NetId| -> Sx {
        match board.net_numbers[net as usize] {
            Some(n) => Sx::list("net", vec![Sx::atom(&n.to_string())]),
            None => Sx::list("net", vec![Sx::string(board.net_name(net))]),
        }
    };
    let id_node = |ids: &mut Ids| -> Sx {
        let id = ids.next();
        Sx::list(id_key, vec![if id_key == "uuid" { Sx::string(&id) } else { Sx::atom(&id) }])
    };
    if existing == 0 {
        for t in &board.tracks {
            items.push(Sx::list(
                "segment",
                vec![
                    Sx::list("start", vec![Sx::mm(t.a.x), Sx::mm(t.a.y)]),
                    Sx::list("end", vec![Sx::mm(t.b.x), Sx::mm(t.b.y)]),
                    Sx::list("width", vec![Sx::mm(t.width)]),
                    Sx::list("layer", vec![Sx::string(&board.layers[t.layer as usize])]),
                    net_node(t.net),
                    id_node(&mut ids),
                ],
            ));
        }
        for v in &board.vias {
            let lo = v.layers.trailing_zeros() as usize;
            let hi = 31 - v.layers.leading_zeros() as usize;
            items.push(Sx::list(
                "via",
                vec![
                    Sx::list("at", vec![Sx::mm(v.at.x), Sx::mm(v.at.y)]),
                    Sx::list("size", vec![Sx::mm(v.dia)]),
                    Sx::list("drill", vec![Sx::mm(v.drill)]),
                    Sx::list("layers", vec![Sx::string(&board.layers[lo]), Sx::string(&board.layers[hi])]),
                    net_node(v.net),
                    id_node(&mut ids),
                ],
            ));
        }
    }
    root.write()
}
