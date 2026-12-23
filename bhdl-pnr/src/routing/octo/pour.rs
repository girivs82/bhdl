//! A model of how copper pours fill, good enough to know which pads a pour
//! really connects once tracks have cut through it.
//!
//! The fill is sampled on a grid: a node carries fill copper when it lies
//! inside the pour outline and a brush of the pour's minimum width fits there
//! without coming too close to other nets. Connected patches of fill are the
//! pour's "islands"; pads join an island through thermal spokes or directly.

use super::board::*;
use super::geom::*;
use super::index::{Index, Kind, Ref};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSpec {
    pub origin: Pt,
    pub g: Nm,
    pub w: i32,
    pub h: i32,
}

impl GridSpec {
    pub fn for_board(board: &Board, g: Nm) -> GridSpec {
        let bb = board.bbox();
        let origin = Pt::new(bb.x0.div_euclid(g) * g, bb.y0.div_euclid(g) * g);
        GridSpec { origin, g, w: ((bb.x1 - origin.x) / g + 2) as i32, h: ((bb.y1 - origin.y) / g + 2) as i32 }
    }
    pub fn pt(&self, x: i32, y: i32) -> Pt {
        Pt::new(self.origin.x + x as Nm * self.g, self.origin.y + y as Nm * self.g)
    }
    pub fn cell(&self, x: i32, y: i32) -> usize {
        (y * self.w + x) as usize
    }
    pub fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.w && y < self.h
    }
    pub fn nearest(&self, p: Pt) -> (i32, i32) {
        (
            ((p.x - self.origin.x) as f64 / self.g as f64).round() as i32,
            ((p.y - self.origin.y) as f64 / self.g as f64).round() as i32,
        )
    }
}

pub struct Island {
    pub net: NetId,
    pub layer: u8,
    pub cells: usize,
    /// Bounding box in grid coordinates.
    pub bbox: (i32, i32, i32, i32),
}

pub struct PourSim {
    pub grid: GridSpec,
    /// Per layer and node: island id + 1 of the fill copper there, or 0.
    pub island_at: Vec<Vec<u32>>,
    pub islands: Vec<Island>,
    /// Islands each copper item (by index id) is joined to.
    pub item_islands: HashMap<u32, Vec<u32>>,
    /// Pads that reach their pour through fewer spokes than KiCad accepts.
    pub starved: Vec<(Ref, usize)>,
}

const NOT_ZONE: u8 = 0;
const BLOCKED: u8 = 1;
/// Free of other nets, but inside the gap kept around a thermally connected pad.
const GAP: u8 = 2;
const FILL: u8 = 3;

