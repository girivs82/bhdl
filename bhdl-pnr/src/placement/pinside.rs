//! Pin-side pass (BHDL_PNR_PINSIDE=1): set each small part beside the pin
//! it serves.
//!
//! A person places a resistor or capacitor by looking at the pads it has to
//! reach and putting it right next to them, turned so its own pads face
//! them. Analytical placement works on part centres and a bounding-box
//! wirelength, which is blind to which pad faces which pin: on the hand-laid
//! mixer no signal net needs a via, on the same parts placed analytically
//! every channel needs a dozen.
//!
//! The pass takes each free two-pad part in turn and tries the positions
//! around the pins its nets lead to, in all four quarter turns. A position
//! is scored by how far each of the part's pads is from the nearest other
//! pin of its net. The best legal position is taken when it is better than
//! the present one. Nothing else moves, so the placement stays legal.

use crate::det::HashMap;
use crate::types::{Board, ComponentId, NetId};

/// How far around a target pin positions are tried, mm.
const REACH_MM: f64 = 6.0;
/// Spacing of the tried positions, mm.
const STEP_MM: f64 = 0.5;
/// A net with more pins than this is a rail: it is everywhere, so it gets
/// a small say in where a part goes and offers no target pins.
const RAIL_PINS: usize = 8;
/// Weight of a rail pad's distance against a signal pad's.
const RAIL_WEIGHT: f64 = 0.25;
/// How many small free parts in a row a chip's signal is followed through.
const HUB_HOPS: usize = 4;
/// What one crossing of two nets' straight connections costs, in mm of
/// pad distance. Two nets that cross need a layer change somewhere; a
/// person turns or shifts the part until they do not.
const CROSS_MM: f64 = 4.0;
/// A move must shorten the part's pad distances by at least this, mm.
const MIN_GAIN_MM: f64 = 0.25;

