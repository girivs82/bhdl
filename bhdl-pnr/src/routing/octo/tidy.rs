//! Redraws routed paths the way a careful person would leave them:
//! the fewest corners, long straight runs, and every corner a clean 45 degrees.
//!
//! The grid search hands over legal but grid-shaped paths. Here each stretch
//! of a path is replaced, wherever the exact clearance rules allow it, by the
//! canonical two-segment form (one straight run plus one diagonal).

use super::board::*;
use super::geom::*;
use super::index::{self, Index, Kind, Ref};
use std::collections::HashSet;

/// A polyline of one net on one layer whose two ends must stay where they are.
#[derive(Clone, Debug)]
pub struct Wire {
    pub net: NetId,
    pub layer: u8,
    pub width: Nm,
    pub clr: Nm,
    pub pts: Vec<Pt>,
    items: Vec<u32>,
}

impl Wire {
    pub fn new(net: NetId, layer: u8, width: Nm, clr: Nm, pts: Vec<Pt>) -> Wire {
        Wire { net, layer, width, clr, pts, items: Vec::new() }
    }
}

fn collinear(a: Pt, b: Pt, c: Pt) -> bool {
    let cr = (b.x - a.x) as i128 * (c.y - b.y) as i128 - (b.y - a.y) as i128 * (c.x - b.x) as i128;
    let dot = (b.x - a.x) as i128 * (c.x - b.x) as i128 + (b.y - a.y) as i128 * (c.y - b.y) as i128;
    cr == 0 && dot >= 0
}

fn simplify(pts: &mut Vec<Pt>) {
    pts.dedup();
    let mut i = 1;
    while i + 1 < pts.len() {
        if collinear(pts[i - 1], pts[i], pts[i + 1]) {
            pts.remove(i);
        } else {
            i += 1;
        }
    }
}

fn path_len(p: &[Pt]) -> f64 {
    p.windows(2).map(|s| s[0].dist(s[1])).sum()
}

/// Horizontal, vertical or diagonal, give or take a rounding step. A
/// joint on a diagonal that was written out in nanometres is rarely
/// exactly on it; asking for the exact form there adds a jog one
/// nanometre long, which ships as a track of its own (mixer seed 1,
/// KiCad `track_dangling` on each of them).
const ANGLE_SLACK: Nm = 100;

fn is_octilinear(a: Pt, b: Pt) -> bool {
    let (dx, dy) = ((b.x - a.x).abs(), (b.y - a.y).abs());
    dx <= ANGLE_SLACK || dy <= ANGLE_SLACK || (dx - dy).abs() <= ANGLE_SLACK
}

