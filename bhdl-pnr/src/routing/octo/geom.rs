//! Integer-nanometre geometry: points, rounded shapes, exact distances.

pub type Nm = i64;

pub const MM: Nm = 1_000_000;

pub fn mm(v: f64) -> Nm {
    (v * 1e6).round() as Nm
}

pub fn to_mm(v: Nm) -> f64 {
    v as f64 / 1e6
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Pt {
    pub x: Nm,
    pub y: Nm,
}

impl Pt {
    pub const fn new(x: Nm, y: Nm) -> Pt {
        Pt { x, y }
    }
    pub fn from_mm(x: f64, y: f64) -> Pt {
        Pt { x: mm(x), y: mm(y) }
    }
    pub fn dist(self, o: Pt) -> f64 {
        let dx = (self.x - o.x) as f64;
        let dy = (self.y - o.y) as f64;
        (dx * dx + dy * dy).sqrt()
    }
    /// Rotate about the origin by `deg`, using KiCad's convention
    /// (positive angles turn counter-clockwise on screen, where y points down).
    pub fn rotated(self, deg: f64) -> Pt {
        let q = deg.rem_euclid(360.0);
        if q == 0.0 {
            return self;
        }
        if q == 90.0 {
            return Pt::new(self.y, -self.x);
        }
        if q == 180.0 {
            return Pt::new(-self.x, -self.y);
        }
        if q == 270.0 {
            return Pt::new(-self.y, self.x);
        }
        let (s, c) = q.to_radians().sin_cos();
        let (x, y) = (self.x as f64, self.y as f64);
        Pt::new((x * c + y * s).round() as Nm, (-x * s + y * c).round() as Nm)
    }
}

impl std::ops::Add for Pt {
    type Output = Pt;
    fn add(self, o: Pt) -> Pt {
        Pt::new(self.x + o.x, self.y + o.y)
    }
}
impl std::ops::Sub for Pt {
    type Output = Pt;
    fn sub(self, o: Pt) -> Pt {
        Pt::new(self.x - o.x, self.y - o.y)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BBox {
    pub x0: Nm,
    pub y0: Nm,
    pub x1: Nm,
    pub y1: Nm,
}

impl BBox {
    pub fn empty() -> BBox {
        BBox { x0: Nm::MAX, y0: Nm::MAX, x1: Nm::MIN, y1: Nm::MIN }
    }
    pub fn is_empty(&self) -> bool {
        self.x0 > self.x1
    }
    pub fn of(pts: &[Pt]) -> BBox {
        let mut b = BBox::empty();
        for p in pts {
            b.add(*p);
        }
        b
    }
    pub fn add(&mut self, p: Pt) {
        self.x0 = self.x0.min(p.x);
        self.y0 = self.y0.min(p.y);
        self.x1 = self.x1.max(p.x);
        self.y1 = self.y1.max(p.y);
    }
    pub fn union(&mut self, o: &BBox) {
        if o.is_empty() {
            return;
        }
        self.x0 = self.x0.min(o.x0);
        self.y0 = self.y0.min(o.y0);
        self.x1 = self.x1.max(o.x1);
        self.y1 = self.y1.max(o.y1);
    }
    pub fn grown(&self, d: Nm) -> BBox {
        BBox { x0: self.x0 - d, y0: self.y0 - d, x1: self.x1 + d, y1: self.y1 + d }
    }
    pub fn w(&self) -> Nm {
        self.x1 - self.x0
    }
    pub fn h(&self) -> Nm {
        self.y1 - self.y0
    }
    pub fn center(&self) -> Pt {
        Pt::new((self.x0 + self.x1) / 2, (self.y0 + self.y1) / 2)
    }
    pub fn contains(&self, p: Pt) -> bool {
        p.x >= self.x0 && p.x <= self.x1 && p.y >= self.y0 && p.y <= self.y1
    }
    pub fn overlaps(&self, o: &BBox) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
}

/// A copper shape: a core (point, segment or polygon) grown by radius `r`.
/// Discs, track segments, ovals, rectangles and rounded rectangles all fit.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Disc { c: [Pt; 1], r: Nm },
    Capsule { ab: [Pt; 2], r: Nm },
    Poly { pts: Vec<Pt>, r: Nm },
}

impl Shape {
    pub fn disc(c: Pt, r: Nm) -> Shape {
        Shape::Disc { c: [c], r }
    }
    pub fn capsule(a: Pt, b: Pt, r: Nm) -> Shape {
        if a == b {
            Shape::disc(a, r)
        } else {
            Shape::Capsule { ab: [a, b], r }
        }
    }
    pub fn poly(pts: Vec<Pt>, r: Nm) -> Shape {
        match pts.len() {
            1 => Shape::disc(pts[0], r),
            2 => Shape::capsule(pts[0], pts[1], r),
            _ => Shape::Poly { pts, r },
        }
    }
    /// Rectangle of half-size (hx, hy), corner radius `rr`, rotated and moved.
    pub fn round_rect(center: Pt, hx: Nm, hy: Nm, rr: Nm, deg: f64) -> Shape {
        let rr = rr.min(hx).min(hy).max(0);
        let (ix, iy) = (hx - rr, hy - rr);
        let local: Vec<Pt> = if ix == 0 && iy == 0 {
            vec![Pt::new(0, 0)]
        } else if iy == 0 {
            vec![Pt::new(-ix, 0), Pt::new(ix, 0)]
        } else if ix == 0 {
            vec![Pt::new(0, -iy), Pt::new(0, iy)]
        } else {
            vec![Pt::new(-ix, -iy), Pt::new(ix, -iy), Pt::new(ix, iy), Pt::new(-ix, iy)]
        };
        Shape::poly(local.into_iter().map(|p| p.rotated(deg) + center).collect(), rr)
    }

    pub fn verts(&self) -> &[Pt] {
        match self {
            Shape::Disc { c, .. } => c,
            Shape::Capsule { ab, .. } => ab,
            Shape::Poly { pts, .. } => pts,
        }
    }
    pub fn radius(&self) -> Nm {
        match self {
            Shape::Disc { r, .. } | Shape::Capsule { r, .. } | Shape::Poly { r, .. } => *r,
        }
    }
    pub fn bbox(&self) -> BBox {
        BBox::of(self.verts()).grown(self.radius())
    }
    /// Gap between the two shapes' copper; negative when they overlap.
    pub fn gap(&self, o: &Shape) -> f64 {
        core_dist(self.verts(), o.verts()) - (self.radius() + o.radius()) as f64
    }
    pub fn contains(&self, p: Pt) -> bool {
        core_dist(self.verts(), &[p]) <= self.radius() as f64
    }
    pub fn moved(&self, f: impl Fn(Pt) -> Pt) -> Shape {
        match self {
            Shape::Disc { c, r } => Shape::Disc { c: [f(c[0])], r: *r },
            Shape::Capsule { ab, r } => Shape::Capsule { ab: [f(ab[0]), f(ab[1])], r: *r },
            Shape::Poly { pts, r } => Shape::Poly { pts: pts.iter().map(|p| f(*p)).collect(), r: *r },
        }
    }
}

fn cross(o: Pt, a: Pt, b: Pt) -> i128 {
    (a.x - o.x) as i128 * (b.y - o.y) as i128 - (a.y - o.y) as i128 * (b.x - o.x) as i128
}

pub fn pt_seg_dist(p: Pt, a: Pt, b: Pt) -> f64 {
    let (px, py) = ((p.x - a.x) as f64, (p.y - a.y) as f64);
    let (dx, dy) = ((b.x - a.x) as f64, (b.y - a.y) as f64);
    let len2 = dx * dx + dy * dy;
    if len2 == 0.0 {
        return (px * px + py * py).sqrt();
    }
    let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
    let (ex, ey) = (px - t * dx, py - t * dy);
    (ex * ex + ey * ey).sqrt()
}

pub fn segs_intersect(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let d1 = cross(c, d, a).signum();
    let d2 = cross(c, d, b).signum();
    let d3 = cross(a, b, c).signum();
    let d4 = cross(a, b, d).signum();
    if d1 * d2 < 0 && d3 * d4 < 0 {
        return true;
    }
    let on = |p: Pt, q: Pt, r: Pt| {
        r.x >= p.x.min(q.x) && r.x <= p.x.max(q.x) && r.y >= p.y.min(q.y) && r.y <= p.y.max(q.y)
    };
    (d1 == 0 && on(c, d, a)) || (d2 == 0 && on(c, d, b)) || (d3 == 0 && on(a, b, c)) || (d4 == 0 && on(a, b, d))
}

pub fn seg_seg_dist(a: Pt, b: Pt, c: Pt, d: Pt) -> f64 {
    if segs_intersect(a, b, c, d) {
        return 0.0;
    }
    pt_seg_dist(a, c, d).min(pt_seg_dist(b, c, d)).min(pt_seg_dist(c, a, b)).min(pt_seg_dist(d, a, b))
}

pub fn point_in_poly(p: Pt, poly: &[Pt]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) {
            let t = (p.y - a.y) as f64 / (b.y - a.y) as f64;
            let x = a.x as f64 + t * (b.x - a.x) as f64;
            if (p.x as f64) < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn edge(v: &[Pt], i: usize) -> (Pt, Pt) {
    (v[i], v[(i + 1) % v.len()])
}

fn edge_count(v: &[Pt]) -> usize {
    match v.len() {
        1 | 2 => 1,
        n => n,
    }
}

/// Distance between two cores given as vertex lists (1 = point, 2 = segment,
/// 3+ = closed simple polygon). Zero when they touch or one contains the other.
pub fn core_dist(a: &[Pt], b: &[Pt]) -> f64 {
    if a.len() == 1 && b.len() == 1 {
        return a[0].dist(b[0]);
    }
    if a.len() >= 3 && point_in_poly(b[0], a) {
        return 0.0;
    }
    if b.len() >= 3 && point_in_poly(a[0], b) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for i in 0..edge_count(a) {
        let (p, q) = edge(a, i);
        for j in 0..edge_count(b) {
            let (r, s) = edge(b, j);
            let d = seg_seg_dist(p, q, r, s);
            if d < best {
                best = d;
                if d == 0.0 {
                    return 0.0;
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_matches_kicad() {
        // In KiCad a point at +x rotated by 90 degrees ends up at -y (up on screen).
        assert_eq!(Pt::new(10, 0).rotated(90.0), Pt::new(0, -10));
        assert_eq!(Pt::new(10, 0).rotated(-90.0), Pt::new(0, 10));
        assert_eq!(Pt::new(10, 5).rotated(180.0), Pt::new(-10, -5));
    }

    #[test]
    fn gaps() {
        let a = Shape::disc(Pt::new(0, 0), 100);
        let b = Shape::capsule(Pt::new(500, -1000), Pt::new(500, 1000), 100);
        assert!((a.gap(&b) - 300.0).abs() < 1e-9);
        let r = Shape::round_rect(Pt::new(0, 0), 400, 200, 0, 0.0);
        assert!(r.contains(Pt::new(399, 199)));
        assert!(!r.contains(Pt::new(401, 0)));
        assert!((r.gap(&b) - 0.0).abs() < 1e-9);
        let rr = Shape::round_rect(Pt::new(0, 0), 400, 200, 200, 90.0);
        // An oval turned upright: 200 wide, 400 tall.
        assert!(rr.contains(Pt::new(0, 399)));
        assert!(!rr.contains(Pt::new(201, 0)));
    }

    #[test]
    fn crossing_segments_touch() {
        assert_eq!(seg_seg_dist(Pt::new(0, 0), Pt::new(10, 10), Pt::new(0, 10), Pt::new(10, 0)), 0.0);
    }
}
