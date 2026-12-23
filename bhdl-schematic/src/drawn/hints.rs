//! Layout hints — the judgement calls of a drawing, without the drawing.
//!
//! The automatic layout ([`super::auto`]) decides everything by rule. Some
//! of those decisions need to know what the circuit is for: which parts
//! belong on a sheet together and in what order, which side of an IC a pin
//! reads best on, which net is really a supply, whose decoupling a
//! capacitor is, what a net should be called. A hints file states those and
//! nothing else — no coordinates, no wires. The layout still draws by rule
//! and the checker still proves the result, so a hint can make a drawing
//! read better or worse but never make it wrong.
//!
//! That keeps the file small enough for a person to write by hand, or for
//! a small language model: [`prompt`] writes the request to give one.
//! Anything in a hints file that does not fit the board is reported and
//! ignored.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::brief::NetView;
use super::layout::DrawnLayout;

/// A hints file, as written.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Hints {
    /// Sheets, in order; on each, its main parts left to right. Parts not
    /// named are sorted onto further sheets by rule.
    pub sheets: Vec<SheetHint>,
    /// `"U1.RESET": "left"` — the side of its IC a pin is drawn on.
    pub sides: BTreeMap<String, String>,
    /// Nets to draw as supply rails although the board does not declare them.
    pub rails: Vec<String>,
    /// Nets to draw as ground although the board does not declare them.
    pub grounds: Vec<String>,
    /// `"C7": "U3"` — the part a decoupling capacitor belongs to.
    pub decouples: BTreeMap<String, String>,
    /// `"auto_r1_2": "DISCHARGE"` — the name a net is shown under.
    pub names: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SheetHint {
    pub title: String,
    pub parts: Vec<String>,
}

/// Hints checked against a board: every name is an instance, pin or net
/// that exists.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    pub sheets: Vec<(String, Vec<String>)>,
    /// (instance, pin) → -1 left, +1 right.
    pub sides: BTreeMap<(String, String), i32>,
    pub rails: BTreeSet<String>,
    pub grounds: BTreeSet<String>,
    pub decouples: BTreeMap<String, String>,
    pub names: BTreeMap<String, String>,
    /// What was ignored, and why.
    pub notes: Vec<String>,
}

impl Hints {
    /// Read a hints file. A model's answer often wraps the JSON in prose or
    /// a code fence: the outermost `{ … }` is what is read.
    pub fn parse(text: &str) -> Result<Hints, String> {
        let (Some(a), Some(b)) = (text.find('{'), text.rfind('}')) else {
            return Err("no JSON object found".into());
        };
        if b < a {
            return Err("no JSON object found".into());
        }
        serde_json::from_str(&text[a..=b]).map_err(|e| e.to_string())
    }