/// Ways to join two points with at most one 45-degree corner: the corner points to insert.
fn canonical(a: Pt, b: Pt) -> Vec<Vec<Pt>> {
    if is_octilinear(a, b) {
        return vec![vec![]];
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let m = dx.abs().min(dy.abs());
    let diag = Pt::new(m * dx.signum(), m * dy.signum());
    let straight = Pt::new(dx - diag.x, dy - diag.y);
    vec![vec![a + straight], vec![a + diag]]
}

/// Cosine-sign test: is the corner at `b` gentler than a right angle?
fn gentle(a: Pt, b: Pt, c: Pt) -> bool {
    let dot = (b.x - a.x) as i128 * (c.x - b.x) as i128 + (b.y - a.y) as i128 * (c.y - b.y) as i128;
    dot > 0
}

/// Sideways slides tried per run when spreading: steps of 0.05 mm, both ways.
const SPREAD_STEP: Nm = 50_000;
const SPREAD_STEPS: i64 = 16;
/// Length a slide may add to the three runs it touches.
const SPREAD_MAX_EXTRA: Nm = 1_000_000;
const SPREAD_ROUNDS: usize = 4;

pub struct Tidy {
    pub ix: Index,
    pub wires: Vec<Wire>,
    /// Strip around another net's pad, beyond the clearance rule, that a
    /// redraw may not move a wire into when the wire was clear of it.
    pub pad_halo: Nm,
}

impl Tidy {
    /// `ix` holds everything fixed on the board; wires and vias are added to it here.
    pub fn new(mut ix: Index, mut wires: Vec<Wire>, vias: &[Via], via_clr: impl Fn(NetId) -> Nm) -> Tidy {
        for v in vias {
            ix.add(v.shape(), v.net, v.layers, Kind::Via, via_clr(v.net), Ref::None);
        }
        // Split wires where another wire of the same net ends on them, so junctions survive.
        let mut ends: HashSet<(NetId, Pt)> = HashSet::new();
        for w in &wires {
            ends.insert((w.net, w.pts[0]));
            ends.insert((w.net, *w.pts.last().unwrap()));
        }
        for v in vias {
            ends.insert((v.net, v.at));
        }
        let mut split = Vec::new();
        for w in wires.drain(..) {
            let mut cur = vec![w.pts[0]];
            for k in 1..w.pts.len() {
                cur.push(w.pts[k]);
                if k + 1 < w.pts.len() && ends.contains(&(w.net, w.pts[k])) {
                    split.push(Wire { pts: std::mem::replace(&mut cur, vec![w.pts[k]]), items: Vec::new(), ..w.clone() });
                }
            }
            split.push(Wire { pts: cur, items: Vec::new(), ..w });
        }
        let mut t = Tidy { ix, wires: split, pad_halo: 0 };
        for wi in 0..t.wires.len() {
            simplify(&mut t.wires[wi].pts);
            t.index_wire(wi);
        }
        t
    }

    fn index_wire(&mut self, wi: usize) {
        let w = &self.wires[wi];
        let mut ids = Vec::new();
        for s in w.pts.windows(2) {
            ids.push(self.ix.add(Shape::capsule(s[0], s[1], w.width / 2), w.net, 1 << w.layer, Kind::Track, w.clr, Ref::None));
        }
        self.wires[wi].items = ids;
    }

    fn legal(&self, w: &Wire, pts: &[Pt]) -> bool {
        pts.windows(2).all(|s| {
            let probe = index::probe(Shape::capsule(s[0], s[1], w.width / 2), w.net, 1 << w.layer, Kind::Track, w.clr);
            self.ix.conflict(&probe, 0, |_, _| false).is_none()
        })
    }

    /// Does this stretch keep the extra room from every pad and via of another net?
    fn roomy(&self, w: &Wire, pts: &[Pt]) -> bool {
        pts.windows(2).all(|s| {
            let probe = index::probe(Shape::capsule(s[0], s[1], w.width / 2), w.net, 1 << w.layer, Kind::Track, w.clr + self.pad_halo);
            self.ix.conflict(&probe, 0, |_, it| it.kind != Kind::Pad && it.kind != Kind::Via).is_none()
        })
    }

    /// Try to redraw stretches of one wire in canonical form. Returns true if it changed.
    fn tidy_wire(&mut self, wi: usize) -> bool {
        let mut changed = false;
        loop {
            let w = self.wires[wi].clone();
            let n = w.pts.len();
            let mut best: Option<Vec<Pt>> = None;
            'search: for i in 0..n.saturating_sub(1) {
                for j in (i + 1..n).rev() {
                    let old = &w.pts[i..=j];
                    let old_len = path_len(old);
                    let mut options = canonical(w.pts[i], w.pts[j]);
                    // Leave a pad with the diagonal against the pad, where it shows least.
                    if i == 0 && j != n - 1 {
                        options.reverse();
                    }
                    for mid in options {
                        if mid.len() + 2 > old.len() || (mid.len() + 2 == old.len() && j - i < 2) {
                            // Not fewer points than before: only worth it if the old stretch was off-angle.
                            let off = old.windows(2).any(|s| !is_octilinear(s[0], s[1]));
                            if !off {
                                continue;
                            }
                        }
                        let mut cand = vec![w.pts[i]];
                        cand.extend(mid);
                        cand.push(w.pts[j]);
                        let new_len = path_len(&cand);
                        let fewer = cand.len() < old.len();
                        let off = old.windows(2).any(|s| !is_octilinear(s[0], s[1]));
                        if !(new_len < old_len - 1000.0 || (new_len <= old_len + 1000.0 && fewer) || (off && new_len <= old_len * 1.05 + 50_000.0)) {
                            continue;
                        }
                        // Corners with the rest of the wire must stay gentle.
                        if i > 0 && !gentle(w.pts[i - 1], cand[0], cand[1]) {
                            continue;
                        }
                        if j + 1 < n && !gentle(cand[cand.len() - 2], cand[cand.len() - 1], w.pts[j + 1]) {
                            continue;
                        }
                        if !self.legal(&w, &cand) {
                            continue;
                        }
                        // Shorter is not better if it trades free room
                        // beside a pad for a track at the minimum gap.
                        if self.pad_halo > 0 && self.roomy(&w, old) && !self.roomy(&w, &cand) {
                            continue;
                        }
                        let mut pts = w.pts[..i].to_vec();
                        pts.extend(cand);
                        pts.extend_from_slice(&w.pts[j + 1..]);
                        best = Some(pts);
                        break 'search;
                    }
                }
            }
            match best {
                Some(mut pts) => {
                    simplify(&mut pts);
                    for id in std::mem::take(&mut self.wires[wi].items) {
                        self.ix.remove(id);
                    }
                    self.wires[wi].pts = pts;
                    self.index_wire(wi);
                    changed = true;
                }
                None => return changed,
            }
        }
    }

    pub fn run(&mut self) {
        for _ in 0..3 {
            let mut any = false;
            for wi in 0..self.wires.len() {
                any |= self.tidy_wire(wi);
            }
            if !any {
                break;
            }
        }
        if self.pad_halo > 0 {
            let mut moved = 0usize;
            for _ in 0..SPREAD_ROUNDS {
                let mut any = false;
                for wi in 0..self.wires.len() {
                    if self.spread_wire(wi) {
                        any = true;
                        moved += 1;
                    }
                }
                if !any {
                    break;
                }
            }
            if moved > 0 {
                log::debug!("tidy: {moved} wire slide(s) for room");
            }
        }
    }

    /// The most extra room (beyond the clearance rule, up to `pad_halo`)
    /// this stretch keeps from every other net's copper, in quarter steps.
    fn room(&self, w: &Wire, pts: &[Pt]) -> Nm {
        for q in (1..=4).rev() {
            let margin = self.pad_halo * q / 4;
            let clear = pts.windows(2).all(|s| {
                let probe = index::probe(Shape::capsule(s[0], s[1], w.width / 2), w.net, 1 << w.layer, Kind::Track, w.clr);
                self.ix.conflict(&probe, margin, |_, _| false).is_none()
            });
            if clear {
                return margin;
            }
        }
        0
    }

    /// Slide the inner runs of one wire sideways, each joint moving along
    /// the run next to it, wherever that buys room: a track pressed
    /// against a pad moves off it, and the neighbour that held it there
    /// moves over in its turn. Directions and corners stay as they were.
    fn spread_wire(&mut self, wi: usize) -> bool {
        let mut changed = false;
        let mut i = 1;
        loop {
            let w = self.wires[wi].clone();
            let n = w.pts.len();
            if i + 2 >= n {
                return changed;
            }
            let (a, b, c, d) = (w.pts[i - 1], w.pts[i], w.pts[i + 1], w.pts[i + 2]);
            let old = [a, b, c, d];
            // Judged on the run that slides. Two tracks side by side
            // round a corner are tight on every run at once, so a
            // measure over all three runs never improved and neither
            // track moved (mixer seed 7: ground pressed on a capacitor
            // pad under the mix bus, open board above both).
            let have = self.room(&w, &[b, c]);
            let (side_ab, side_cd) = (self.room(&w, &[a, b]), self.room(&w, &[c, d]));
            let mut best: Option<(Nm, i64, [Pt; 4])> = None;
            if have < self.pad_halo {
                let unit = |p: Pt, q: Pt| Pt::new((q.x - p.x).signum(), (q.y - p.y).signum());
                let exact = |p: Pt, q: Pt| {
                    let (dx, dy) = ((q.x - p.x).abs(), (q.y - p.y).abs());
                    dx == 0 || dy == 0 || dx == dy
                };
                let cross = |p: Pt, q: Pt| p.x as i128 * q.y as i128 - p.y as i128 * q.x as i128;
                let dot = |p: Pt, q: Pt| p.x as i128 * q.x as i128 + p.y as i128 * q.y as i128;
                if exact(a, b) && exact(b, c) && exact(c, d) {
                    let (e_ab, u, e_cd) = (unit(a, b), unit(b, c), unit(c, d));
                    let den = cross(e_cd, u);
                    if cross(e_ab, u) != 0 && den != 0 {
                        let old_len = path_len(&old);
                        for k in (1..=SPREAD_STEPS).flat_map(|k| [k, -k]) {
                            let b2 = Pt::new(b.x + k * SPREAD_STEP * e_ab.x, b.y + k * SPREAD_STEP * e_ab.y);
                            let num = -cross(Pt::new(c.x - b2.x, c.y - b2.y), u);
                            if num % den != 0 {
                                continue;
                            }
                            let m = (num / den) as Nm;
                            let c2 = Pt::new(c.x + m * e_cd.x, c.y + m * e_cd.y);
                            // Every run keeps its direction and some length.
                            if dot(Pt::new(b2.x - a.x, b2.y - a.y), e_ab) <= 0
                                || dot(Pt::new(d.x - c2.x, d.y - c2.y), e_cd) <= 0
                                || dot(Pt::new(c2.x - b2.x, c2.y - b2.y), u) <= 0
                            {
                                continue;
                            }
                            let cand = [a, b2, c2, d];
                            if path_len(&cand) > old_len + SPREAD_MAX_EXTRA as f64 || !self.legal(&w, &cand) {
                                continue;
                            }
                            let got = self.room(&w, &[b2, c2]);
                            if self.room(&w, &[a, b2]) < side_ab || self.room(&w, &[c2, d]) < side_cd {
                                continue;
                            }
                            if got > have && best.map_or(true, |(g, bk, _)| got > g || (got == g && k.abs() < bk.abs())) {
                                best = Some((got, k, cand));
                            }
                        }
                    }
                }
            }
            match best {
                Some((_, _, cand)) => {
                    for id in std::mem::take(&mut self.wires[wi].items) {
                        self.ix.remove(id);
                    }
                    self.wires[wi].pts[i] = cand[1];
                    self.wires[wi].pts[i + 1] = cand[2];
                    self.index_wire(wi);
                    changed = true;
                }
                None => {}
            }
            i += 1;
        }
    }

    pub fn tracks(&self) -> Vec<Track> {
        let mut out = Vec::new();
        for w in &self.wires {
            for s in w.pts.windows(2) {
                if s[0] != s[1] {
                    out.push(Track { a: s[0], b: s[1], width: w.width, layer: w.layer, net: w.net });
                }
            }
        }
        out
    }
}