/// Move every part for which `movable` is true. Returns the number of moves.
pub fn place(board: &mut Board, movable: &[bool]) -> usize {
    let n = board.components.len();
    let idx_of: HashMap<ComponentId, usize> =
        board.components.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let net_idx: HashMap<NetId, usize> =
        board.nets.iter().enumerate().map(|(i, nt)| (nt.id, i)).collect();
    // Small parts, in a fixed order: fewest-pin nets first, so a part tied
    // to one particular pin claims its place before a part that could sit
    // anywhere along a rail.
    let mut order: Vec<usize> = (0..n)
        .filter(|&k| {
            let c = &board.components[k];
            movable.get(k).copied().unwrap_or(false)
                && c.placement.is_free()
                && c.pins.iter().filter(|p| !p.unplaced).count() == 2
        })
        .collect();
    let tightness = |k: usize| -> usize {
        board.components[k]
            .pins
            .iter()
            .filter_map(|p| p.net.and_then(|id| net_idx.get(&id)))
            .map(|&ni| board.nets[ni].pins.len())
            .min()
            .unwrap_or(usize::MAX)
    };
    order.sort_by_key(|&k| (tightness(k), k));

    let mut moves = 0usize;
    for _pass in 0..3 {
        let mut changed = false;
        for &k in &order {
            // Positions of every other pin of this part's nets, per pad.
            struct Pad {
                dx: f64,
                dy: f64,
                weight: f64,
                others: Vec<(f64, f64)>,
            }
            let mut pads: Vec<Pad> = Vec::new();
            let mut targets: Vec<(f64, f64)> = Vec::new();
            for pin in board.components[k].pins.iter().filter(|p| !p.unplaced) {
                let Some(&ni) = pin.net.and_then(|id| net_idx.get(&id)) else { continue };
                let net = &board.nets[ni];
                let rail = net.pins.len() > RAIL_PINS;
                let mut others: Vec<(f64, f64)> = Vec::new();
                for &(cid, pid) in &net.pins {
                    let Some(&ci) = idx_of.get(&cid) else { continue };
                    if ci == k {
                        continue;
                    }
                    let c = &board.components[ci];
                    let Some(op) = c.pins.iter().find(|p| p.pin_id == pid && !p.unplaced) else {
                        continue;
                    };
                    let (co, sn) = (c.theta.cos(), c.theta.sin());
                    others.push((c.x + op.dx * co - op.dy * sn, c.y + op.dx * sn + op.dy * co));
                }
                if others.is_empty() {
                    continue;
                }
                if !rail {
                    targets.extend(others.iter().copied());
                }
                pads.push(Pad {
                    dx: pin.dx,
                    dy: pin.dy,
                    weight: if rail { RAIL_WEIGHT } else { 1.0 },
                    others,
                });
            }
            if pads.is_empty() {
                continue;
            }
            if targets.is_empty() {
                // Every pad is on a rail: a supply capacitor. It belongs
                // beside a part with three or more pads that has pins on
                // all of its rails (the chip it decouples, or the supply
                // entry), and beside the one that has the fewest such
                // capacitors already, so each chip gets its own. Its
                // pads are then measured to that part's pins only, at
                // full weight.
                let my_nets: Vec<usize> = board.components[k]
                    .pins
                    .iter()
                    .filter(|p| !p.unplaced)
                    .filter_map(|p| p.net.and_then(|id| net_idx.get(&id)).copied())
                    .collect();
                let rail_only = |ci: usize| -> bool {
                    let c = &board.components[ci];
                    let placed: Vec<_> = c.pins.iter().filter(|p| !p.unplaced).collect();
                    placed.len() == 2
                        && placed.iter().all(|p| {
                            p.net
                                .and_then(|id| net_idx.get(&id))
                                .map_or(false, |ni| my_nets.contains(ni))
                        })
                };
                // (hub index, its pins on my nets as (net index, x, y))
                let mut hubs: Vec<(usize, Vec<(usize, f64, f64)>)> = Vec::new();
                for (ci, c) in board.components.iter().enumerate() {
                    if ci == k || c.pins.iter().filter(|p| !p.unplaced).count() < 3 {
                        continue;
                    }
                    let (co, sn) = (c.theta.cos(), c.theta.sin());
                    let on: Vec<(usize, f64, f64)> = c
                        .pins
                        .iter()
                        .filter(|p| !p.unplaced)
                        .filter_map(|p| {
                            let ni = *p.net.and_then(|id| net_idx.get(&id))?;
                            my_nets.contains(&ni).then(|| {
                                (ni, c.x + p.dx * co - p.dy * sn, c.y + p.dx * sn + p.dy * co)
                            })
                        })
                        .collect();
                    if my_nets.iter().all(|ni| on.iter().any(|o| o.0 == *ni)) {
                        hubs.push((ci, on));
                    }
                }
                let served = |on: &[(usize, f64, f64)]| -> usize {
                    (0..n)
                        .filter(|&ci| ci != k && rail_only(ci))
                        .filter(|&ci| {
                            let c = &board.components[ci];
                            on.iter().any(|&(_, x, y)| (c.x - x).hypot(c.y - y) <= REACH_MM)
                        })
                        .count()
                };
                let counts: Vec<usize> = hubs.iter().map(|h| served(&h.1)).collect();
                let Some(&least) = counts.iter().min() else { continue };
                let mut hub_pins: Vec<(usize, f64, f64)> = Vec::new();
                for (h, _) in hubs.iter().zip(&counts).filter(|(_, &cnt)| cnt == least) {
                    hub_pins.extend(h.1.iter().copied());
                }
                let mut pi = 0usize;
                for pin in board.components[k].pins.iter().filter(|p| !p.unplaced) {
                    let Some(&ni) = pin.net.and_then(|id| net_idx.get(&id)) else { continue };
                    // `pads` holds only pins whose net has another pin;
                    // match by offset to stay in step with it.
                    let Some(pad) = pads.get_mut(pi) else { break };
                    if (pad.dx - pin.dx).abs() > 1e-12 || (pad.dy - pin.dy).abs() > 1e-12 {
                        continue;
                    }
                    pi += 1;
                    let mine: Vec<(f64, f64)> =
                        hub_pins.iter().filter(|h| h.0 == ni).map(|h| (h.1, h.2)).collect();
                    if !mine.is_empty() {
                        pad.others = mine;
                        pad.weight = 1.0;
                    }
                }
                targets.extend(hub_pins.iter().map(|h| (h.1, h.2)));
                if targets.is_empty() {
                    continue;
                }
            }
            // Straight connections of every other signal net as they
            // stand now (shortest tree over the net's pins), to count
            // what this part's own connections would cross.
            let my_net_idx: Vec<usize> = board.components[k]
                .pins
                .iter()
                .filter_map(|p| p.net.and_then(|id| net_idx.get(&id)).copied())
                .collect();
            let mut wires: Vec<((f64, f64), (f64, f64))> = Vec::new();
            for (ni, net) in board.nets.iter().enumerate() {
                if my_net_idx.contains(&ni) || net.pins.len() > RAIL_PINS || net.pins.len() < 2 {
                    continue;
                }
                let pts: Vec<(f64, f64)> = net
                    .pins
                    .iter()
                    .filter_map(|&(cid, pid)| {
                        let c = &board.components[*idx_of.get(&cid)?];
                        let op = c.pins.iter().find(|p| p.pin_id == pid && !p.unplaced)?;
                        let (co, sn) = (c.theta.cos(), c.theta.sin());
                        Some((c.x + op.dx * co - op.dy * sn, c.y + op.dx * sn + op.dy * co))
                    })
                    .collect();
                if pts.len() < 2 {
                    continue;
                }
                let mut in_tree = vec![false; pts.len()];
                in_tree[0] = true;
                for _ in 1..pts.len() {
                    let mut pick: Option<(f64, usize, usize)> = None;
                    for (a, pa) in pts.iter().enumerate().filter(|(a, _)| in_tree[*a]) {
                        for (b, pb) in pts.iter().enumerate().filter(|(b, _)| !in_tree[*b]) {
                            let d = (pa.0 - pb.0).hypot(pa.1 - pb.1);
                            if pick.map_or(true, |m| d < m.0) {
                                pick = Some((d, a, b));
                            }
                        }
                    }
                    let Some((_, a, b)) = pick else { break };
                    in_tree[b] = true;
                    wires.push((pts[a], pts[b]));
                }
            }
            let crosses = |a: (f64, f64), b: (f64, f64)| -> usize {
                let side = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| {
                    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
                };
                wires
                    .iter()
                    .filter(|&&(c, d)| {
                        side(a, b, c) * side(a, b, d) < 0.0 && side(c, d, a) * side(c, d, b) < 0.0
                    })
                    .count()
            };
            let crossings = |x: f64, y: f64, theta: f64| -> usize {
                let (co, sn) = (theta.cos(), theta.sin());
                pads.iter()
                    .filter(|p| p.weight >= 1.0)
                    .map(|p| {
                        let (px, py) = (x + p.dx * co - p.dy * sn, y + p.dx * sn + p.dy * co);
                        let near = p.others.iter().copied().min_by(|u, v| {
                            (u.0 - px).hypot(u.1 - py).total_cmp(&(v.0 - px).hypot(v.1 - py))
                        });
                        near.map_or(0, |o| crosses((px, py), o))
                    })
                    .sum()
            };
            let score = |x: f64, y: f64, theta: f64| -> f64 {
                let (co, sn) = (theta.cos(), theta.sin());
                pads.iter()
                    .map(|p| {
                        let (px, py) = (x + p.dx * co - p.dy * sn, y + p.dx * sn + p.dy * co);
                        let d = p
                            .others
                            .iter()
                            .map(|&(ox, oy)| (ox - px).hypot(oy - py))
                            .fold(f64::INFINITY, f64::min);
                        d * p.weight
                    })
                    .sum()
            };
            let (x0, y0, t0) = {
                let c = &board.components[k];
                (c.x, c.y, c.theta)
            };
            // A seat that crowds a drilled pin against a surface pad costs
            // as much as a few millimetres of connection: taken only when
            // nothing roomier is about as good.
            let crowd = |b: &Board| if iron_room(b, k, &[]) { 0.0 } else { IRON_COST_MM };
            // A part left on an illegal seat (the legalizer's last resort
            // can leave bodies touching) takes the best legal one.
            let base = if is_legal(board, k) {
                score(x0, y0, t0) + CROSS_MM * crossings(x0, y0, t0) as f64 + crowd(board)
            } else {
                f64::INFINITY
            };
            let mut best: Option<(f64, f64, f64, f64)> = None;
            let steps = (REACH_MM / STEP_MM).round() as i64;
            let half_pi = std::f64::consts::FRAC_PI_2;
            for &(tx, ty) in &targets {
                for iy in -steps..=steps {
                    for ix in -steps..=steps {
                        let (x, y) = (tx + ix as f64 * STEP_MM, ty + iy as f64 * STEP_MM);
                        for q in 0..4 {
                            let theta = q as f64 * half_pi;
                            let s = score(x, y, theta);
                            if s > base - MIN_GAIN_MM
                                || best.map_or(false, |b| s >= b.0 - 1e-9)
                            {
                                continue;
                            }
                            let s = s + CROSS_MM * crossings(x, y, theta) as f64;
                            if s > base - MIN_GAIN_MM
                                || best.map_or(false, |b| s >= b.0 - 1e-9)
                            {
                                continue;
                            }
                            let c = &mut board.components[k];
                            c.x = x;
                            c.y = y;
                            c.theta = theta;
                            if is_legal(board, k) {
                                let s = s + crowd(board);
                                if s <= base - MIN_GAIN_MM
                                    && best.map_or(true, |b| s < b.0 - 1e-9)
                                {
                                    best = Some((s, x, y, theta));
                                }
                            }
                        }
                    }
                }
            }
            let c = &mut board.components[k];
            match best {
                Some((_, x, y, theta)) => {
                    c.x = x;
                    c.y = y;
                    c.theta = theta;
                    moves += 1;
                    changed = true;
                }
                None => {
                    c.x = x0;
                    c.y = y0;
                    c.theta = t0;
                }
            }
        }
        if !changed {
            break;
        }
    }
    moves
}

