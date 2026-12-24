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

use super::detailed::is_legal;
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
            if pads.is_empty() || targets.is_empty() {
                continue;
            }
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
            let base = score(x0, y0, t0);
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
                            let c = &mut board.components[k];
                            c.x = x;
                            c.y = y;
                            c.theta = theta;
                            if is_legal(board, k) {
                                best = Some((s, x, y, theta));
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
