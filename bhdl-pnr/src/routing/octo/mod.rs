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