/// A seat is legal when the detailed placer's test passes and the
/// part's pads do not reach into the pad box of another part on its
/// face: trial selection counts such a pair as an illegal placement
/// and ranks the whole layout below every one without (mixer seed 7:
/// a layout with 27 vias lost to one with 45 on four such pairs made
/// here).
fn is_legal(board: &Board, k: usize) -> bool {
    is_legal_among(board, k, &[])
}

/// A seat for a chip: the small free parts (`skip`) do not hold a place
/// against it, they are seated again around it afterwards. Counting them
/// left no room beside a processor for its own crystal (Arduino Uno: the
/// decoupling capacitors filled every side, the crystal stayed 16 to
/// 38 mm away).
fn is_legal_among(board: &Board, k: usize, skip: &[bool]) -> bool {
    if !super::detailed::is_legal_among(board, k, skip) {
        return false;
    }
    let pad_clear = board.config.min_spacing_mm;
    let (ax0, ay0, ax1, ay1) = crate::legalization::pad_bbox(board, k);
    (0..board.components.len()).all(|j| {
        if j == k
            || skip.get(j).copied().unwrap_or(false)
            || !board.components[k].shares_surface(&board.components[j])
        {
            return true;
        }
        let (bx0, by0, bx1, by1) = crate::legalization::pad_bbox(board, j);
        ax0 >= bx1 + pad_clear
            || bx0 >= ax1 + pad_clear
            || ay0 >= by1 + pad_clear
            || by0 >= ay1 + pad_clear
    })
}