/// Simulate every pour on the board against the copper in `ix`.
pub fn simulate(board: &Board, ix: &Index, g: Nm) -> PourSim {
    let grid = GridSpec::for_board(board, g);
    let nl = board.layers.len();
    let cells = (grid.w * grid.h) as usize;
    let mut sim = PourSim {
        grid,
        island_at: vec![Vec::new(); nl],
        islands: Vec::new(),
        item_islands: HashMap::new(),
        starved: Vec::new(),
    };
    // Higher priority first; among equals the smaller pour wins the overlap.
    let mut order: Vec<usize> = (0..board.zones.len()).filter(|&i| board.zones[i].keepout.is_none() && board.zones[i].net != 0).collect();
    if order.is_empty() {
        return sim;
    }
    order.sort_by_key(|&i| {
        let z = &board.zones[i];
        (-z.priority, z.bbox.w() as i128 * z.bbox.h() as i128, i)
    });
    for l in 0..nl {
        if !order.iter().any(|&zi| board.zones[zi].layers & (1 << l) != 0) {
            continue;
        }
        // 1. Which pour owns each node of this layer.
        let mut owner = vec![0u16; cells];
        for &zi in &order {
            let z = &board.zones[zi];
            if z.layers & (1 << l) == 0 {
                continue;
            }
            let mut claim = |x0: i32, x1: i32, y: i32| {
                for x in x0..=x1 {
                    let c = grid.cell(x, y);
                    if owner[c] == 0 {
                        owner[c] = zi as u16 + 1;
                    }
                }
            };
            if z.fill_is_mask {
                for poly in &z.fills {
                    scan_fill(&grid, poly, &mut claim);
                }
            } else {
                scan_fill(&grid, &z.outline, &mut claim);
            }
        }
        // 2. Classify each owned node.
        let mut state = vec![NOT_ZONE; cells];
        for y in 0..grid.h {
            for x in 0..grid.w {
                let c = grid.cell(x, y);
                if owner[c] == 0 {
                    continue;
                }
                // A neighbouring node owned by a different pour means a pour boundary: keep clear of it.
                let z = &board.zones[owner[c] as usize - 1];
                state[c] = classify(board, ix, z, l, grid.pt(x, y));
            }
        }
        // Pours of different nets keep their clearance from each other: along the
        // boundary between two, the lower-ranked pour gives way.
        let rank: Vec<usize> = {
            let mut r = vec![usize::MAX; board.zones.len()];
            for (k, &zi) in order.iter().enumerate() {
                r[zi] = k;
            }
            r
        };
        let mut give_way: Vec<(i32, i32, u16, i32)> = Vec::new();
        for y in 0..grid.h {
            for x in 0..grid.w {
                let o = owner[grid.cell(x, y)];
                if o == 0 {
                    continue;
                }
                for (dx, dy) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
                    if !grid.inside(x + dx, y + dy) {
                        continue;
                    }
                    let p = owner[grid.cell(x + dx, y + dy)];
                    if p != 0 && p != o && board.zones[p as usize - 1].net != board.zones[o as usize - 1].net && rank[p as usize - 1] > rank[o as usize - 1] {
                        let z = &board.zones[p as usize - 1];
                        let reach = ((z.clearance + z.min_thickness / 2) as f64 / g as f64).ceil() as i32;
                        give_way.push((x, y, p, reach));
                    }
                }
            }
        }
        for (x, y, loser, reach) in give_way {
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if dx * dx + dy * dy <= reach * reach && grid.inside(x + dx, y + dy) {
                        let c = grid.cell(x + dx, y + dy);
                        if owner[c] == loser {
                            state[c] = BLOCKED;
                        }
                    }
                }
            }
        }
        // 3. Islands: connected patches of FILL owned by pours of one net.
        let mut island_at = vec![0u32; cells];
        let mut stack = Vec::new();
        for y in 0..grid.h {
            for x in 0..grid.w {
                let c = grid.cell(x, y);
                if state[c] != FILL || island_at[c] != 0 {
                    continue;
                }
                let net = board.zones[owner[c] as usize - 1].net;
                let id = sim.islands.len() as u32 + 1;
                let mut isl = Island { net, layer: l as u8, cells: 0, bbox: (x, y, x, y) };
                island_at[c] = id;
                stack.push((x, y));
                while let Some((cx, cy)) = stack.pop() {
                    isl.cells += 1;
                    isl.bbox = (isl.bbox.0.min(cx), isl.bbox.1.min(cy), isl.bbox.2.max(cx), isl.bbox.3.max(cy));
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let (nx, ny) = (cx + dx, cy + dy);
                        if !grid.inside(nx, ny) {
                            continue;
                        }
                        let nc = grid.cell(nx, ny);
                        if state[nc] == FILL && island_at[nc] == 0 && board.zones[owner[nc] as usize - 1].net == net {
                            island_at[nc] = id;
                            stack.push((nx, ny));
                        }
                    }
                }
                sim.islands.push(isl);
            }
        }
        // 4. Which copper items join which island.
        for (id, it) in ix.items.iter().enumerate() {
            if !it.alive || it.net == 0 || it.layers & (1 << l) == 0 || !matches!(it.kind, Kind::Pad | Kind::Track | Kind::Via) {
                continue;
            }
            let mut joined: Vec<u32> = Vec::new();
            let mode = connect_mode(board, it, owner_zone(board, &owner, &grid, it, l));
            match mode {
                0 => {}
                1 => {
                    // Thermal spokes along the pad's two axes.
                    let Some(z) = owner_zone(board, &owner, &grid, it, l) else { continue };
                    let mut spokes: Vec<u32> = Vec::new();
                    let c = it.bbox.center();
                    let v = it.shape.verts();
                    let axis = if v.len() >= 2 && v[0] != v[1] {
                        let d = v[1] - v[0];
                        let len = (d.x as f64).hypot(d.y as f64);
                        (d.x as f64 / len, d.y as f64 / len)
                    } else {
                        // Round pads get diagonal spokes.
                        (std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2)
                    };
                    for (ux, uy) in [axis, (-axis.0, -axis.1), (-axis.1, axis.0), (axis.1, -axis.0)] {
                        // Walk outward from the pad edge across the gap.
                        let ext = v.iter().map(|p| (p.x - c.x) as f64 * ux + (p.y - c.y) as f64 * uy).fold(0.0, f64::max) + it.shape.radius() as f64;
                        let reach = ext + (z.thermal_gap + z.min_thickness) as f64 + 1.5 * g as f64;
                        let mut t = ext;
                        let mut hit = 0;
                        while t <= reach {
                            let p = Pt::new(c.x + (ux * t) as Nm, c.y + (uy * t) as Nm);
                            let (gx, gy) = grid.nearest(p);
                            if !grid.inside(gx, gy) || state[grid.cell(gx, gy)] == BLOCKED || state[grid.cell(gx, gy)] == NOT_ZONE {
                                break;
                            }
                            let isl = island_at[grid.cell(gx, gy)];
                            if isl != 0 && sim.islands[isl as usize - 1].net == it.net {
                                hit = isl;
                                break;
                            }
                            t += g as f64 / 2.0;
                        }
                        if hit != 0 {
                            spokes.push(hit);
                        }
                    }
                    if !spokes.is_empty() && spokes.len() < 2 {
                        sim.starved.push((it.src, spokes.len()));
                    }
                    joined = spokes;
                }
                _ => {
                    // Solid: any fill node under the copper joins it.
                    let b = it.bbox;
                    let (x0, y0) = grid.nearest(Pt::new(b.x0, b.y0));
                    let (x1, y1) = grid.nearest(Pt::new(b.x1, b.y1));
                    for y in y0.max(0)..=y1.min(grid.h - 1) {
                        for x in x0.max(0)..=x1.min(grid.w - 1) {
                            let isl = island_at[grid.cell(x, y)];
                            if isl != 0 && sim.islands[isl as usize - 1].net == it.net && it.shape.contains(grid.pt(x, y)) {
                                joined.push(isl);
                            }
                        }
                    }
                }
            }
            joined.sort();
            joined.dedup();
            if !joined.is_empty() {
                sim.item_islands.entry(id as u32).or_default().extend(joined);
            }
        }
        sim.island_at[l] = island_at;
    }
    sim
}

