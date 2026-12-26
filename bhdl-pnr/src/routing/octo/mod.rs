//! Octilinear negotiating router: an alternative backend for the main
//! routing step.
//!
//! It searches an eight-direction grid with a turn limit of 45 degrees,
//! checks every candidate step against exact pad, track and hole geometry,
//! lets nets negotiate for contested space, and then redraws each wire in
//! the "one straight run plus one diagonal" form a person would draw. Vias
//! are priced in millimetres of track, so a layer change happens only when
//! it saves a long detour.
//!
//! The router works on the board description the KiCad exporter produces,
//! so it sees the same pads, holes, edge and zones the DRC oracle grades.
//! Switch it on with `BHDL_PNR_ROUTER=octo`.

mod board;
mod drc;
mod geom;
mod index;
mod kicad;
mod pour;
pub(crate) mod route;
mod sexpr;
mod tidy;

use crate::types::{Board, Route, RouteSegment, RouteVia};
use std::collections::HashMap;

/// True when the octilinear backend is selected for this run.
pub fn enabled() -> bool {
    std::env::var("BHDL_PNR_ROUTER").map_or(false, |v| v == "octo")
}

/// What the router charges for a via, in millimetres of track.
pub fn via_cost_mm() -> f64 {
    env_f64("BHDL_PNR_OCTO_VIA_COST").unwrap_or(route::Params::default().via_cost)
}

fn env_f64(name: &str) -> Option<f64> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