/// Room kept between a surface pad of a chip and a drilled pad of another
/// part when the chip is seated, mm, edge to edge. A through-hole part
/// stands tall beside the chip and its pin is soldered by hand; at the
/// courtyard minimum the chip's pins are hard to reach (mixer: a
/// capacitor's pin 0.75 mm from the end of an op-amp pad).
const HUB_IRON_MM: f64 = 1.5;
/// What a small part's seat inside that room costs, in mm of connection.
const IRON_COST_MM: f64 = 3.0;

fn iron_room(board: &Board, k: usize, skip: &[bool]) -> bool {
    let pads = |ci: usize, drilled: bool| -> Vec<(f64, f64, f64)> {
        let c = &board.components[ci];
        let (co, sn) = (c.theta.cos(), c.theta.sin());
        c.pins
            .iter()
            .filter(|p| !p.unplaced)
            .filter_map(|p| {
                let pad = p.pad.as_ref()?;
                if pad.drill_mm.is_some() != drilled {
                    return None;
                }
                // A circle that holds the pad: generous for a long pad's
                // sides, exact for its ends and for round pads.
                Some((c.x + p.dx * co - p.dy * sn, c.y + p.dx * sn + p.dy * co, pad.width_mm.max(pad.height_mm) / 2.0))
            })
            .collect()
    };
    // Both ways round: this part's surface pads against the others'
    // drilled pads, and its drilled pads against their surface pads.
    let (flat, drilled) = (pads(k, false), pads(k, true));
    if flat.is_empty() && drilled.is_empty() {
        return true;
    }
    for ci in 0..board.components.len() {
        if ci == k || skip.get(ci).copied().unwrap_or(false) {
            continue;
        }
        let c = &board.components[ci];
        if (c.x - board.components[k].x).hypot(c.y - board.components[k].y) > 40.0 {
            continue;
        }
        for (mine, theirs) in [(&flat, pads(ci, true)), (&drilled, pads(ci, false))] {
            if mine.is_empty() {
                continue;
            }
            for (tx, ty, tr) in theirs {
                if mine.iter().any(|&(x, y, r)| (x - tx).hypot(y - ty) < r + tr + HUB_IRON_MM) {
                    return false;
                }
            }
        }
    }
    true
}

