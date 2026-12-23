//! Alignment pass: line free parts up with their neighbours.
//!
//! A hand-placed board reads as rows and columns: on the hand-laid boards
//! surveyed, half to four fifths of the parts share a centre line with a
//! near neighbour. Analytical placement leaves parts a fraction of a
//! millimetre off each other's lines, which costs nothing electrically but
//! looks wrong and makes straight tracks between neighbours impossible.
//!
//! The pass moves a part only along one axis, only by a small distance, only
//! to a position that is still legal, and only when the wirelength it adds
//! stays small. Parts that have been lined up are pinned on that axis so
//! later moves cannot pull a row apart again.

use super::analytical::compute_hpwl;
use super::detailed::is_legal;
use crate::types::Board;

/// Furthest a part may move to join a neighbour's line, mm.
const SNAP_MM: f64 = 1.5;
/// Neighbours further apart than this (centre to centre) are not lined up, mm.
const REACH_MM: f64 = 12.0;
/// Wirelength a single move may add, as a share of the distance moved.
const WL_SHARE: f64 = 1.0;

/// Line up every part for which `movable` is true. Returns the number of
/// moves made.
pub fn align(board: &mut Board, movable: &[bool]) -> usize {
    let n = board.components.len();
    let mut pinned = vec![[false; 2]; n];
    let mut moves = 0usize;
    for _pass in 0..3 {
        let mut changed = false;
        for k in 0..n {
            if !movable.get(k).copied().unwrap_or(false) || !board.components[k].placement.is_free() {
                continue;
            }
            for axis in 0..2 {
                if pinned[k][axis] {
                    continue;
                }
                let (kx, ky) = (board.components[k].x, board.components[k].y);
                let own = if axis == 0 { kx } else { ky };
                // Nearest neighbour line on this axis. Ties go to the
                // lower index, so the result does not depend on hashing.
                let mut best: Option<(f64, usize)> = None;
                for j in 0..n {
                    if j == k || !board.components[k].shares_surface(&board.components[j]) {
                        continue;
                    }
                    let (jx, jy) = (board.components[j].x, board.components[j].y);
                    if (jx - kx).hypot(jy - ky) > REACH_MM {
                        continue;
                    }
                    let d = ((if axis == 0 { jx } else { jy }) - own).abs();
                    if d <= SNAP_MM && best.map_or(true, |(bd, _)| d < bd - 1e-9) {
                        best = Some((d, j));
                    }
                }
                let Some((d, j)) = best else { continue };
                if d < 1e-6 {
                    // Already on a neighbour's line: keep it there.
                    pinned[k][axis] = true;
                    pinned[j][axis] = true;
                    continue;
                }
                let target = if axis == 0 { board.components[j].x } else { board.components[j].y };
                let before = compute_hpwl(board);
                if axis == 0 {
                    board.components[k].x = target;
                } else {
                    board.components[k].y = target;
                }
                if is_legal(board, k) && compute_hpwl(board) <= before + WL_SHARE * d {
                    pinned[k][axis] = true;
                    pinned[j][axis] = true;
                    moves += 1;
                    changed = true;
                } else {
                    board.components[k].x = kx;
                    board.components[k].y = ky;
                }
            }
        }
        if !changed {
            break;
        }
    }
    moves
}
