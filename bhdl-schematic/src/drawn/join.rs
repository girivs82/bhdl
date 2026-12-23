//! Wires between neighbouring groups of an automatic layout.
//!
//! The automatic layout draws each group on its own and names every net
//! that leaves it. Where a net has exactly two such names on a sheet, one
//! facing right and one facing left with free paper between their groups,
//! a wire says the same thing better. Each wire is proposed and then
//! checked by the engine: it stays only when the sheet still matches the
//! netlist and reads no worse.

use std::collections::BTreeMap;

use super::brief::NetView;
use super::engine::{resolve, Dir, FlagStyle, Resolved};
use super::layout::{DrawnLayout, Pt};
use super::symbols::SymbolLibrary;

/// Most proposals tried on one board; each costs a full check.
const TRIES: usize = 120;

struct Proposal {
    sheet: usize,
    /// The two flags, as indices into the sheet's `flags` (left one first).
    flags: [usize; 2],
    from: (i32, i32),
    to: (i32, i32),
    /// Free columns between the two groups, nearest the middle first.
    tracks: Vec<i32>,
}

fn proposals(layout: &DrawnLayout, doc: &Resolved) -> Vec<Proposal> {
    let mut on_sheets: BTreeMap<&str, usize> = BTreeMap::new();
    for sheet in &doc.sheets {
        let mut nets: Vec<&str> = sheet.flags.iter().map(|f| f.net.as_str()).collect();
        nets.sort_unstable();
        nets.dedup();
        for n in nets {
            *on_sheets.entry(n).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for (si, (ls, rs)) in layout.sheets.iter().zip(&doc.sheets).enumerate() {
        if !ls.blocks.is_empty() || !ls.uses.is_empty() || ls.flags.len() != rs.flags.len() {
            continue;
        }
        let mut by_net: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (fi, f) in rs.flags.iter().enumerate() {
            by_net.entry(f.net.as_str()).or_default().push(fi);
        }
        // The group a point lies in: the smallest box around it.
        let home = |p: (i32, i32)| {
            ls.boxes
                .iter()
                .map(|b| b.rect)
                .filter(|r| r[0] <= p.0 && p.0 <= r[2] && r[1] <= p.1 && p.1 <= r[3])
                .min_by_key(|r| (r[2] - r[0]) * (r[3] - r[1]))
        };
        for (net, flags) in by_net {
            if flags.len() != 2 || on_sheets.get(net).copied().unwrap_or(0) != 1 {
                continue;
            }
            let (a, b) = (&rs.flags[flags[0]], &rs.flags[flags[1]]);
            if a.style != FlagStyle::Label || b.style != FlagStyle::Label {
                continue;
            }
            let (l, r) = match (a.dir, b.dir) {
                (Dir::Right, Dir::Left) => (0, 1),
                (Dir::Left, Dir::Right) => (1, 0),
                _ => continue,
            };
            let (fl, fr) = (flags[l], flags[r]);
            // Where each stub starts: the flag's own point.
            let from = (rs.flags[fl].at.0 - ls.flags[fl].len, rs.flags[fl].at.1);
            let to = (rs.flags[fr].at.0 + ls.flags[fr].len, rs.flags[fr].at.1);
            let (Some(ha), Some(hb)) = (home(from), home(to)) else { continue };
            if ha == hb || ha[2] >= hb[0] {
                continue;
            }
            let mid = (ha[2] + hb[0]) / 2;
            let mut tracks: Vec<i32> = (ha[2] + 1..hb[0]).collect();
            tracks.sort_by_key(|x| (x - mid).abs());
            out.push(Proposal { sheet: si, flags: [fl, fr], from, to, tracks });
        }
    }
    // Short wires first: they are the ones worth most and block least.
    out.sort_by_key(|p| (p.sheet, (p.to.0 - p.from.0).abs() + (p.to.1 - p.from.1).abs()));
    out
}

/// Replace pairs of facing net names by wires where the checker agrees.
pub fn join_neighbours(layout: DrawnLayout, view: &NetView, lib: &SymbolLibrary) -> DrawnLayout {
    let base = resolve(&layout, view, lib);
    if !base.report.errors.is_empty() {
        return layout;
    }
    let mut best = layout;
    let (mut warnings, mut crossings) = (base.report.warnings.len(), base.report.crossings);
    let mut tries = 0;
    // Flags are removed as wires are accepted, so proposals are made anew
    // after each one; `skip` holds what was tried and refused.
    let mut refused: Vec<(usize, String)> = Vec::new();
    let mut doc = base;
    'outer: loop {
        let todo = proposals(&best, &doc);
        for p in todo {
            let net = doc.sheets[p.sheet].flags[p.flags[0]].net.clone();
            if refused.contains(&(p.sheet, net.clone())) {
                continue;
            }
            for &x in p.tracks.iter().take(3) {
                if tries >= TRIES {
                    break 'outer;
                }
                tries += 1;
                let mut next = best.clone();
                let sheet = &mut next.sheets[p.sheet];
                let (a, b) = (sheet.flags[p.flags[0]].at.clone(), sheet.flags[p.flags[1]].at.clone());
                let mut wire = vec![a];
                if p.from.1 != p.to.1 {
                    wire.push(Pt::Abs([x, p.from.1]));
                    wire.push(Pt::Abs([x, p.to.1]));
                }
                wire.push(b);
                let (hi, lo) = (p.flags[0].max(p.flags[1]), p.flags[0].min(p.flags[1]));
                sheet.flags.remove(hi);
                sheet.flags.remove(lo);
                sheet.wires.push(wire);
                let tried = resolve(&next, view, lib);
                if tried.report.errors.is_empty() && tried.report.warnings.len() <= warnings && tried.report.crossings <= crossings {
                    warnings = tried.report.warnings.len();
                    crossings = tried.report.crossings;
                    best = next;
                    doc = tried;
                    continue 'outer;
                }
            }
            refused.push((p.sheet, net));
        }
        break;
    }
    best
}