/// Route every net for which `wanted` is true. `existing` holds copper that
/// is already committed (one entry per board net); it is kept and joined to.
/// Returns the new copper per net, or an error when the board description
/// could not be read back.
pub fn route_board(board: &Board, existing: &[Route], wanted: &[bool]) -> Result<Vec<Route>, String> {
    let text = crate::output::kicad::export_kicad_pcb(board, existing);
    let mut ob = kicad::read_board(&text)?;
    // The exporter ships its own fill for every pour (regions, voids for
    // other rails, thermal rings), and that fill is what the oracle grades.
    // The pour model starts from it instead of from the bare outline, which
    // would count pads as connected by copper that is never written.
    if std::env::var("BHDL_PNR_OCTO_OUTLINE_POURS").is_err() {
        for z in ob.zones.iter_mut() {
            z.fill_is_mask = true;
        }
    }

    // Design rules come from the board itself, one class per track width.
    let cfg = &board.config;
    let clearance = geom::mm(cfg.min_spacing_mm);
    let via_dia = geom::mm(board.layer_stack.via.pad_mm);
    let via_drill = geom::mm(board.layer_stack.via.drill_mm);
    let floor = cfg.design_track_width_mm.unwrap_or(0.0).max(cfg.min_trace_width_mm);
    let class = |w: geom::Nm| board::NetClass { name: format!("w{w}"), clearance, track_width: w, via_dia, via_drill };
    ob.rules.classes = vec![class(geom::mm(floor))];
    ob.rules.edge_clearance = geom::mm(cfg.edge_clearance_mm).max(clearance);
    ob.rules.min_track = geom::mm(cfg.min_trace_width_mm);
    let mut by_width: HashMap<geom::Nm, usize> = HashMap::new();
    by_width.insert(geom::mm(floor), 0);
    let mut skip = vec![true; ob.nets.len()];
    let mut net_of: Vec<Option<usize>> = vec![None; ob.nets.len()];
    for (i, net) in board.nets.iter().enumerate() {
        let Some(&id) = ob.net_index.get(&net.name) else { continue };
        let w = geom::mm(net.required_trace_width_mm.max(floor));
        let next = ob.rules.classes.len();
        let ci = *by_width.entry(w).or_insert(next);
        if ci == next {
            ob.rules.classes.push(class(w));
        }
        ob.nets[id as usize].class = ci;
        skip[id as usize] = !wanted.get(i).copied().unwrap_or(false);
        net_of[id as usize] = Some(i);
    }

    let mut params = route::Params::default();
    params.skip_nets = skip;
    if let Some(v) = env_f64("BHDL_PNR_OCTO_PAD_HALO") {
        params.pad_halo = v;
    }
    if let Some(v) = env_f64("BHDL_PNR_OCTO_PAD_HALO_COST") {
        params.pad_halo_cost = v;
    }
    if let Some(v) = env_f64("BHDL_PNR_OCTO_UNDER_PART_COST") {
        params.under_part_cost = v;
    }
    if let Some(v) = env_f64("BHDL_PNR_OCTO_VIA_COST") {
        params.via_cost = v;
    }
    if let Some(side) = cfg.route_bias.as_deref() {
        let last = ob.layers.len().saturating_sub(1) as u8;
        let pref = if side == "bottom" { last } else { 0 };
        params.layer_bias = Some((pref, env_f64("BHDL_PNR_OCTO_BIAS").unwrap_or(0.15)));
    }

    // Dedicated plane layers carry fills, not tracks.
    for (l, name) in ob.layers.iter().enumerate() {
        let signal = board
            .layer_stack
            .layers
            .iter()
            .find(|bl| &bl.name == name)
            .map_or(true, |bl| bl.kind == crate::types::LayerKind::Signal);
        if !signal {
            params.no_route_layers |= 1 << l;
        }
    }

    let layer_of: Vec<usize> = ob
        .layers
        .iter()
        .map(|name| board.layer_stack.layers.iter().position(|l| &l.name == name).unwrap_or(0))
        .collect();
    let last_layer = board.layer_stack.layers.len().saturating_sub(1);

    // Debug aid: the board as the router read it, one file per call
    // (placement trials run concurrently).
    let dump = std::env::var("BHDL_PNR_OCTO_DUMP").ok().map(|path| {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::write(format!("{path}.{n}.in.kicad_pcb"), &text);
        format!("{path}.{n}.out.kicad_pcb")
    });

    // New tracks can cut a pour and strand pads that relied on it, so the
    // board is re-examined after each pass and stranded pads are routed.
    let (kept_tracks, kept_vias) = (ob.tracks.len(), ob.vias.len());
    let max_passes: usize = std::env::var("BHDL_PNR_OCTO_PASSES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4);
    for pass in 0..max_passes {
        let out = {
            let mut p = params.clone();
            p.verbose = log::log_enabled!(log::Level::Debug);
            if let Some(g) = std::env::var("BHDL_PNR_OCTO_GRID_UM").ok().and_then(|v| v.parse::<i64>().ok()) {
                p.grid = g * 1000;
            }
            if let Some(w) = std::env::var("BHDL_PNR_OCTO_HW").ok().and_then(|v| v.parse().ok()) {
                p.heur_weight = w;
            }
            let mut router = route::Router::new(&ob, p);
            if router.job_count() == 0 {
                break;
            }
            router.run()
        };
        log::info!(
            "octo router pass {}: {} track(s), {} via(s), {} round(s), {} connection(s) unrouted",
            pass + 1,
            out.tracks.len(),
            out.vias.len(),
            out.rounds,
            out.unrouted
        );
        // A connection that failed with the whole board to search will fail
        // again; later passes leave that net to the completion passes.
        if std::env::var("BHDL_PNR_OCTO_RETRY_FAILED").is_err() {
            for &n in &out.failed_nets {
                if let Some(s) = params.skip_nets.get_mut(n as usize) {
                    *s = true;
                }
            }
        }
        let added = out.tracks.len() + out.vias.len();
        ob.tracks.extend(out.tracks);
        ob.vias.extend(out.vias);
        if added == 0 {
            break;
        }
    }
    struct Out<'a> {
        tracks: &'a [board::Track],
        vias: &'a [board::Via],
    }
    let out = Out { tracks: &ob.tracks[kept_tracks..], vias: &ob.vias[kept_vias..] };

    let mut routes: Vec<Route> = board.nets.iter().map(|n| Route::empty(n.id)).collect();
    let pt = |p: geom::Pt| (geom::to_mm(p.x), geom::to_mm(p.y));
    for t in out.tracks {
        let Some(i) = net_of.get(t.net as usize).copied().flatten() else { continue };
        routes[i].segments.push(RouteSegment {
            layer: layer_of[t.layer as usize],
            start: pt(t.a),
            end: pt(t.b),
            width_mm: geom::to_mm(t.width),
        });
    }
    for v in out.vias {
        let Some(i) = net_of.get(v.net as usize).copied().flatten() else { continue };
        let (x, y) = pt(v.at);
        routes[i].vias.push(RouteVia { x, y, from_layer: 0, to_layer: last_layer });
    }
    if let Some(path) = dump {
        // The same board with the router's own copper on it.
        let mut merged: Vec<Route> = existing.to_vec();
        for (i, r) in routes.iter().enumerate() {
            if !r.segments.is_empty() || !r.vias.is_empty() {
                merged[i] = r.clone();
            }
        }
        let _ = std::fs::write(path, crate::output::kicad::export_kicad_pcb(board, &merged));
    }
    Ok(routes)
}