fn owner_zone<'a>(board: &'a Board, owner: &[u16], grid: &GridSpec, it: &super::index::Item, _l: usize) -> Option<&'a Zone> {
    let (x, y) = grid.nearest(it.bbox.center());
    if !grid.inside(x, y) {
        return None;
    }
    // Prefer a pour of the item's own net anywhere under it.
    let o = owner[grid.cell(x, y)];
    if o != 0 && board.zones[o as usize - 1].net == it.net {
        return Some(&board.zones[o as usize - 1]);
    }
    board.zones.iter().find(|z| z.keepout.is_none() && z.net == it.net && z.layers & it.layers != 0 && z.contains(it.bbox.center()))
}

/// 0 = not connected to pours, 1 = thermal spokes, 2 = solid.
fn connect_mode(board: &Board, it: &super::index::Item, zone: Option<&Zone>) -> u8 {
    match (it.kind, it.src) {
        (Kind::Pad, Ref::Pad(fi, pi)) => {
            let pad = &board.footprints[fi as usize].pads[pi as usize];
            let dflt = zone.map(|z| z.connect).unwrap_or(1);
            match pad.zone_connect.unwrap_or(dflt) {
                3 => {
                    if pad.kind == PadKind::Thru {
                        1
                    } else {
                        0
                    }
                }
                m => m,
            }
        }
        _ => 2,
    }
}

fn classify(board: &Board, ix: &Index, z: &Zone, l: usize, p: Pt) -> u8 {
    let r = z.min_thickness / 2;
    let area = BBox { x0: p.x, y0: p.y, x1: p.x, y1: p.y }.grown(r + ix.max_clr.max(z.clearance).max(z.thermal_gap));
    let mut res = FILL;
    ix.any_near(&area, 1 << l, |_, it| {
        let d = core_dist(it.shape.verts(), &[p]) - it.shape.radius() as f64 - r as f64;
        match it.kind {
            Kind::Edge | Kind::Hole => {
                if d < it.clr as f64 {
                    res = BLOCKED;
                }
            }
            Kind::Keepout { .. } => {}
            _ => {
                if it.net != z.net {
                    if d < z.clearance.max(it.clr) as f64 {
                        res = BLOCKED;
                    }
                } else if it.kind == Kind::Pad && d < z.thermal_gap as f64 && res == FILL && connect_mode(board, it, Some(z)) != 2 {
                    res = GAP;
                }
            }
        }
        res == BLOCKED
    });
    res
}

/// Scanline fill of a polygon over the grid: calls `f(x0, x1, y)` for each covered span.
pub fn scan_fill(grid: &GridSpec, poly: &[Pt], mut f: impl FnMut(i32, i32, i32)) {
    let bb = BBox::of(poly);
    let y0 = (((bb.y0 - grid.origin.y) as f64 / grid.g as f64).ceil() as i32).max(0);
    let y1 = (((bb.y1 - grid.origin.y) as f64 / grid.g as f64).floor() as i32).min(grid.h - 1);
    let n = poly.len();
    let mut xs: Vec<f64> = Vec::new();
    for y in y0..=y1 {
        let wy = grid.origin.y + y as Nm * grid.g;
        xs.clear();
        for i in 0..n {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            if (a.y > wy) != (b.y > wy) {
                let t = (wy - a.y) as f64 / (b.y - a.y) as f64;
                xs.push(a.x as f64 + t * (b.x - a.x) as f64);
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for pair in xs.chunks(2) {
            if pair.len() == 2 {
                let x0 = (((pair[0] - grid.origin.x as f64) / grid.g as f64).ceil() as i32).max(0);
                let x1 = (((pair[1] - grid.origin.x as f64) / grid.g as f64).floor() as i32).min(grid.w - 1);
                if x0 <= x1 {
                    f(x0, x1, y);
                }
            }
        }
    }
}