    /// Check every name against the board; keep what fits.
    pub fn apply(&self, view: &NetView) -> Applied {
        let mut out = Applied::default();
        let part = |name: &str| -> Option<String> {
            if view.instances.contains_key(name) {
                return Some(name.to_string());
            }
            let mut hits = view.instances.iter().filter(|(_, i)| i.refdes.eq_ignore_ascii_case(name)).map(|(n, _)| n.clone());
            match (hits.next(), hits.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        };
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (k, sheet) in self.sheets.iter().enumerate() {
            let mut parts = Vec::new();
            for p in &sheet.parts {
                match part(p) {
                    Some(inst) if seen.insert(inst.clone()) => parts.push(inst),
                    Some(_) => out.notes.push(format!("sheets[{k}]: part \"{p}\" is already on an earlier sheet")),
                    None => out.notes.push(format!("sheets[{k}]: no part \"{p}\" on the board")),
                }
            }
            if parts.is_empty() {
                out.notes.push(format!("sheets[{k}] \"{}\": no parts, left out", sheet.title));
                continue;
            }
            let title = if sheet.title.trim().is_empty() { format!("Sheet {}", k + 1) } else { sheet.title.trim().to_string() };
            out.sheets.push((title, parts));
        }
        for (pin, side) in &self.sides {
            let s = match side.to_ascii_lowercase().as_str() {
                "left" => -1,
                "right" => 1,
                _ => {
                    out.notes.push(format!("sides: \"{pin}\": side \"{side}\" is not left or right"));
                    continue;
                }
            };
            // The part's name may itself contain dots: try every split.
            let found = pin.match_indices('.').find_map(|(at, _)| {
                let inst = part(&pin[..at])?;
                let p = &pin[at + 1..];
                view.instances[&inst].pins.contains_key(p).then(|| (inst, p.to_string()))
            });
            match found {
                Some(key) => {
                    out.sides.insert(key, s);
                }
                None => out.notes.push(format!("sides: no pin \"{pin}\" on the board")),
            }
        }
        for (list, into, what) in [(&self.rails, &mut out.rails, "rails"), (&self.grounds, &mut out.grounds, "grounds")] {
            for n in list {
                if view.nets.contains_key(n) {
                    into.insert(n.clone());
                } else {
                    out.notes.push(format!("{what}: no net \"{n}\" on the board"));
                }
            }
        }
        for (cap, owner) in &self.decouples {
            match (part(cap), part(owner)) {
                (Some(c), Some(o)) if c != o => {
                    out.decouples.insert(c, o);
                }
                _ => out.notes.push(format!("decouples: \"{cap}\": \"{owner}\" — both must be parts on the board")),
            }
        }
        let mut taken: BTreeSet<String> = view.nets.keys().cloned().collect();
        for (net, shown) in &self.names {
            let shown = shown.trim();
            if !view.nets.contains_key(net) {
                out.notes.push(format!("names: no net \"{net}\" on the board"));
            } else if shown.is_empty() || taken.contains(shown) {
                out.notes.push(format!("names: \"{net}\": the name \"{shown}\" is empty or already a net's name"));
            } else {
                taken.insert(shown.to_string());
                out.names.insert(net.clone(), shown.to_string());
            }
        }
        out
    }
}

/// The request to give a language model (or a person) for a hints file:
/// what to decide, the format, the board, and what the rules chose.
pub fn prompt(view: &NetView, automatic: &DrawnLayout) -> String {
    let mut s = String::new();
    s.push_str(
        "You are helping to draw the schematic of an electronic board so that it reads the way an engineer would draw it.\n\
         A program places every part and wire and checks the result against the netlist. You do NOT give coordinates or wires.\n\
         You make the judgement calls the program cannot, and write them as one JSON object:\n\n\
         {\n\
         \x20 \"sheets\": [ { \"title\": \"<what this sheet does>\", \"parts\": [\"<part>\", ...] } ],\n\
         \x20 \"sides\": { \"<part>.<pin>\": \"left\" | \"right\" },\n\
         \x20 \"rails\": [\"<net>\"],\n\
         \x20 \"grounds\": [\"<net>\"],\n\
         \x20 \"decouples\": { \"<capacitor>\": \"<part>\" },\n\
         \x20 \"names\": { \"<net>\": \"<better name>\" }\n\
         }\n\n\
         - sheets: group the MAIN PARTS (ICs, connectors, transistors) by function, one sheet per function, in the order a reader should meet them (power first, then the signal path from input to output). Within a sheet, list parts in signal-flow order, source first. The SMALL PARTS (resistors, capacitors, diodes ...) follow the part they are wired to; do not list them. A board of up to about 25 parts usually needs one sheet.\n\
         - sides: for an IC drawn as a box, put inputs on the left and outputs on the right when the default (below) has them wrong. Only list pins you want to move.\n\
         - rails / grounds: nets that are really a supply or a ground but are not marked as one below.\n\
         - decouples: for a capacitor between a supply and ground, the IC it belongs to, when you can tell.\n\
         - names: a short meaningful name for a net whose name is machine-made (auto_…, $n…).\n\n\
         Use only part, pin and net names that appear below, spelled exactly. Leave out any key you have nothing for. Answer with the JSON object only.\n\n",
    );
    s.push_str(&format!("BOARD: {}\n\nNETS marked as supply or ground:\n", view.board));
    for (n, info) in &view.nets {
        if info.class != "signal" {
            s.push_str(&format!("  {n} ({})\n", info.class));
        }
    }
    let main = |inst: &super::brief::InstView| inst.pins.len() >= 2 && !super::auto::is_lane_part(inst);
    s.push_str("\nMAIN PARTS — name (reference, kind, type): pin=net [direction] ...\n");
    for (name, inst) in &view.instances {
        if !main(inst) {
            continue;
        }
        let pins: Vec<String> = inst
            .pins
            .iter()
            .filter_map(|(p, v)| v.net.as_ref().map(|n| if v.dir == "inout" { format!("{p}={n}") } else { format!("{p}={n} [{}]", v.dir) }))
            .collect();
        s.push_str(&format!("  {name} ({}, {}, {}): {}\n", inst.refdes, or_dash(&inst.class), inst.entity, pins.join(", ")));
    }
    s.push_str("\nSMALL PARTS — name (reference, kind, value): nets\n");
    for (name, inst) in &view.instances {
        if main(inst) {
            continue;
        }
        let nets: Vec<&str> = inst.pins.values().filter_map(|v| v.net.as_deref()).collect();
        s.push_str(&format!("  {name} ({}, {}, {}): {}\n", inst.refdes, or_dash(&inst.class), or_dash(&inst.value), nets.join(" — ")));
    }
    s.push_str("\nWHAT THE PROGRAM DRAWS WITHOUT HINTS — sheet: main parts\n");
    for sheet in &automatic.sheets {
        let parts: Vec<&str> =
            sheet.parts.iter().map(|p| p.inst.as_str()).filter(|i| view.instances.get(*i).map(main).unwrap_or(false)).collect();
        if !parts.is_empty() {
            let mut unique: Vec<&str> = Vec::new();
            for p in parts {
                if !unique.contains(&p) {
                    unique.push(p);
                }
            }
            s.push_str(&format!("  {}: {}\n", sheet.name, unique.join(", ")));
        }
    }
    s
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_models_answer_is_read_through_its_wrapping() {
        let text = "Here are the hints:\n```json\n{ \"rails\": [\"VCC\"], \"extra\": 1 }\n```\nHope this helps.";
        let h = Hints::parse(text).expect("parses");
        assert_eq!(h.rails, vec!["VCC".to_string()]);
        assert!(Hints::parse("no json here").is_err());
    }
}