/// How far a part that is already well placed may step aside for its small parts, mm.
const HUB_LOCAL_MM: f64 = 6.0;
/// How many of the best-reach spots are tried out with the small parts seated.
const HUB_SHORTLIST: usize = 12;

/// Length of the straight connections (a spanning tree per net) of the
/// given nets, plus `CROSS_MM` for each crossing between two of them.
fn local_cost(board: &Board, nets: &[usize], idx_of: &HashMap<ComponentId, usize>) -> f64 {
    let mut edges: Vec<(usize, (f64, f64), (f64, f64))> = Vec::new();
    let mut total = 0.0;
    for &ni in nets {
        let mut pts: Vec<(f64, f64)> = Vec::new();
        for &(cid, pid) in &board.nets[ni].pins {
            let Some(&ci) = idx_of.get(&cid) else { continue };
            let c = &board.components[ci];
            let Some(p) = c.pins.iter().find(|p| p.pin_id == pid && !p.unplaced) else { continue };
            let (co, sn) = (c.theta.cos(), c.theta.sin());
            pts.push((c.x + p.dx * co - p.dy * sn, c.y + p.dx * sn + p.dy * co));
        }
        if pts.len() < 2 {
            continue;
        }
        let mut in_tree = vec![false; pts.len()];
        let mut dist: Vec<(f64, usize)> = pts.iter().map(|p| ((p.0 - pts[0].0).hypot(p.1 - pts[0].1), 0)).collect();
        in_tree[0] = true;
        for _ in 1..pts.len() {
            let Some(j) = (0..pts.len()).filter(|&j| !in_tree[j]).min_by(|&a, &b| dist[a].0.total_cmp(&dist[b].0)) else { break };
            in_tree[j] = true;
            total += dist[j].0;
            edges.push((ni, pts[dist[j].1], pts[j]));
            for q in 0..pts.len() {
                let d = (pts[q].0 - pts[j].0).hypot(pts[q].1 - pts[j].1);
                if !in_tree[q] && d < dist[q].0 {
                    dist[q] = (d, j);
                }
            }
        }
    }
    let side = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    for i in 0..edges.len() {
        for j in i + 1..edges.len() {
            let (n1, a, b) = edges[i];
            let (n2, c, d) = edges[j];
            if n1 != n2 && side(a, b, c) * side(a, b, d) < -1e-9 && side(c, d, a) * side(c, d, b) < -1e-9 {
                total += CROSS_MM;
            }
        }
    }
    total
}

