//! Design rule check and connectivity, independent of the router.

use super::board::*;
use super::geom::*;
use super::index::{self, Index, Kind, Ref};
use super::pour::{self, PourSim};

#[derive(Debug, Clone)]
pub struct Violation {
    pub at: Pt,
    pub a: Ref,
    pub b: Ref,
    pub gap: f64,
    pub need: Nm,
    pub what: &'static str,
}

/// A missing connection: two groups of one net that copper does not join.
#[derive(Debug, Clone)]
pub struct Airwire {
    pub net: NetId,
    pub a: Pt,
    pub b: Pt,
}

pub struct Report {
    pub violations: Vec<Violation>,
    pub airwires: Vec<Airwire>,
    /// Connections a fully routed board needs (pads per net minus one, summed).
    pub connections: usize,
    /// Pads joined to a pour by a single thermal spoke.
    pub starved: usize,
}

struct Dsu(Vec<u32>);

impl Dsu {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[x as usize];
            self.0[x as usize] = self.0[p as usize];
            x = p;
        }
        x
    }
    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a as usize] = b;
        }
    }
}

/// Clearance violations that involve at least one track or via.
pub fn clearance(ix: &Index) -> Vec<Violation> {
    let mut out = Vec::new();
    for (id, it) in ix.items.iter().enumerate() {
        if !it.alive || !matches!(it.kind, Kind::Track | Kind::Via) {
            continue;
        }
        let area = it.bbox.grown(ix.max_clr);
        ix.any_near(&area, it.layers, |oid, o| {
            let routed = matches!(o.kind, Kind::Track | Kind::Via);
            if routed && oid as usize <= id {
                return false;
            }
            if let Some(need) = index::required(it, o) {
                let gap = it.shape.gap(&o.shape);
                if gap < need as f64 - 500.0 {
                    let what = match o.kind {
                        Kind::Edge => "edge clearance",
                        Kind::Hole => "hole clearance",
                        Kind::Keepout { .. } => "keepout",
                        _ if gap < 0.0 => "short",
                        _ => "clearance",
                    };
                    out.push(Violation { at: it.bbox.center(), a: it.src, b: o.src, gap, need, what });
                }
            }
            false
        });
    }
    out
}

/// For each index item, an id of the connected copper group it belongs to.
/// Entry `items.len() + i` is the group of pour island `i`.
pub fn group_roots(board: &Board, ix: &Index, sim: &PourSim) -> Vec<u32> {
    let mut dsu = join_groups(board, ix, sim);
    (0..dsu.0.len() as u32).map(|i| dsu.find(i)).collect()
}

fn join_groups(board: &Board, ix: &Index, sim: &PourSim) -> Dsu {
    let _ = board;
    let n = ix.items.len();
    let nz = sim.islands.len();
    let mut dsu = Dsu((0..(n + nz) as u32).collect());
    for (id, it) in ix.items.iter().enumerate() {
        if !it.alive || it.net == 0 || !matches!(it.kind, Kind::Pad | Kind::Track | Kind::Via) {
            continue;
        }
        ix.any_near(&it.bbox, it.layers, |oid, o| {
            if (oid as usize) < id && o.net == it.net && matches!(o.kind, Kind::Pad | Kind::Track | Kind::Via) {
                // Shapes of one pad always belong together.
                let same_pad = matches!((it.src, o.src), (Ref::Pad(a, b), Ref::Pad(c, d)) if a == c && b == d);
                if same_pad || it.shape.gap(&o.shape) <= 0.0 {
                    dsu.join(id as u32, oid);
                }
            }
            false
        });
    }
    // Pour islands join the copper the fill model says they reach.
    for (id, islands) in &sim.item_islands {
        for isl in islands {
            dsu.join(*id, n as u32 + isl - 1);
        }
    }
    dsu
}

/// The missing links of every net, and the number of connections a finished board needs.
pub fn connectivity(board: &Board, ix: &Index, sim: &PourSim) -> (Vec<Airwire>, usize) {
    let mut dsu = join_groups(board, ix, sim);
    // Per net: one representative point for each group that holds a pad.
    let mut groups: Vec<Vec<(u32, Pt)>> = vec![Vec::new(); board.nets.len()];
    let mut pads_per_net = vec![0usize; board.nets.len()];
    let mut last_pad = Ref::None;
    for (id, it) in ix.items.iter().enumerate() {
        if it.kind != Kind::Pad || it.net == 0 {
            continue;
        }
        if it.src != last_pad {
            pads_per_net[it.net as usize] += 1;
            last_pad = it.src;
        }
        let root = dsu.find(id as u32);
        groups[it.net as usize].push((root, it.bbox.center()));
    }
    let connections = pads_per_net.iter().map(|&c| c.saturating_sub(1)).sum();
    let mut wires = Vec::new();
    for (net, pads) in groups.iter().enumerate() {
        let mut roots: Vec<u32> = pads.iter().map(|p| p.0).collect();
        roots.sort();
        roots.dedup();
        if roots.len() < 2 {
            continue;
        }
        // Prim's algorithm over groups, linking the closest pads of different groups.
        let mut done = vec![roots[0]];
        while done.len() < roots.len() {
            let mut best: Option<(f64, u32, Pt, Pt)> = None;
            for &(ra, pa) in pads.iter().filter(|p| done.contains(&p.0)) {
                for &(rb, pb) in pads.iter().filter(|p| !done.contains(&p.0)) {
                    let d = pa.dist(pb);
                    if best.map_or(true, |b| d < b.0) {
                        best = Some((d, rb, pa, pb));
                    }
                    let _ = ra;
                }
            }
            let (_, rb, a, b) = best.unwrap();
            done.push(rb);
            wires.push(Airwire { net: net as NetId, a, b });
        }
    }
    (wires, connections)
}

pub fn check(board: &Board) -> Report {
    let ix = index::build(board, true);
    let violations = clearance(&ix);
    let g = if board.rules.classes.iter().any(|c| c.track_width / 2 + c.clearance < mm(0.3)) { mm(0.05) } else { mm(0.1) };
    let sim = pour::simulate(board, &ix, g);
    let (airwires, connections) = connectivity(board, &ix, &sim);
    Report { violations, airwires, connections, starved: sim.starved.len() }
}
