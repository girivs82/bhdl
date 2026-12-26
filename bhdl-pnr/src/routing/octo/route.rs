//! The router.
//!
//! Search runs on a fine grid with eight directions, but every legality test
//! is made against exact copper geometry. All nets are routed, allowed to
//! overlap at a price, and then made to negotiate: the price of contested
//! space rises each round until every net has found room of its own. A final
//! pass (see `tidy`) redraws each path as long straight runs joined by clean
//! 45-degree corners.

use super::board::*;
use super::drc;
use super::geom::*;
use super::index::{self, Index, Kind, Ref};
use super::pour::{self, PourSim};
use super::tidy::{Tidy, Wire};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Debug)]
pub struct Params {
    /// Grid pitch; 0 picks one from the design rules.
    pub grid: Nm,
    /// What a via costs, in millimetres of track.
    pub via_cost: f64,
    /// What a 45-degree bend costs, in millimetres of track.
    pub bend_cost: f64,
    /// Extra cost factor for running through another net's copper pour.
    pub pour_cost: f64,
    pub max_rounds: usize,
    pub verbose: bool,
    /// Skip the clean-up pass (for debugging the search).
    pub no_tidy: bool,
    /// Nets (by id) the router must leave alone; empty means route every net.
    pub skip_nets: Vec<bool>,
    /// Preferred layer and the extra cost, as a fraction, of running on any other layer.
    pub layer_bias: Option<(u8, f64)>,
    /// Layers that carry no tracks (dedicated planes). Vias still pass through.
    pub no_route_layers: LayerMask,
    /// Goal-direction weight in sixteenths. 16 is plain A*; above that the
    /// search leans toward the target and accepts a path up to that much
    /// costlier than the best one.
    pub heur_weight: u32,
    /// Width, in millimetres, of the strip around another net's pad (beyond
    /// the clearance rule) that a track should stay out of when it can; 0
    /// turns the preference off.
    pub pad_halo: f64,
    /// Extra cost, as a fraction of length, of running inside that strip.
    pub pad_halo_cost: f64,
    /// Extra cost, as a fraction of length, of running under a part the net
    /// does not belong to, on the side the part sits on; 0 turns it off.
    pub under_part_cost: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params { grid: 0, via_cost: 50.0, bend_cost: 0.4, pour_cost: 0.5, max_rounds: 40, verbose: false, no_tidy: false, skip_nets: Vec::new(), layer_bias: None, no_route_layers: 0, heur_weight: 24, pad_halo: 0.4, pad_halo_cost: 1.0, under_part_cost: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    pub l: u8,
    pub x: i32,
    pub y: i32,
}

/// Nets that share track width, clearance and via size share obstacle maps.
#[derive(Clone, Debug)]
struct RClass {
    half_w: Nm,
    clr: Nm,
    via_r: Nm,
    via_dia: Nm,
    via_drill: Nm,
    /// Slack that makes point tests on grid nodes safe for the segments between them.
    margin: Nm,
}

/// A place a route may start or end: a pad, or the end of fixed copper.
#[derive(Clone, Debug)]
struct Terminal {
    pt: Pt,
    layers: LayerMask,
    nodes: Vec<(i32, i32)>,
}

#[derive(Clone, Debug, Default)]
struct Group {
    terms: Vec<Terminal>,
    /// Pour islands (ids into the fill model) that belong to the group.
    islands: Vec<u32>,
    /// Fill area of those islands, in grid nodes.
    fill: usize,
    center: Pt,
}

/// One routed connection: grid nodes, plus off-grid ends reaching pad centres.
#[derive(Clone, Debug)]
pub struct Conn {
    pub nodes: Vec<Node>,
    pub head: Option<Pt>,
    pub tail: Option<Pt>,
}

struct NetJob {
    net: NetId,
    rc: usize,
    groups: Vec<Group>,
    conns: Vec<Conn>,
    /// Connections that could not be made.
    missing: usize,
    span: i64,
}

const FREE: u32 = 1;
const BLOCKED: u32 = 2;
const DX: [i32; 8] = [1, 1, 0, -1, -1, -1, 0, 1];
const DY: [i32; 8] = [0, 1, 1, 1, 0, -1, -1, -1];
const STEP: u32 = 1000;
const DIAG: u32 = 1414;
const START: u16 = u16::MAX;
/// Negotiation rounds without a new low in contested nets before giving up.
const STALL_ROUNDS: usize = 8;

pub struct Router<'a> {
    board: &'a Board,
    pub params: Params,
    ix: Index,
    g: Nm,
    origin: Pt,
    w: i32,
    h: i32,
    nl: usize,
    classes: Vec<RClass>,
    stat_track: Vec<Vec<u32>>,
    stat_via: Vec<Vec<u32>>,
    /// Like `stat_track`, for the strip around pads a track should avoid.
    near_pad: Vec<Vec<u32>>,
    /// Per layer: the part (index + 1) whose body covers this cell on that
    /// side of the board, 0 for open board.
    under: Vec<Vec<u16>>,
    /// Nets with a pad on each part; those may run under it.
    part_nets: Vec<Vec<NetId>>,
    occ_track: Vec<Vec<u16>>,
    occ_via: Vec<Vec<u16>>,
    /// Routed vias whose extra room (`pad_halo`) a track centred here would enter, per class.
    via_halo: Vec<Vec<u16>>,
    /// Routed tracks whose extra room a via centred here would enter, per class.
    via_room: Vec<Vec<u16>>,
    hist: Vec<Vec<u16>>,
    pour_at: Vec<Vec<u16>>,
    sim: PourSim,
    mark: Vec<u32>,
    mark_epoch: u32,
    tmark: Vec<Vec<u32>>,
    tepoch: u32,
    closed: Vec<u8>,
    gs: Vec<u32>,
    pred: Vec<u16>,
    heap: BinaryHeap<Reverse<u64>>,
    jobs: Vec<NetJob>,
    /// Price of sharing space with another net, per grid step.
    pres: u32,
    pub expansions: u64,
}