/// Spacing of the positions tried for a hub, mm.
const HUB_STEP_MM: f64 = 1.0;
/// A hub moves only for at least this much shorter reach, mm.
const HUB_MIN_GAIN_MM: f64 = 3.0;
/// ...and only when the reach falls to this fraction of what it was. The
/// measure sees a part of the picture (pins with a target), so it overrules
/// the analytical solve only where that solve is plainly off: a 20% gain
/// on a microcontroller made the board worse (STM32 node: crossings 26 to
/// 45), the mixer's master op-amp in the far corner is a 5x case.
const HUB_MAX_RATIO: f64 = 0.5;

/// Seat each free part with three or more pads (a chip) where its pins are
/// closest to the fixed or many-pad parts they lead to. Returns the number
/// of moves.
///
/// A person places the big parts first, by what they talk to: connectors,
/// other chips, the supply entry. Two things make a wirelength sum blind to
/// that. The small parts around a chip hold it where it is (each is "the
/// nearest pin" of its net), and a rail has a pin near every spot on the
/// board, so the supply pulls nowhere. Here the small free parts are looked
/// through (a pin's target is the many-pad part on the far side of the
/// resistor), and a rail pin's target is the nearest many-pad part on that
/// rail. The small parts follow in [`place`].
pub fn place_hubs(board: &mut Board, movable: &[bool]) -> usize {
    let n = board.components.len();
    let idx_of: HashMap<ComponentId, usize> =
        board.components.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let net_idx: HashMap<NetId, usize> =
        board.nets.iter().enumerate().map(|(i, nt)| (nt.id, i)).collect();
    let placed_pins = |k: usize| board.components[k].pins.iter().filter(|p| !p.unplaced).count();
    let is_movable = |k: usize| {
        movable.get(k).copied().unwrap_or(false) && board.components[k].placement.is_free()
    };
    // A small free part: it follows its chip, so it anchors nothing.
    let small: Vec<bool> = (0..n).map(|k| is_movable(k) && placed_pins(k) == 2).collect();
    let mut hubs: Vec<usize> = (0..n).filter(|&k| is_movable(k) && placed_pins(k) >= 3).collect();
    hubs.sort_by_key(|&k| (std::cmp::Reverse(placed_pins(k)), k));
    let (bw, bh) = (board.config.outline.width(), board.config.outline.height());

    let mut moves = 0usize;
    for &k in &hubs {
        // Per hub pin: its offset and the anchor pins it leads to.
        let pin_pos = |ci: usize, pid| -> Option<(f64, f64)> {
            let c = &board.components[ci];
            let op = c.pins.iter().find(|p| p.pin_id == pid && !p.unplaced)?;
            let (co, sn) = (c.theta.cos(), c.theta.sin());
            Some((c.x + op.dx * co - op.dy * sn, c.y + op.dx * sn + op.dy * co))
        };
        let mut pins: Vec<(f64, f64, f64, Vec<(f64, f64)>)> = Vec::new();
        for pin in board.components[k].pins.iter().filter(|p| !p.unplaced) {
            let Some(&ni) = pin.net.and_then(|id| net_idx.get(&id)) else { continue };
            let net = &board.nets[ni];
            let rail = net.pins.len() > RAIL_PINS;
            let mut targets: Vec<(f64, f64)> = Vec::new();
            if rail {
                for &(cid, pid) in &net.pins {
                    let Some(&ci) = idx_of.get(&cid) else { continue };
                    if ci != k && !small[ci] {
                        targets.extend(pin_pos(ci, pid));
                    }
                }
            } else {
                // Follow the signal through small free parts (they will
                // follow this part, so they anchor nothing) to the pins
                // of parts that stay: an output that reaches its jack
                // through a resistor and a capacitor leads to the jack.
                let mut seen_nets: Vec<usize> = vec![ni];
                let mut frontier: Vec<usize> = vec![ni];
                for _hop in 0..HUB_HOPS {
                    let mut next: Vec<usize> = Vec::new();
                    for &nj in &frontier {
                        for &(cid, pid) in &board.nets[nj].pins {
                            let Some(&ci) = idx_of.get(&cid) else { continue };
                            if ci == k {
                                continue;
                            }
                            if !small[ci] {
                                targets.extend(pin_pos(ci, pid));
                                continue;
                            }
                            for other in board.components[ci].pins.iter().filter(|p| !p.unplaced && p.pin_id != pid) {
                                let Some(&nn) = other.net.and_then(|id| net_idx.get(&id)) else { continue };
                                if board.nets[nn].pins.len() > RAIL_PINS || seen_nets.contains(&nn) {
                                    continue;
                                }
                                // A net that comes back to this part is
                                // its own feedback loop, judged on its
                                // own pin; it leads nowhere new.
                                let hub_id = board.components[k].id;
                                if board.nets[nn].pins.iter().any(|&(c2, _)| c2 == hub_id) {
                                    continue;
                                }
                                seen_nets.push(nn);
                                next.push(nn);
                            }
                        }
                    }
                    if !targets.is_empty() || next.is_empty() {
                        break;
                    }
                    frontier = next;
                }
            }
            log::debug!(
                "hub '{}' pin on '{}' (rail {rail}): {} target(s) {:?}",
                board.components[k].refdes,
                net.name,
                targets.len(),
                targets.iter().take(6).map(|t| (t.0.round(), t.1.round())).collect::<Vec<_>>()
            );
            if !targets.is_empty() {
                // A rail pin finds a target beside every chip on the
                // board, so it says little about where this part
                // belongs; its signal pins say it (mixer seed 123: the
                // master op-amp went to the far side from its jack,
                // 46 mm of reach against 50, on rail pins alone).
                pins.push((pin.dx, pin.dy, if rail { RAIL_WEIGHT } else { 1.0 }, targets));
            }
        }
        // Judged on too few of its pins, a part would be moved blind.
        // Only pads on a net count: a crystal's or a connector's unused
        // pads lead nowhere and say nothing (Arduino Uno: the crystal has
        // three connected pads of eight, was never judged, and stayed
        // 38 mm from its processor).
        let connected = board.components[k].pins.iter().filter(|p| !p.unplaced && p.net.is_some()).count();
        if pins.is_empty() || 2 * pins.len() < connected {
            log::debug!(
                "hub '{}' not judged: {} of {} connected pin(s) lead somewhere",
                board.components[k].refdes, pins.len(), connected
            );
            continue;
        }
        let score = |x: f64, y: f64, theta: f64| -> f64 {
            let (co, sn) = (theta.cos(), theta.sin());
            pins.iter()
                .map(|(dx, dy, w, targets)| {
                    let (px, py) = (x + dx * co - dy * sn, y + dx * sn + dy * co);
                    w * targets
                        .iter()
                        .map(|&(tx, ty)| (tx - px).hypot(ty - py))
                        .fold(f64::INFINITY, f64::min)
                })
                .sum()
        };
        let (x0, y0, t0) = {
            let c = &board.components[k];
            (c.x, c.y, c.theta)
        };
        let base = if is_legal(board, k) { score(x0, y0, t0) } else { f64::INFINITY };
        log::debug!(
            "hub '{}' stands at ({x0:.1},{y0:.1}), reach {base:.1} mm over {} of {connected} pin(s)",
            board.components[k].refdes, pins.len()
        );
        let mut best: Option<(f64, f64, f64, f64)> = None;
        let mut cands: Vec<(f64, f64, f64, f64)> = Vec::new();
        // Spots close by with about the same reach: the part stays in its
        // neighbourhood, but another turn or a step aside may let its
        // small parts sit on the right sides.
        let mut near: Vec<(f64, f64, f64, f64)> = Vec::new();
        let half_pi = std::f64::consts::FRAC_PI_2;
        let (nx, ny) = ((bw / HUB_STEP_MM) as i64, (bh / HUB_STEP_MM) as i64);
        for iy in 0..=ny {
            for ix in 0..=nx {
                let (x, y) = (ix as f64 * HUB_STEP_MM, iy as f64 * HUB_STEP_MM);
                for q in 0..4 {
                    let theta = q as f64 * half_pi;
                    let s = score(x, y, theta);
                    if s > base - HUB_MIN_GAIN_MM || s > base * HUB_MAX_RATIO {
                        if (x - x0).hypot(y - y0) <= HUB_LOCAL_MM
                            && s <= base + HUB_MIN_GAIN_MM
                            && !(near.len() >= HUB_SHORTLIST && near.last().map_or(false, |b| s >= b.0 - 1e-9))
                        {
                            let c = &mut board.components[k];
                            c.x = x;
                            c.y = y;
                            c.theta = theta;
                            if is_legal(board, k) && iron_room(board, k, &small) {
                                let at = near.partition_point(|b| b.0 <= s);
                                near.insert(at, (s, x, y, theta));
                                near.truncate(HUB_SHORTLIST);
                            }
                        }
                        continue;
                    }
                    // Worth a legality test only if it could make the short list.
                    if cands.len() >= HUB_SHORTLIST && cands.last().map_or(false, |b| s >= b.0 - 1e-9) {
                        continue;
                    }
                    let c = &mut board.components[k];
                    c.x = x;
                    c.y = y;
                    c.theta = theta;
                    // A far better spot may be one its small parts hold now.
                    if is_legal_among(board, k, &small) && iron_room(board, k, &small) {
                        let at = cands.partition_point(|b| b.0 <= s);
                        cands.insert(at, (s, x, y, theta));
                        cands.truncate(HUB_SHORTLIST);
                        if best.map_or(true, |b| s < b.0 - 1e-9) {
                            best = Some((s, x, y, theta));
                        }
                    }
                }
            }
        }
        // The reach says where the part belongs; which of the good spots
        // and which turn is decided by its small parts. Seat them around
        // each short-listed spot and keep the one whose connections come
        // out shortest and least crossed (mixer master op-amp: at the
        // spot with the best reach its resistors ended on the wrong
        // sides and the tracks wrapped round them).
        // Without a far better spot the part stays in its neighbourhood,
        // and the present seat competes with the ones around it.
        let stay = cands.is_empty();
        if stay {
            cands = near;
            cands.push((base, x0, y0, t0));
        }
        if cands.len() > 1 {
            let hub_id = board.components[k].id;
            let mut local: Vec<usize> = Vec::new();
            for (ni, net) in board.nets.iter().enumerate() {
                if net.pins.len() > RAIL_PINS {
                    continue;
                }
                let touches = net.pins.iter().any(|&(cid, _)| {
                    cid == hub_id
                        || idx_of.get(&cid).map_or(false, |&ci| {
                            small[ci]
                                && board.components[ci].pins.iter().any(|p| {
                                    p.net.and_then(|id| net_idx.get(&id)).map_or(false, |&nj| {
                                        board.nets[nj].pins.len() <= RAIL_PINS
                                            && board.nets[nj].pins.iter().any(|&(c2, _)| c2 == hub_id)
                                    })
                                })
                        })
                });
                if touches {
                    local.push(ni);
                }
            }
            let mut pick: Option<(f64, (f64, f64, f64, f64))> = None;
            for &cand in &cands {
                let mut trial = board.clone();
                {
                    let c = &mut trial.components[k];
                    c.x = cand.1;
                    c.y = cand.2;
                    c.theta = cand.3;
                }
                place(&mut trial, movable);
                let cost = local_cost(&trial, &local, &idx_of);
                log::debug!(
                    "hub '{}' at ({:.1},{:.1}) turn {:.0}: reach {:.1} mm, with small parts {:.1} mm",
                    board.components[k].refdes, cand.1, cand.2, cand.3.to_degrees(), cand.0, cost
                );
                if pick.map_or(true, |p| cost < p.0 - 1e-9) {
                    pick = Some((cost, cand));
                }
            }
            if let Some((_, cand)) = pick {
                let same = (cand.1 - x0).abs() < 1e-9 && (cand.2 - y0).abs() < 1e-9 && (cand.3 - t0).abs() < 1e-9;
                best = if same { None } else { Some(cand) };
            }
        } else if stay {
            best = None;
        }
        let c = &mut board.components[k];
        match best {
            Some((sc, x, y, theta)) => {
                c.x = x;
                c.y = y;
                c.theta = theta;
                moves += 1;
                log::info!(
                    "Pin-side hub '{}': ({x0:.1},{y0:.1}) -> ({x:.1},{y:.1}), pin reach {base:.1} -> {sc:.1} mm over {} pin(s)",
                    c.refdes, pins.len()
                );
            }
            None => {
                c.x = x0;
                c.y = y0;
                c.theta = t0;
            }
        }
    }
    moves
}