/// Redraw the finished tracks of every net for which `eligible` is true in
/// the form a person leaves them: no hairpins, no stair-steps, one straight
/// run plus one diagonal between two fixed points wherever the exact
/// clearance rules allow it.
///
/// The router tidies its own wires, but later passes (grid completion,
/// escapes, shoves, recovery) add copper of their own, and that copper
/// ships as drawn. This runs over the board as it stands. A point where
/// anything is joined stays where it is: a track end on a pad or a via, a
/// junction of three tracks, a track end resting on another track, and the
/// place a track crosses a pad of its own net. Only the stretches between
/// such points are redrawn, so no connection can open.
///
/// Returns, per board net, the new segment list where it changed.
pub fn tidy_board(board: &Board, routes: &[Route], eligible: &[bool]) -> Result<Vec<Option<Vec<RouteSegment>>>, String> {
    use std::collections::{HashMap as Map, HashSet};
    const TOUCH: f64 = 10_000.0; // 0.01 mm, the pipeline's own "same point"
    let text = crate::output::kicad::export_kicad_pcb(board, routes);
    let mut ob = kicad::read_board(&text)?;
    let cfg = &board.config;
    let clearance = geom::mm(cfg.min_spacing_mm);
    let via_dia = geom::mm(board.layer_stack.via.pad_mm);
    let via_drill = geom::mm(board.layer_stack.via.drill_mm);
    let floor = cfg.design_track_width_mm.unwrap_or(0.0).max(cfg.min_trace_width_mm);
    ob.rules.classes = vec![board::NetClass { name: "tidy".into(), clearance, track_width: geom::mm(floor), via_dia, via_drill }];
    ob.rules.edge_clearance = geom::mm(cfg.edge_clearance_mm).max(clearance);
    ob.rules.min_track = geom::mm(cfg.min_trace_width_mm);
    let mut net_of: Vec<Option<usize>> = vec![None; ob.nets.len()];
    for (i, net) in board.nets.iter().enumerate() {
        if let Some(&id) = ob.net_index.get(&net.name) {
            ob.nets[id as usize].class = 0;
            net_of[id as usize] = Some(i);
        }
    }
    let mine = |net: board::NetId| -> bool {
        net_of.get(net as usize).copied().flatten().map_or(false, |i| eligible.get(i).copied().unwrap_or(false))
    };
    let all_tracks = std::mem::take(&mut ob.tracks);
    let (mut tracks, fixed_tracks): (Vec<board::Track>, Vec<board::Track>) =
        all_tracks.into_iter().partition(|t| mine(t.net) && t.a != t.b);
    ob.tracks = fixed_tracks;
    // The pipeline calls two points the same within a micron fraction;
    // written out, such a pair can round to neighbouring nanometres
    // (a midpoint of two grid points sits exactly on the rounding
    // edge). Read back as two points they make a false three-way
    // joint, so a straight run stays in pieces and the nanometre
    // between them ships as a track of its own (mixer seed 1: 22
    // `track_dangling`). Give every such group one point.
    {
        const SNAP: geom::Nm = 8;
        let mut seen: Map<(board::NetId, u8, geom::Nm, geom::Nm), Vec<geom::Pt>> = Map::new();
        let mut snap = |net: board::NetId, layer: u8, q: geom::Pt| -> geom::Pt {
            let (cx, cy) = (q.x.div_euclid(SNAP), q.y.div_euclid(SNAP));
            for dx in -1..=1 {
                for dy in -1..=1 {
                    if let Some(v) = seen.get(&(net, layer, cx + dx, cy + dy)) {
                        if let Some(&p) = v.iter().find(|p| (p.x - q.x).abs() <= SNAP / 2 && (p.y - q.y).abs() <= SNAP / 2) {
                            return p;
                        }
                    }
                }
            }
            seen.entry((net, layer, cx, cy)).or_default().push(q);
            q
        };
        for t in tracks.iter_mut() {
            t.a = snap(t.net, t.layer, t.a);
            t.b = snap(t.net, t.layer, t.b);
        }
        tracks.retain(|t| t.a != t.b);
    }
    let all_vias = std::mem::take(&mut ob.vias);
    let (vias, fixed_vias): (Vec<board::Via>, Vec<board::Via>) = all_vias.into_iter().partition(|v| mine(v.net));
    ob.vias = fixed_vias;
    if tracks.is_empty() {
        return Ok(vec![None; board.nets.len()]);
    }

    // Own-net pad copper per net: (layers, shape, centre).
    let mut pads: Map<board::NetId, Vec<(board::LayerMask, geom::Shape, geom::Pt)>> = Map::new();
    for fp in &ob.footprints {
        for pad in &fp.pads {
            if pad.kind == board::PadKind::Npth || !mine(pad.net) {
                continue;
            }
            let c = fp.pad_pos(pad);
            for sh in fp.pad_shapes(pad) {
                pads.entry(pad.net).or_default().push((pad.layers, sh, c));
            }
        }
    }

    // 1. Make every joint a shared end point: cut a track where another
    //    track of its net ends on it, where a via sits on it, and where it
    //    passes over a pad of its net.
    let mut held: HashSet<(board::NetId, u8, geom::Pt)> = HashSet::new();
    let mut cut: Vec<board::Track> = Vec::with_capacity(tracks.len());
    for (ti, t) in tracks.iter().enumerate() {
        let len = t.a.dist(t.b);
        let mut at: Vec<(f64, geom::Pt)> = Vec::new();
        let mut consider = |q: geom::Pt, at: &mut Vec<(f64, geom::Pt)>| {
            if q.dist(t.a) <= TOUCH || q.dist(t.b) <= TOUCH || geom::pt_seg_dist(q, t.a, t.b) > TOUCH {
                return;
            }
            let along = ((q.x - t.a.x) as f64 * (t.b.x - t.a.x) as f64 + (q.y - t.a.y) as f64 * (t.b.y - t.a.y) as f64) / len;
            at.push((along, q));
        };
        for (oi, o) in tracks.iter().enumerate() {
            if oi != ti && o.net == t.net && o.layer == t.layer {
                consider(o.a, &mut at);
                consider(o.b, &mut at);
            }
        }
        for v in vias.iter().filter(|v| v.net == t.net) {
            consider(v.at, &mut at);
        }
        for (layers, sh, c) in pads.get(&t.net).map(|v| v.as_slice()).unwrap_or(&[]) {
            if layers & (1 << t.layer) == 0 {
                continue;
            }
            // Foot of the pad centre on the track, if that foot is on pad copper.
            let (dx, dy) = ((t.b.x - t.a.x) as f64, (t.b.y - t.a.y) as f64);
            let u = (((c.x - t.a.x) as f64 * dx + (c.y - t.a.y) as f64 * dy) / (len * len)).clamp(0.0, 1.0);
            let q = geom::Pt::new(t.a.x + (u * dx).round() as geom::Nm, t.a.y + (u * dy).round() as geom::Nm);
            if sh.contains(q) && q.dist(t.a) > TOUCH && q.dist(t.b) > TOUCH {
                at.push((u * len, q));
                held.insert((t.net, t.layer, q));
            }
        }
        at.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut from = t.a;
        for (_, q) in at {
            if q.dist(from) > TOUCH {
                cut.push(board::Track { a: from, b: q, ..t.clone() });
                from = q;
            }
        }
        cut.push(board::Track { a: from, b: t.b, ..t.clone() });
    }
    tracks = cut;

    // 2. Points that must not move: ends on a pad or a via.
    for t in &tracks {
        for q in [t.a, t.b] {
            let on_pad = pads.get(&t.net).map_or(false, |ps| {
                ps.iter().any(|(layers, sh, _)| layers & (1 << t.layer) != 0 && sh.contains(q))
            });
            let on_via = vias.iter().any(|v| v.net == t.net && v.at.dist(q) <= (v.dia / 2) as f64);
            if on_pad || on_via {
                held.insert((t.net, t.layer, q));
            }
        }
    }

    // 3. Chain tracks into wires between held points and junctions.
    type Key = (board::NetId, u8, geom::Nm, geom::Pt);
    let mut at_pt: Map<Key, Vec<usize>> = Map::new();
    for (i, t) in tracks.iter().enumerate() {
        at_pt.entry((t.net, t.layer, t.width, t.a)).or_default().push(i);
        at_pt.entry((t.net, t.layer, t.width, t.b)).or_default().push(i);
    }
    // A point where tracks of another width of the net also end is a joint.
    let mut any_width: Map<(board::NetId, u8, geom::Pt), usize> = Map::new();
    for t in &tracks {
        *any_width.entry((t.net, t.layer, t.a)).or_default() += 1;
        *any_width.entry((t.net, t.layer, t.b)).or_default() += 1;
    }
    let is_end = |t: &board::Track, q: geom::Pt| -> bool {
        at_pt.get(&(t.net, t.layer, t.width, q)).map_or(0, |v| v.len()) != 2
            || any_width.get(&(t.net, t.layer, q)).copied().unwrap_or(0) != 2
            || held.contains(&(t.net, t.layer, q))
    };
    let mut used = vec![false; tracks.len()];
    let mut wires: Vec<tidy::Wire> = Vec::new();
    let walk = |start: usize, from_a: bool, used: &mut Vec<bool>| -> Vec<geom::Pt> {
        let t0 = &tracks[start];
        let (mut prev, mut cur) = if from_a { (t0.a, t0.b) } else { (t0.b, t0.a) };
        let mut pts = vec![prev, cur];
        used[start] = true;
        loop {
            if is_end(t0, cur) {
                break;
            }
            let Some(next) = at_pt
                .get(&(t0.net, t0.layer, t0.width, cur))
                .and_then(|v| v.iter().copied().find(|&j| !used[j]))
            else {
                break;
            };
            used[next] = true;
            let n = &tracks[next];
            prev = cur;
            cur = if n.a == prev { n.b } else { n.a };
            pts.push(cur);
        }
        pts
    };
    for i in 0..tracks.len() {
        if used[i] {
            continue;
        }
        let t = &tracks[i];
        let (ea, eb) = (is_end(t, t.a), is_end(t, t.b));
        if !ea && !eb {
            continue; // mid-wire: reached from its wire's end below
        }
        let pts = walk(i, ea, &mut used);
        wires.push(tidy::Wire::new(t.net, t.layer, t.width, clearance, pts));
    }
    // Closed rings without any joint: leave exactly as drawn.
    let mut untouched: Vec<board::Track> = Vec::new();
    for i in 0..tracks.len() {
        if !used[i] {
            untouched.push(tracks[i].clone());
        }
    }

    let before: f64 = wires.iter().map(|w| w.pts.windows(2).map(|s| s[0].dist(s[1])).sum::<f64>()).sum();
    let corners_before: usize = wires.iter().map(|w| w.pts.len().saturating_sub(2)).sum();
    let mut t = tidy::Tidy::new(index::build(&ob, true), wires, &vias, |_| clearance);
    t.pad_halo = geom::mm(env_f64("BHDL_PNR_OCTO_PAD_HALO").unwrap_or(route::Params::default().pad_halo));
    // The untouched rings still occupy space.
    for u in &untouched {
        t.ix.add(u.shape(), u.net, 1 << u.layer, index::Kind::Track, clearance, index::Ref::None);
    }
    t.run();
    let after: f64 = t.wires.iter().map(|w| w.pts.windows(2).map(|s| s[0].dist(s[1])).sum::<f64>()).sum();
    let corners_after: usize = t.wires.iter().map(|w| w.pts.len().saturating_sub(2)).sum();
    log::info!(
        "final tidy: {} wire(s), {:.1} -> {:.1} mm, {} -> {} corner(s)",
        t.wires.len(),
        before / 1e6,
        after / 1e6,
        corners_before,
        corners_after
    );

    let layer_of: Vec<usize> = ob
        .layers
        .iter()
        .map(|name| board.layer_stack.layers.iter().position(|l| &l.name == name).unwrap_or(0))
        .collect();
    let pt = |p: geom::Pt| (geom::to_mm(p.x), geom::to_mm(p.y));
    let mut out: Vec<Option<Vec<RouteSegment>>> = vec![None; board.nets.len()];
    for tr in t.tracks().iter().chain(untouched.iter()) {
        let Some(i) = net_of.get(tr.net as usize).copied().flatten() else { continue };
        out[i].get_or_insert_with(Vec::new).push(RouteSegment {
            layer: layer_of[tr.layer as usize],
            start: pt(tr.a),
            end: pt(tr.b),
            width_mm: geom::to_mm(tr.width),
        });
    }
    Ok(out)
}