pub struct Outcome {
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub rounds: usize,
    pub unrouted: usize,
    /// Nets with a connection that no search could make, even with the
    /// whole board as its window. More copper will not change that.
    pub failed_nets: Vec<NetId>,
}

/// Cells the fine grid may cost before the coarse one is used instead.
/// Search time grows with the cell count, and a board this large has room
/// to route on 0.1 mm; clearances are checked exactly on either grid.
const FINE_GRID_CELLS: i64 = 1_000_000;

fn pick_grid(board: &Board) -> Nm {
    let tight = board.rules.classes.iter().map(|c| c.track_width / 2 + c.clearance).min().unwrap_or(mm(0.3));
    let bb = board.bbox();
    let fine = mm(0.05);
    let cells = ((bb.x1 - bb.x0) / fine) * ((bb.y1 - bb.y0) / fine);
    if tight >= mm(0.3) || cells > FINE_GRID_CELLS {
        mm(0.1)
    } else {
        fine
    }
}

impl<'a> Router<'a> {
    pub fn new(board: &'a Board, params: Params) -> Router<'a> {
        let g = if params.grid > 0 { params.grid } else { pick_grid(board) };
        let bb = board.bbox();
        let origin = Pt::new(bb.x0.div_euclid(g) * g, bb.y0.div_euclid(g) * g);
        let w = ((bb.x1 - origin.x) / g + 2) as i32;
        let h = ((bb.y1 - origin.y) / g + 2) as i32;
        let nl = board.layers.len();
        let cells = (w * h) as usize;

        let mut classes: Vec<RClass> = Vec::new();
        let mut class_of = Vec::new();
        for nc in &board.rules.classes {
            let need = nc.track_width / 2 + nc.clearance;
            let rc = RClass {
                half_w: nc.track_width / 2,
                clr: nc.clearance,
                via_r: nc.via_dia / 2,
                via_dia: nc.via_dia,
                via_drill: nc.via_drill,
                margin: (g as f64 * g as f64 / (4.0 * need as f64)).ceil() as Nm + 1000,
            };
            let found = classes.iter().position(|c| c.half_w == rc.half_w && c.clr == rc.clr && c.via_r == rc.via_r);
            class_of.push(found.unwrap_or_else(|| {
                classes.push(rc);
                classes.len() - 1
            }));
        }
        let nrc = classes.len();

        let ix = index::build(board, true);
        let sim = pour::simulate(board, &ix, g);
        let mut r = Router {
            board,
            params,
            ix,
            g,
            origin,
            w,
            h,
            nl,
            classes,
            stat_track: vec![vec![0; cells]; nrc * nl],
            stat_via: vec![vec![0; cells]; nrc],
            near_pad: vec![vec![0; cells]; nrc * nl],
            under: vec![vec![0; cells]; nl],
            part_nets: Vec::new(),
            occ_track: vec![vec![0; cells]; nrc * nl],
            occ_via: vec![vec![0; cells]; nrc],
            via_halo: vec![vec![0; cells]; nrc],
            via_room: vec![vec![0; cells]; nrc],
            hist: vec![vec![0; cells]; nl],
            pour_at: vec![vec![0; cells]; nl],
            sim,
            mark: vec![0; cells],
            mark_epoch: 0,
            tmark: vec![vec![0; cells]; nl],
            tepoch: 0,
            closed: Vec::new(),
            gs: Vec::new(),
            pred: Vec::new(),
            heap: BinaryHeap::new(),
            jobs: Vec::new(),
            pres: 0,
            expansions: 0,
        };
        r.stamp_parts();
        r.raster_pours();
        r.make_jobs(&class_of);
        log::debug!(
            "octo: grid {} um, {}x{} cells, {} layer(s), {} class(es), {} job(s)",
            r.g / 1000, r.w, r.h, r.nl, r.classes.len(), r.jobs.len()
        );
        r
    }

    /// Mark the cells each part's body covers, on the side it sits on.
    fn stamp_parts(&mut self) {
        if self.params.under_part_cost <= 0.0 || self.nl == 0 {
            return;
        }
        let board = self.board;
        for (i, f) in board.footprints.iter().enumerate() {
            let mut nets: Vec<NetId> = f.pads.iter().map(|p| p.net).filter(|&n| n != 0).collect();
            nets.sort_unstable();
            nets.dedup();
            self.part_nets.push(nets);
            if i >= u16::MAX as usize - 1 {
                continue;
            }
            let l = if f.back { self.nl - 1 } else { 0 };
            let b = f.world_courtyard();
            let x0 = ((b.x0 - self.origin.x + self.g - 1).div_euclid(self.g)).max(0) as i32;
            let y0 = ((b.y0 - self.origin.y + self.g - 1).div_euclid(self.g)).max(0) as i32;
            let x1 = ((b.x1 - self.origin.x).div_euclid(self.g)).min(self.w as Nm - 1) as i32;
            let y1 = ((b.y1 - self.origin.y).div_euclid(self.g)).min(self.h as Nm - 1) as i32;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let c = self.cell(x, y);
                    if self.under[l][c] == 0 {
                        self.under[l][c] = i as u16 + 1;
                    }
                }
            }
        }
    }
    fn pt(&self, x: i32, y: i32) -> Pt {
        Pt::new(self.origin.x + x as Nm * self.g, self.origin.y + y as Nm * self.g)
    }
    fn cell(&self, x: i32, y: i32) -> usize {
        (y * self.w + x) as usize
    }
    fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.w && y < self.h
    }
    fn node_pt(&self, n: Node) -> Pt {
        self.pt(n.x, n.y)
    }

    /// Mark which pour (if any) covers each grid node, by scanline fill.
    fn raster_pours(&mut self) {
        for (zi, z) in self.board.zones.iter().enumerate() {
            if z.keepout.is_some() || z.net == 0 {
                continue;
            }
            let y0 = ((z.bbox.y0 - self.origin.y) / self.g).max(0) as i32;
            let y1 = (((z.bbox.y1 - self.origin.y) / self.g) as i32).min(self.h - 1);
            for y in y0..=y1 {
                let wy = self.origin.y + y as Nm * self.g;
                let mut xs: Vec<f64> = Vec::new();
                let n = z.outline.len();
                for i in 0..n {
                    let (a, b) = (z.outline[i], z.outline[(i + 1) % n]);
                    if (a.y > wy) != (b.y > wy) {
                        let t = (wy - a.y) as f64 / (b.y - a.y) as f64;
                        xs.push(a.x as f64 + t * (b.x - a.x) as f64);
                    }
                }
                xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
                for pair in xs.chunks(2) {
                    if pair.len() < 2 {
                        break;
                    }
                    let x0 = (((pair[0] - self.origin.x as f64) / self.g as f64).ceil() as i32).max(0);
                    let x1 = (((pair[1] - self.origin.x as f64) / self.g as f64).floor() as i32).min(self.w - 1);
                    for l in 0..self.nl {
                        if z.layers & (1 << l) == 0 {
                            continue;
                        }
                        for x in x0..=x1 {
                            let c = (y * self.w + x) as usize;
                            if self.pour_at[l][c] == 0 {
                                self.pour_at[l][c] = zi as u16 + 1;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Work out, for every net, which groups of copper still need joining.
    fn make_jobs(&mut self, class_of: &[usize]) {
        let board = self.board;
        let roots = drc::group_roots(board, &self.ix, &self.sim);
        let n_items = self.ix.items.len();
        let mut per_net: Vec<HashMap<u32, Group>> = (0..board.nets.len()).map(|_| HashMap::new()).collect();
        let mut seen_pad: HashMap<(u32, u32), ()> = HashMap::new();
        for id in 0..n_items {
            let it = self.ix.items[id].clone();
            if it.net == 0 {
                continue;
            }
            let rc = class_of[board.nets[it.net as usize].class];
            let mut terms = Vec::new();
            match (it.kind, it.src) {
                (Kind::Pad, Ref::Pad(fi, pi)) => {
                    if seen_pad.insert((fi, pi), ()).is_some() {
                        continue;
                    }
                    let fp = &board.footprints[fi as usize];
                    let pad = &fp.pads[pi as usize];
                    let nodes = self.pad_nodes(it.net, rc, fp, pad);
                    terms.push(Terminal { pt: fp.pad_pos(pad), layers: pad.layers, nodes });
                }
                (Kind::Track, _) => {
                    for &p in it.shape.verts() {
                        terms.push(Terminal { pt: p, layers: it.layers, nodes: self.near_nodes(p, 1) });
                    }
                }
                (Kind::Via, _) => {
                    let p = it.shape.verts()[0];
                    terms.push(Terminal { pt: p, layers: it.layers, nodes: self.near_nodes(p, 1) });
                }
                _ => continue,
            }
            let grp = per_net[it.net as usize].entry(roots[id]).or_default();
            grp.terms.extend(terms);
        }
        for (ii, isl) in self.sim.islands.iter().enumerate() {
            if let Some(grp) = per_net[isl.net as usize].get_mut(&roots[n_items + ii]) {
                grp.islands.push(ii as u32);
                grp.fill += isl.cells;
            }
        }
        for (net, groups) in per_net.into_iter().enumerate() {
            let mut groups: Vec<Group> = groups.into_values().filter(|g| !g.terms.is_empty()).collect();
            if groups.len() < 2 || self.params.skip_nets.get(net).copied().unwrap_or(false) {
                continue;
            }
            let mut bb = BBox::empty();
            for g in &mut groups {
                let mut b = BBox::empty();
                for t in &g.terms {
                    b.add(t.pt);
                    bb.add(t.pt);
                }
                g.center = if b.is_empty() { Pt::default() } else { b.center() };
            }
            // Deterministic order whatever the hash map did.
            groups.sort_by_key(|g| (Reverse(g.fill), g.center));
            let rc = class_of[board.nets[net].class];
            self.jobs.push(NetJob { net: net as NetId, rc, groups, conns: Vec::new(), missing: 0, span: bb.w() + bb.h() });
        }
        self.jobs.sort_by_key(|j| (j.span, j.net));
    }

    fn near_nodes(&self, p: Pt, ring: i32) -> Vec<(i32, i32)> {
        let fx = ((p.x - self.origin.x) as f64 / self.g as f64).round() as i32;
        let fy = ((p.y - self.origin.y) as f64 / self.g as f64).round() as i32;
        let mut v = Vec::new();
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                if self.inside(fx + dx, fy + dy) {
                    v.push((fx + dx, fy + dy));
                }
            }
        }
        v.sort_by_key(|&(x, y)| self.pt(x, y).dist(p) as i64);
        v
    }

    /// Grid nodes from which a track of this net can step onto the pad.
    fn pad_nodes(&mut self, net: NetId, rc: usize, fp: &Footprint, pad: &Pad) -> Vec<(i32, i32)> {
        let shapes = fp.pad_shapes(pad);
        let c = fp.pad_pos(pad);
        let mut v = Vec::new();
        let layers: Vec<usize> = (0..self.nl).filter(|l| pad.layers & (1 << l) != 0).collect();
        for s in &shapes {
            let b = s.bbox();
            let x0 = ((b.x0 - self.origin.x) as f64 / self.g as f64).ceil() as i32;
            let x1 = ((b.x1 - self.origin.x) as f64 / self.g as f64).floor() as i32;
            let y0 = ((b.y0 - self.origin.y) as f64 / self.g as f64).ceil() as i32;
            let y1 = ((b.y1 - self.origin.y) as f64 / self.g as f64).floor() as i32;
            for y in y0..=y1 {
                for x in x0..=x1 {
                    if self.inside(x, y) && s.contains(self.pt(x, y)) && layers.iter().any(|&l| self.track_ok(rc, l, x, y, net)) {
                        v.push((x, y));
                    }
                }
            }
        }
        if v.is_empty() {
            // A pad too small or too hemmed in to hold a legal node: take the nearest legal ones.
            for (x, y) in self.near_nodes(c, 2) {
                if layers.iter().any(|&l| self.track_ok(rc, l, x, y, net)) {
                    v.push((x, y));
                    if v.len() >= 4 {
                        break;
                    }
                }
            }
        }
        v.sort();
        v.dedup();
        v
    }

    /// May a track of class `rc` and net `net` have its centre on this node?
    fn track_ok(&mut self, rc: usize, l: usize, x: i32, y: i32, net: NetId) -> bool {
        if self.params.no_route_layers >> l & 1 == 1 {
            return false;
        }
        let c = self.cell(x, y);
        let mut v = self.stat_track[rc * self.nl + l][c];
        if v == 0 {
            v = self.probe_static(rc, 1 << l, x, y, false);
            self.stat_track[rc * self.nl + l][c] = v;
        }
        v == FREE || v == net + 3
    }

    /// Is a track of `net` centred here closer to another net's pad than it
    /// needs to be? Legal, but a person leaves more room when there is room.
    fn hugs_pad(&mut self, rc: usize, l: usize, x: i32, y: i32, net: NetId) -> bool {
        let c = self.cell(x, y);
        let mut v = self.near_pad[rc * self.nl + l][c];
        if v == 0 {
            let cl = &self.classes[rc];
            let p = self.pt(x, y);
            let halo = mm(self.params.pad_halo);
            let reach = cl.half_w + cl.margin + halo;
            let area = BBox { x0: p.x, y0: p.y, x1: p.x, y1: p.y }.grown(reach + self.ix.max_clr.max(cl.clr));
            let mut res = FREE;
            self.ix.any_near(&area, 1 << l, |_, it| {
                if it.kind != Kind::Pad {
                    return false;
                }
                let d = core_dist(it.shape.verts(), &[p]) - it.shape.radius() as f64;
                if d < (cl.clr.max(it.clr) + reach) as f64 {
                    let owner = if it.net != 0 { it.net + 3 } else { BLOCKED };
                    if res == FREE {
                        res = owner;
                    } else if res != owner {
                        res = BLOCKED;
                    }
                }
                res == BLOCKED
            });
            v = res;
            self.near_pad[rc * self.nl + l][c] = v;
        }
        !(v == FREE || v == net + 3)
    }

    fn via_ok(&mut self, rc: usize, x: i32, y: i32, net: NetId) -> bool {
        let c = self.cell(x, y);
        let mut v = self.stat_via[rc][c];
        if v == 0 {
            v = self.probe_static(rc, self.board.all_layers(), x, y, true);
            self.stat_via[rc][c] = v;
        }
        v == FREE || v == net + 3
    }

    /// Who, among the fixed things on the board, stops a track (or via) centred here:
    /// nobody (FREE), one net (that net may still pass), or everyone (BLOCKED).
    fn probe_static(&self, rc: usize, layers: LayerMask, x: i32, y: i32, via: bool) -> u32 {
        let c = &self.classes[rc];
        let p = self.pt(x, y);
        let reach = if via { c.via_r } else { c.half_w + c.margin };
        let area = BBox { x0: p.x, y0: p.y, x1: p.x, y1: p.y }.grown(reach + self.ix.max_clr.max(c.clr));
        let mut res = FREE;
        self.ix.any_near(&area, layers, |_, it| {
            let copper = matches!(it.kind, Kind::Pad | Kind::Track | Kind::Via);
            let need = match it.kind {
                Kind::Edge | Kind::Hole => it.clr,
                Kind::Keepout { tracks, vias } => {
                    if (via && vias) || (!via && tracks) {
                        0
                    } else {
                        return false;
                    }
                }
                _ => c.clr.max(it.clr),
            };
            let d = core_dist(it.shape.verts(), &[p]) - it.shape.radius() as f64;
            let mut owner = 0;
            if d < (need + reach) as f64 {
                owner = if copper && it.net != 0 { it.net + 3 } else { BLOCKED };
            }
            // A via never sits on a pad, not even one of its own net.
            if via && it.kind == Kind::Pad && d < reach as f64 {
                owner = BLOCKED;
            }
            if owner != 0 {
                if res == FREE {
                    res = owner;
                } else if res != owner {
                    res = BLOCKED;
                }
            }
            res == BLOCKED
        });
        res
    }

    // ---- occupancy -------------------------------------------------------

    /// Add (`sign` = 1) or remove (-1) a net's routed copper from the shared-space maps.
    fn stamp(&mut self, ji: usize, sign: i32) {
        let job = &self.jobs[ji];
        let me = self.classes[job.rc].clone();
        // Collect the copper as segments and vias in board coordinates.
        let mut segs: Vec<(usize, Pt, Pt)> = Vec::new();
        let mut vias: Vec<Pt> = Vec::new();
        for c in &job.conns {
            let n = &c.nodes;
            if let Some(a) = c.head {
                segs.push((n[0].l as usize, a, self.node_pt(n[0])));
            }
            if let Some(b) = c.tail {
                let last = n[n.len() - 1];
                segs.push((last.l as usize, self.node_pt(last), b));
            }
            let mut i = 0;
            while i + 1 < n.len() {
                if n[i].l != n[i + 1].l {
                    vias.push(self.node_pt(n[i]));
                    i += 1;
                    continue;
                }
                // Extend a straight run, in pieces short enough to rasterise cheaply.
                let (dx, dy) = (n[i + 1].x - n[i].x, n[i + 1].y - n[i].y);
                let mut j = i + 1;
                let cap = if dx != 0 && dy != 0 { 6 } else { 400 };
                while j + 1 < n.len() && j - i < cap && n[j + 1].l == n[j].l && n[j + 1].x - n[j].x == dx && n[j + 1].y - n[j].y == dy {
                    j += 1;
                }
                segs.push((n[i].l as usize, self.node_pt(n[i]), self.node_pt(n[j])));
                i = j;
            }
        }
        let nrc = self.classes.len();
        for rc in 0..nrc {
            let other = self.classes[rc].clone();
            let clr = other.clr.max(me.clr);
            // Track maps, one per layer.
            for l in 0..self.nl {
                self.mark_epoch += 1;
                let r_seg = other.half_w + me.half_w + clr + other.margin;
                let r_via = other.half_w + me.via_r + clr + other.margin;
                for &(sl, a, b) in &segs {
                    if sl == l {
                        self.raster(rc * self.nl + l, false, a, b, r_seg, sign);
                    }
                }
                for &v in &vias {
                    self.raster(rc * self.nl + l, false, v, v, r_via, sign);
                }
            }
            // Via map: a via spans every layer.
            self.mark_epoch += 1;
            let r_seg = other.via_r + me.half_w + clr + other.margin;
            let r_via = other.via_r + me.via_r + clr.max(self.board.rules.hole_clearance);
            for &(_, a, b) in &segs {
                self.raster(rc, true, a, b, r_seg, sign);
            }
            for &v in &vias {
                self.raster(rc, true, v, v, r_via, sign);
            }
            // The room a person leaves beside a via, as beside a pad.
            let halo = mm(self.params.pad_halo);
            if halo > 0 && !vias.is_empty() {
                self.mark_epoch += 1;
                let r = other.half_w + me.via_r + clr + other.margin + halo;
                for &v in &vias {
                    self.raster(nrc + rc, true, v, v, r, sign);
                }
            }
            // And the other way round: a via set down later keeps the
            // same room from the tracks already there.
            if halo > 0 && !segs.is_empty() {
                self.mark_epoch += 1;
                let r = other.via_r + me.half_w + clr + other.margin + halo;
                for &(_, a, b) in &segs {
                    self.raster(2 * nrc + rc, true, a, b, r, sign);
                }
            }
        }
    }

    fn raster(&mut self, map: usize, via_map: bool, a: Pt, b: Pt, r: Nm, sign: i32) {
        let g = self.g as f64;
        let x0 = (((a.x.min(b.x) - r - self.origin.x) as f64 / g).ceil() as i32).max(0);
        let x1 = (((a.x.max(b.x) + r - self.origin.x) as f64 / g).floor() as i32).min(self.w - 1);
        let y0 = (((a.y.min(b.y) - r - self.origin.y) as f64 / g).ceil() as i32).max(0);
        let y1 = (((a.y.max(b.y) + r - self.origin.y) as f64 / g).floor() as i32).min(self.h - 1);
        let epoch = self.mark_epoch;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let c = (y * self.w + x) as usize;
                if self.mark[c] == epoch {
                    continue;
                }
                if pt_seg_dist(self.pt(x, y), a, b) <= r as f64 {
                    self.mark[c] = epoch;
                    let nrc = self.occ_via.len();
                    let m = if !via_map {
                        &mut self.occ_track[map][c]
                    } else if map >= 2 * nrc {
                        &mut self.via_room[map - 2 * nrc][c]
                    } else if map >= nrc {
                        &mut self.via_halo[map - nrc][c]
                    } else {
                        &mut self.occ_via[map][c]
                    };
                    *m = (*m as i32 + sign).max(0) as u16;
                }
            }
        }
    }

    /// Grid nodes of a routed net that sit in space another net also claims.
    fn conflicts(&self, ji: usize) -> Vec<Node> {
        let job = &self.jobs[ji];
        let mut out = Vec::new();
        for c in &job.conns {
            let n = &c.nodes;
            for i in 0..n.len() {
                let cell = self.cell(n[i].x, n[i].y);
                let via = (i + 1 < n.len() && n[i + 1].l != n[i].l) || (i > 0 && n[i - 1].l != n[i].l);
                if self.occ_track[job.rc * self.nl + n[i].l as usize][cell] >= 2 || (via && self.occ_via[job.rc][cell] >= 2) {
                    out.push(n[i]);
                }
            }
        }
        out
    }

    // ---- search ----------------------------------------------------------

    /// Cheapest path from any source to any marked target (or onto the net's own pour).
    /// `hard` forbids sharing space with other nets instead of charging for it.
    #[allow(clippy::too_many_arguments)]
    fn search(
        &mut self,
        net: NetId,
        rc: usize,
        sources: &[(Node, u32)],
        win: (i32, i32, i32, i32),
        tbox: Option<(i32, i32, i32, i32)>,
        target: u32,
        hard: bool,
    ) -> Option<Vec<Node>> {
        let (wx0, wy0, wx1, wy1) = win;
        let ww = (wx1 - wx0 + 1) as usize;
        let wh = (wy1 - wy0 + 1) as usize;
        let nl = self.nl;
        // Only layers that can carry a track take part in the search state.
        let mut slot_of = [usize::MAX; 32];
        let mut layer_at = [0usize; 32];
        let mut nslots = 0;
        for l in 0..nl {
            if self.params.no_route_layers & (1 << l) == 0 {
                slot_of[l] = nslots;
                layer_at[nslots] = l;
                nslots += 1;
            }
        }
        let nstates = ww * wh * nslots * 9;
        if self.gs.len() < nstates {
            self.gs.resize(nstates, u32::MAX);
            self.pred.resize(nstates, 0);
        }
        self.gs[..nstates].fill(u32::MAX);
        if self.closed.len() < nstates {
            self.closed.resize(nstates, 0);
        }
        self.closed[..nstates].fill(0);
        self.heap.clear();
        let gmm = self.g as f64 / 1e6;
        let via_cost = (self.params.via_cost / gmm * STEP as f64) as u32;
        let bend_cost = (self.params.bend_cost / gmm * STEP as f64) as u32;
        let pour_pct = (self.params.pour_cost * 100.0) as u32;
        let halo_pct = if self.params.pad_halo > 0.0 { (self.params.pad_halo_cost * 100.0) as u32 } else { 0 };
        let under_pct = (self.params.under_part_cost * 100.0) as u32;
        let pres = self.pres;
        let tepoch = target;
        let hw = self.params.heur_weight;
        let heur = |x: i32, y: i32| -> u32 {
            match tbox {
                None => 0,
                Some((tx0, ty0, tx1, ty1)) => {
                    let dx = (tx0 - x).max(x - tx1).max(0) as u32;
                    let dy = (ty0 - y).max(y - ty1).max(0) as u32;
                    (dx.max(dy) * STEP + dx.min(dy) * (DIAG - STEP)) * hw / 16
                }
            }
        };
        let sidx = |l: usize, x: i32, y: i32, d: usize| -> usize { ((slot_of[l] * wh + (y - wy0) as usize) * ww + (x - wx0) as usize) * 9 + d };

        for &(n, c) in sources {
            if n.x < wx0 || n.x > wx1 || n.y < wy0 || n.y > wy1 || slot_of[n.l as usize] == usize::MAX || !self.track_ok(rc, n.l as usize, n.x, n.y, net) {
                continue;
            }
            let i = sidx(n.l as usize, n.x, n.y, 8);
            if c < self.gs[i] {
                self.gs[i] = c;
                self.pred[i] = START;
                self.heap.push(Reverse((((c + heur(n.x, n.y)) as u64) << 32) | i as u64));
            }
        }

        let mut goal = None;
        while let Some(Reverse(key)) = self.heap.pop() {
            let i = (key & 0xffff_ffff) as usize;
            let f = (key >> 32) as u32;
            let d = i % 9;
            let ci = i / 9;
            let x = (ci % ww) as i32 + wx0;
            let y = ((ci / ww) % wh) as i32 + wy0;
            let l = layer_at[ci / (ww * wh)];
            let gc = self.gs[i];
            if f > gc + heur(x, y) || self.closed[i] != 0 {
                continue;
            }
            // Each state is expanded once: with the weighted heuristic a
            // state could otherwise be reopened many times over.
            self.closed[i] = 1;
            self.expansions += 1;
            let cell = self.cell(x, y);
            if self.tmark[l][cell] == tepoch {
                goal = Some(i);
                break;
            }
            for nd in 0..8usize {
                if d != 8 {
                    let turn = (nd + 8 - d) % 8;
                    if turn != 0 && turn != 1 && turn != 7 {
                        continue;
                    }
                }
                let (nx, ny) = (x + DX[nd], y + DY[nd]);
                if nx < wx0 || nx > wx1 || ny < wy0 || ny > wy1 || !self.track_ok(rc, l, nx, ny, net) {
                    continue;
                }
                let ncell = self.cell(nx, ny);
                let occ = self.occ_track[rc * nl + l][ncell] as u32;
                if hard && occ > 0 {
                    continue;
                }
                let base = if nd % 2 == 1 { DIAG } else { STEP };
                let mut cost = base + base * self.hist[l][ncell] as u32 / 64 + occ * pres * base / STEP;
                if let Some((pref, extra)) = self.params.layer_bias {
                    if l != pref as usize {
                        cost += (base as f64 * extra) as u32;
                    }
                }
                let z = self.pour_at[l][ncell];
                if z != 0 && self.board.zones[z as usize - 1].net != net {
                    cost += base * pour_pct / 100;
                }
                if d != 8 && nd != d {
                    cost += bend_cost;
                }
                if halo_pct > 0 && (self.via_halo[rc][ncell] > 0 || self.hugs_pad(rc, l, nx, ny, net)) {
                    cost += base * halo_pct / 100;
                }
                if under_pct > 0 {
                    let u = self.under[l][ncell];
                    if u != 0 && !self.part_nets[u as usize - 1].contains(&net) {
                        cost += base * under_pct / 100;
                    }
                }
                let ng = gc.saturating_add(cost);
                let ni = sidx(l, nx, ny, nd);
                if ng < self.gs[ni] && self.closed[ni] == 0 {
                    self.gs[ni] = ng;
                    self.pred[ni] = d as u16;
                    self.heap.push(Reverse((((ng + heur(nx, ny)) as u64) << 32) | ni as u64));
                }
            }
            // Change layer with a via. Not straight after another via.
            if (d != 8 || self.pred[i] == START) && self.via_ok(rc, x, y, net) {
                let occ = self.occ_via[rc][cell] as u32;
                if !(hard && occ > 0) {
                    for l2 in 0..nl {
                        if l2 == l || slot_of[l2] == usize::MAX || !self.track_ok(rc, l2, x, y, net) {
                            continue;
                        }
                        if hard && self.occ_track[rc * nl + l2][cell] > 0 {
                            continue;
                        }
                        // Eight steps' worth: the halo is about that wide.
                        let crowd = if halo_pct > 0 && self.via_room[rc][cell] > 0 { STEP * 8 * halo_pct / 100 } else { 0 };
                        let ng = gc.saturating_add(via_cost + occ * pres * 4 + crowd);
                        let ni = sidx(l2, x, y, 8);
                        if ng < self.gs[ni] && self.closed[ni] == 0 {
                            self.gs[ni] = ng;
                            self.pred[ni] = (16 + l * 9 + d) as u16;
                            self.heap.push(Reverse((((ng + heur(x, y)) as u64) << 32) | ni as u64));
                        }
                    }
                }
            }
        }

        let mut i = goal?;
        let mut path = Vec::new();
        loop {
            let d = i % 9;
            let ci = i / 9;
            let x = (ci % ww) as i32 + wx0;
            let y = ((ci / ww) % wh) as i32 + wy0;
            let l = layer_at[ci / (ww * wh)];
            path.push(Node { l: l as u8, x, y });
            let p = self.pred[i];
            if p == START {
                break;
            }
            if d != 8 {
                i = sidx(l, x - DX[d], y - DY[d], p as usize);
            } else {
                let q = p as usize - 16;
                i = sidx(q / 9, x, y, q % 9);
            }
        }
        path.reverse();
        Some(path)
    }

    /// Route one net: join its groups one at a time, nearest first, into a growing tree.
    fn route_net(&mut self, ji: usize, hard: bool) {
        let (net, rc) = (self.jobs[ji].net, self.jobs[ji].rc);
        let groups = self.jobs[ji].groups.clone();
        let mut conns: Vec<Conn> = Vec::new();
        self.tepoch += 1;
        let te = self.tepoch;
        // Every grid node of the tree so far, as a start set for searches
        // that run from the tree toward a compact group.
        let mut tree_nodes: Vec<(Node, u32)> = Vec::new();
        let mut anchors: HashMap<Node, Pt> = HashMap::new();
        let mut tree_pts: Vec<Pt> = Vec::new();
        let mut tbox = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let mut done = vec![false; groups.len()];
        let mut missing = 0;

        // Groups are sorted with the largest pour first; the tree starts there.
        let mut pending = vec![0];
        let mut joined = 0;
        loop {
            for gi in pending.drain(..) {
                done[gi] = true;
                joined += 1;
                // A connection lands on the group's pads and tracks, never on
                // bare fill: the fill that is finally written can differ from
                // the model, and the host's checker counts a track that ends
                // in a pour as dangling. Fill still decides which pads form
                // one group.
                for t in &groups[gi].terms {
                    tree_pts.push(t.pt);
                    for &(x, y) in &t.nodes {
                        for l in 0..self.nl {
                            if t.layers & (1 << l) != 0 {
                                let c = self.cell(x, y);
                                self.tmark[l][c] = te;
                                let cost = (self.pt(x, y).dist(t.pt) / self.g as f64 * STEP as f64) as u32;
                                tree_nodes.push((Node { l: l as u8, x, y }, cost));
                                anchors.insert(Node { l: l as u8, x, y }, t.pt);
                                tbox = (tbox.0.min(x), tbox.1.min(y), tbox.2.max(x), tbox.3.max(y));
                            }
                        }
                    }
                }
            }
            if joined == groups.len() {
                break;
            }
            // Next: the unjoined group closest to the tree.
            let mut best: Option<(f64, usize)> = None;
            for (gi, g) in groups.iter().enumerate() {
                if done[gi] {
                    continue;
                }
                let mut d = f64::INFINITY;
                for t in &g.terms {
                    for p in &tree_pts {
                        d = d.min(t.pt.dist(*p));
                    }
                }
                if best.map_or(true, |b| d < b.0) {
                    best = Some((d, gi));
                }
            }
            let (_, gi) = best.unwrap();
            let g = &groups[gi];
            let mut sources = Vec::new();
            let mut sbox = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for t in &g.terms {
                for &(x, y) in &t.nodes {
                    let c = (self.pt(x, y).dist(t.pt) / self.g as f64 * STEP as f64) as u32;
                    for l in 0..self.nl {
                        if t.layers & (1 << l) != 0 {
                            sources.push((Node { l: l as u8, x, y }, c));
                        }
                    }
                    sbox = (sbox.0.min(x), sbox.1.min(y), sbox.2.max(x), sbox.3.max(y));
                }
            }
            let mut found = None;
            if !sources.is_empty() {
                let reach = (self.params.via_cost * 1.5e6 / self.g as f64) as i32;
                let clip = |b: (i32, i32, i32, i32), pad: i32| ((b.0 - pad).max(0), (b.1 - pad).max(0), (b.2 + pad).min(self.w - 1), (b.3 + pad).min(self.h - 1));
                let full = (0, 0, self.w - 1, self.h - 1);
                // Search window: around both ends when that is a modest area; when the
                // tree is spread wide (a pour, a big power net) start near the source.
                let mut wins = Vec::new();
                if tbox.0 <= tbox.2 {
                    let u = (sbox.0.min(tbox.0), sbox.1.min(tbox.1), sbox.2.max(tbox.2), sbox.3.max(tbox.3));
                    let pad = ((u.2 - u.0).max(u.3 - u.1) / 4).max((6e6 / self.g as f64) as i32);
                    let uw = clip(u, pad);
                    let near = clip(sbox, reach);
                    if ((uw.2 - uw.0) as i64) * ((uw.3 - uw.1) as i64) > 4 * ((near.2 - near.0) as i64) * ((near.3 - near.1) as i64) {
                        wins.push(near);
                    }
                    wins.push(uw);
                } else {
                    wins.push(clip(sbox, reach));
                }
                wins.push(full);
                wins.dedup();
                let tb = if tbox.0 > tbox.2 { None } else { Some(tbox) };
                // The goal estimate measures distance to a bounding box, so it
                // is only sharp when the goal is compact. A tree that has
                // grown across the board is a poor goal and a fine start set:
                // search from the tree to the group and turn the path round.
                let area = |b: (i32, i32, i32, i32)| ((b.2 - b.0 + 1) as i64) * ((b.3 - b.1 + 1) as i64);
                let reverse = tb.is_some() && area(tbox) > 2 * area(sbox);
                let mut goal_mark = te;
                if reverse {
                    self.tepoch += 1;
                    goal_mark = self.tepoch;
                    for &(n, _) in &sources {
                        let c = self.cell(n.x, n.y);
                        self.tmark[n.l as usize][c] = goal_mark;
                    }
                }
                for win in wins {
                    let (ts, e0) = (std::time::Instant::now(), self.expansions);
                    found = if reverse {
                        self.search(net, rc, &tree_nodes, win, Some(sbox), goal_mark, hard).map(|mut p| {
                            p.reverse();
                            p
                        })
                    } else {
                        self.search(net, rc, &sources, win, tb, goal_mark, hard)
                    };
                    if ts.elapsed().as_millis() > 300 {
                        log::debug!(
                            "octo: slow search net '{}' window {}x{} {} in {} ms, {}k expansions",
                            self.board.nets[net as usize].name, win.2 - win.0 + 1, win.3 - win.1 + 1,
                            if found.is_some() { "found" } else { "FAILED" },
                            ts.elapsed().as_millis(), (self.expansions - e0) / 1000
                        );
                    }
                    if found.is_some() {
                        break;
                    }
                }
            }
            match found {
                Some(nodes) => {
                    pending.push(gi);
                    let head = g.terms.iter().find(|t| t.nodes.contains(&(nodes[0].x, nodes[0].y)) && t.layers & (1 << nodes[0].l) != 0).map(|t| t.pt);
                    let last = nodes[nodes.len() - 1];
                    let tail = anchors.get(&last).copied();
                    for n in &nodes {
                        let c = self.cell(n.x, n.y);
                        self.tmark[n.l as usize][c] = te;
                        tree_nodes.push((*n, 0));
                        tbox = (tbox.0.min(n.x), tbox.1.min(n.y), tbox.2.max(n.x), tbox.3.max(n.y));
                    }
                    for n in nodes.iter().step_by(8) {
                        tree_pts.push(self.node_pt(*n));
                    }
                    conns.push(Conn { nodes, head, tail });
                }
                None => {
                    // A group that cannot be reached stays out of the tree.
                    missing += 1;
                    done[gi] = true;
                    joined += 1;
                }
            }
        }
        self.jobs[ji].conns = conns;
        self.jobs[ji].missing = missing;
    }

    // ---- the negotiation ---------------------------------------------------

    /// Number of nets that still have copper to join.
    pub fn job_count(&self) -> usize {
        self.jobs.len()
    }

    pub fn run(&mut self) -> Outcome {
        let n = self.jobs.len();
        let t0 = std::time::Instant::now();
        self.pres = STEP / 2;
        for ji in 0..n {
            self.route_net(ji, false);
            self.stamp(ji, 1);
        }
        let mut rounds = 1;
        // The fewest contested nets seen, and when: a negotiation that has
        // stopped improving is left to the forbidden-sharing pass below.
        let mut best = (usize::MAX, 0usize);
        loop {
            let mut todo = Vec::new();
            for ji in 0..n {
                let c = self.conflicts(ji);
                if !c.is_empty() {
                    for node in &c {
                        let cell = self.cell(node.x, node.y);
                        let h = &mut self.hist[node.l as usize][cell];
                        *h = h.saturating_add(12);
                    }
                    todo.push((c.len(), ji));
                }
            }
            if self.params.verbose {
                log::debug!(
                    "round {rounds}: {} nets contested, price {}, {:.1}s, {}M expansions",
                    todo.len(), self.pres, t0.elapsed().as_secs_f64(), self.expansions / 1_000_000
                );
            }
            if todo.len() < best.0 {
                best = (todo.len(), rounds);
            }
            if todo.is_empty() || rounds >= self.params.max_rounds || rounds - best.1 >= STALL_ROUNDS {
                break;
            }
            self.pres = (self.pres as f64 * 1.5) as u32 + STEP / 4;
            self.pres = self.pres.min(400 * STEP);
            for &(_, ji) in &todo {
                self.stamp(ji, -1);
                self.route_net(ji, false);
                self.stamp(ji, 1);
            }
            rounds += 1;
        }
        // Whatever still overlaps is re-routed with sharing forbidden, worst first.
        let mut left: Vec<(usize, usize)> = (0..n).map(|ji| (self.conflicts(ji).len(), ji)).filter(|c| c.0 > 0).collect();
        left.sort_by_key(|c| Reverse(c.0));
        for (_, ji) in left {
            if self.conflicts(ji).is_empty() {
                continue;
            }
            self.stamp(ji, -1);
            self.route_net(ji, true);
            self.stamp(ji, 1);
        }
        // Nets that failed while the board was crowded get another try now.
        for ji in 0..n {
            if self.jobs[ji].missing > 0 {
                self.stamp(ji, -1);
                self.route_net(ji, true);
                self.stamp(ji, 1);
            }
        }
        let unrouted = self.jobs.iter().map(|j| j.missing).sum();
        let failed_nets = self.jobs.iter().filter(|j| j.missing > 0).map(|j| j.net).collect();
        let (tracks, vias) = self.copper();
        Outcome { tracks, vias, rounds, unrouted, failed_nets }
    }

    /// Turn the routed grid paths into wires and vias, then tidy the wires.
    fn copper(&self) -> (Vec<Track>, Vec<Via>) {
        let mut wires = Vec::new();
        let mut vias = Vec::new();
        for job in &self.jobs {
            let c = &self.classes[job.rc];
            let width = c.half_w * 2;
            for conn in &job.conns {
                let n = &conn.nodes;
                let mut run: Vec<Pt> = Vec::new();
                if let Some(a) = conn.head {
                    run.push(a);
                }
                for i in 0..n.len() {
                    run.push(self.node_pt(n[i]));
                    let last = i + 1 == n.len();
                    if last {
                        if let Some(b) = conn.tail {
                            run.push(b);
                        }
                    }
                    if last || n[i + 1].l != n[i].l {
                        run.dedup();
                        if run.len() >= 2 {
                            wires.push(Wire::new(job.net, n[i].l, width, c.clr, std::mem::take(&mut run)));
                        }
                        run.clear();
                        if !last {
                            vias.push(Via { at: self.node_pt(n[i]), dia: c.via_dia, drill: c.via_drill, net: job.net, layers: self.board.all_layers() });
                        }
                    }
                }
            }
        }
        let board = self.board;
        let mut t = Tidy::new(index::build(board, true), wires, &vias, |net| board.class_of(net).clearance);
        t.pad_halo = mm(self.params.pad_halo);
        if !self.params.no_tidy {
            t.run();
        }
        (t.tracks(), vias)
    }
}
