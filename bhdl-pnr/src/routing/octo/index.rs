//! Spatial index over every piece of copper and every obstacle, with exact clearance tests.

use super::board::*;
use super::geom::*;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pad,
    Track,
    Via,
    /// Board edge.
    Edge,
    /// Unplated hole.
    Hole,
    /// Rule area where tracks and/or vias are not allowed.
    Keepout { tracks: bool, vias: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ref {
    Pad(u32, u32),
    Track(u32),
    Via(u32),
    Zone(u32),
    None,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub shape: Shape,
    pub bbox: BBox,
    pub net: NetId,
    pub layers: LayerMask,
    pub kind: Kind,
    /// Clearance this item asks for (its net class, or the edge/hole rule).
    pub clr: Nm,
    pub src: Ref,
    pub alive: bool,
}

pub struct Index {
    pub items: Vec<Item>,
    origin: Pt,
    bin: Nm,
    nx: i64,
    ny: i64,
    bins: Vec<Vec<u32>>,
    seen: Vec<Cell<u32>>,
    epoch: Cell<u32>,
    pub max_clr: Nm,
}

/// Clearance two items must keep, or None if they may touch.
pub fn required(a: &Item, b: &Item) -> Option<Nm> {
    use Kind::*;
    let copper = |k: Kind| matches!(k, Pad | Track | Via);
    match (a.kind, b.kind) {
        (Edge, k) | (k, Edge) => copper(k).then_some(if a.kind == Edge { a.clr } else { b.clr }),
        (Hole, k) | (k, Hole) => copper(k).then_some(if a.kind == Hole { a.clr } else { b.clr }),
        (Keepout { tracks, vias }, k) | (k, Keepout { tracks, vias }) => {
            ((k == Track && tracks) || (k == Via && vias)).then_some(1000)
        }
        _ => {
            if a.net == b.net && a.net != 0 {
                None
            } else {
                Some(a.clr.max(b.clr))
            }
        }
    }
}

impl Index {
    pub fn new(area: BBox, bin: Nm) -> Index {
        let area = area.grown(2 * bin);
        let nx = (area.w() / bin + 1).max(1);
        let ny = (area.h() / bin + 1).max(1);
        Index {
            items: Vec::new(),
            origin: Pt::new(area.x0, area.y0),
            bin,
            nx,
            ny,
            bins: vec![Vec::new(); (nx * ny) as usize],
            seen: Vec::new(),
            epoch: Cell::new(0),
            max_clr: 0,
        }
    }

    fn bin_range(&self, b: &BBox) -> (i64, i64, i64, i64) {
        let cx = |x: Nm| ((x - self.origin.x) / self.bin).clamp(0, self.nx - 1);
        let cy = |y: Nm| ((y - self.origin.y) / self.bin).clamp(0, self.ny - 1);
        (cx(b.x0), cy(b.y0), cx(b.x1), cy(b.y1))
    }

    pub fn add(&mut self, shape: Shape, net: NetId, layers: LayerMask, kind: Kind, clr: Nm, src: Ref) -> u32 {
        let id = self.items.len() as u32;
        let bbox = shape.bbox();
        let (x0, y0, x1, y1) = self.bin_range(&bbox);
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.bins[(y * self.nx + x) as usize].push(id);
            }
        }
        self.max_clr = self.max_clr.max(clr);
        self.items.push(Item { shape, bbox, net, layers, kind, clr, src, alive: true });
        self.seen.push(Cell::new(0));
        id
    }

    pub fn remove(&mut self, id: u32) {
        let bbox = self.items[id as usize].bbox;
        self.items[id as usize].alive = false;
        let (x0, y0, x1, y1) = self.bin_range(&bbox);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let v = &mut self.bins[(y * self.nx + x) as usize];
                if let Some(p) = v.iter().position(|&i| i == id) {
                    v.swap_remove(p);
                }
            }
        }
    }

    /// Call `f` for each live item whose box overlaps `area` on any of `layers`.
    /// Stops early and returns true as soon as `f` does.
    pub fn any_near(&self, area: &BBox, layers: LayerMask, mut f: impl FnMut(u32, &Item) -> bool) -> bool {
        let e = self.epoch.get().wrapping_add(1);
        self.epoch.set(e);
        let (x0, y0, x1, y1) = self.bin_range(area);
        for y in y0..=y1 {
            for x in x0..=x1 {
                for &id in &self.bins[(y * self.nx + x) as usize] {
                    let it = &self.items[id as usize];
                    if it.layers & layers == 0 || !it.bbox.overlaps(area) {
                        continue;
                    }
                    if self.seen[id as usize].replace(e) == e {
                        continue;
                    }
                    if f(id, it) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Would `probe` break a clearance rule against anything already here?
    /// Items for which `skip` returns true are ignored. Returns the first offender.
    pub fn conflict(&self, probe: &Item, margin: Nm, skip: impl Fn(u32, &Item) -> bool) -> Option<u32> {
        let area = probe.bbox.grown(self.max_clr.max(probe.clr) + margin);
        let mut hit = None;
        self.any_near(&area, probe.layers, |id, it| {
            if skip(id, it) {
                return false;
            }
            match required(probe, it) {
                Some(need) if probe.shape.gap(&it.shape) < (need + margin) as f64 - 0.5 => {
                    hit = Some(id);
                    true
                }
                _ => false,
            }
        });
        hit
    }
}

pub fn probe(shape: Shape, net: NetId, layers: LayerMask, kind: Kind, clr: Nm) -> Item {
    Item { bbox: shape.bbox(), shape, net, layers, kind, clr, src: Ref::None, alive: true }
}

/// Index of everything fixed on the board: pads, holes, edge, keepouts,
/// and (when `with_routing`) the tracks and vias already on it.
pub fn build(board: &Board, with_routing: bool) -> Index {
    let mut ix = Index::new(board.bbox().grown(5 * MM), 2 * MM);
    let all = board.all_layers();
    for (fi, fp) in board.footprints.iter().enumerate() {
        for (pi, pad) in fp.pads.iter().enumerate() {
            let src = Ref::Pad(fi as u32, pi as u32);
            if pad.kind == PadKind::Npth {
                if let Some(h) = fp.pad_hole(pad) {
                    ix.add(h, 0, all, Kind::Hole, board.rules.hole_clearance, src);
                }
                continue;
            }
            let clr = board.class_of(pad.net).clearance;
            for s in fp.pad_shapes(pad) {
                ix.add(s, pad.net, pad.layers, Kind::Pad, clr, src);
            }
        }
    }
    for (a, b) in &board.outline {
        ix.add(Shape::capsule(*a, *b, 0), 0, all, Kind::Edge, board.rules.edge_clearance, Ref::None);
    }
    for (zi, z) in board.zones.iter().enumerate() {
        if let Some(k) = &z.keepout {
            if k.tracks || k.vias {
                let kind = Kind::Keepout { tracks: k.tracks, vias: k.vias };
                ix.add(Shape::poly(z.outline.clone(), 0), 0, z.layers, kind, 0, Ref::Zone(zi as u32));
            }
        }
    }
    if with_routing {
        for (i, t) in board.tracks.iter().enumerate() {
            ix.add(t.shape(), t.net, 1 << t.layer, Kind::Track, board.class_of(t.net).clearance, Ref::Track(i as u32));
        }
        for (i, v) in board.vias.iter().enumerate() {
            ix.add(v.shape(), v.net, v.layers, Kind::Via, board.class_of(v.net).clearance, Ref::Via(i as u32));
        }
    }
    ix
}
