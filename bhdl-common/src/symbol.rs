//! Symbol definition data structures for schematic rendering.
//!
//! These types capture how an entity should appear in a schematic —
//! which pins go on which side, optional grouping, and body shape.

use serde::{Serialize, Deserialize};

/// Which side of the IC body a pin appears on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinSide {
    Left,
    Right,
    Top,
    Bottom,
}

impl PinSide {
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "left" => Some(PinSide::Left),
            "right" => Some(PinSide::Right),
            "top" => Some(PinSide::Top),
            "bottom" => Some(PinSide::Bottom),
            _ => None,
        }
    }
}

impl std::fmt::Display for PinSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PinSide::Left => write!(f, "left"),
            PinSide::Right => write!(f, "right"),
            PinSide::Top => write!(f, "top"),
            PinSide::Bottom => write!(f, "bottom"),
        }
    }
}

/// An entry on one side of the symbol — either a bare pin or a labeled group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SideEntry {
    Pin { name: String },
    Group { label: String, pins: Vec<String> },
    /// Several pins drawn as one (`VDD = [VDD_1, VDD_2]`), or one pin
    /// drawn under another name (`D13 = PB5`).
    Merged { label: String, pins: Vec<String> },
}

/// One side of the symbol with its entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolSide {
    pub side: PinSide,
    pub entries: Vec<SideEntry>,
}

/// Which drawn shape an entity (or one unit of it) uses, and how the
/// shape's pin anchors bind to the entity's pins.
///
/// ```bhdl
/// body resistor;
/// body opamp { INP = IN_A_P, INN = IN_A_N, OUT = OUT_A }
/// body pmos when channel == "pmos";
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolBody {
    /// A `shape` name, or a built-in body kind such as `rectangle`.
    pub shape: String,
    /// (shape pin, entity pin). A shape pin that is not listed binds to the
    /// entity pin of the same name.
    #[serde(default)]
    pub pin_map: Vec<(String, String)>,
    /// `when <attribute> == "<value>"`: this body applies only to instances
    /// whose attribute has that value.
    #[serde(default)]
    pub when: Option<(String, String)>,
}

/// One unit of a multi-unit part (`part "A" { ... }`): half of a dual
/// op-amp, one gate of a quad, the power pins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolUnit {
    pub label: String,
    #[serde(default)]
    pub bodies: Vec<SymbolBody>,
    #[serde(default)]
    pub sides: Vec<SymbolSide>,
}

/// Complete symbol definition for an entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolDefinition {
    pub entity_name: String,
    /// The unconditional body's shape name (kept for older readers).
    pub body_hint: Option<String>,
    pub sides: Vec<SymbolSide>,
    /// Every `body` statement, in source order.
    #[serde(default)]
    pub bodies: Vec<SymbolBody>,
    /// `part "label" { ... }` units, in source order.
    #[serde(default)]
    pub units: Vec<SymbolUnit>,
}

/// Pick the body that applies to an instance: the last conditional body
/// whose attribute matches, else the last unconditional one.
pub fn select_body<'a>(
    bodies: &'a [SymbolBody],
    attr: &dyn Fn(&str) -> Option<String>,
) -> Option<&'a SymbolBody> {
    bodies
        .iter()
        .rev()
        .find(|b| matches!(&b.when, Some((k, v)) if attr(k).as_deref() == Some(v.as_str())))
        .or_else(|| bodies.iter().rev().find(|b| b.when.is_none()))
}

/// One pin anchor of a shape, in grid units (1 unit = 50 mil).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapePin {
    pub name: String,
    /// Where a wire attaches. Always on the grid.
    pub at: [i32; 2],
    /// The pin's own ink: a polyline from the anchor into the body. Drawn
    /// only when the pin is bound.
    #[serde(default)]
    pub lead: Vec<[f64; 2]>,
    /// An optional pin may be left unbound (an op-amp's supply legs on the
    /// second unit, a crystal's case pin).
    #[serde(default)]
    pub optional: bool,
}

/// One stroke of a shape's body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ShapePrim {
    /// `line (a) -> (b) -> ...;` open, `polygon ...;` closed.
    Line { pts: Vec<[f64; 2]>, closed: bool, fill: bool },
    Rect { a: [f64; 2], b: [f64; 2], fill: bool },
    Circle { c: [f64; 2], r: f64, fill: bool },
    /// Degrees from +x towards +y (clockwise on paper, y points down).
    Arc { c: [f64; 2], r: f64, from: f64, to: f64 },
    Text { at: [f64; 2], text: String },
}

/// A drawn shape: `shape resistor { pin 1 at (-3, 0) lead (-1.6, 0); ... }`.
///
/// Local frame: grid units, x right, y down, origin wherever the author
/// wants the placement point to be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapeDefinition {
    pub name: String,
    pub pins: Vec<ShapePin>,
    pub prims: Vec<ShapePrim>,
    /// `bounds (x0, y0) (x1, y1);` the box that labels keep clear of.
    /// Default: the extent of the body strokes.
    #[serde(default)]
    pub bounds: Option<[f64; 4]>,
}

impl SymbolDefinition {
    /// Build a flat map of pin_name → PinSide for quick lookup.
    pub fn pin_sides(&self) -> std::collections::HashMap<String, PinSide> {
        let mut map = std::collections::HashMap::new();
        for side in &self.sides {
            for entry in &side.entries {
                match entry {
                    SideEntry::Pin { name } => {
                        map.insert(name.clone(), side.side);
                    }
                    SideEntry::Group { pins, .. } | SideEntry::Merged { pins, .. } => {
                        for pin in pins {
                            map.insert(pin.clone(), side.side);
                        }
                    }
                }
            }
        }
        map
    }
}

/// A coordinate as shape source text: at most two decimals, no trailing zeros.
fn shape_num(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    format!("{r}")
}

fn shape_pt(p: [f64; 2]) -> String {
    format!("({}, {})", shape_num(p[0]), shape_num(p[1]))
}

impl ShapeDefinition {
    /// The shape as a BHDL `shape` block, ready to paste into a library file.
    pub fn to_bhdl(&self) -> String {
        let path = |pts: &[[f64; 2]]| pts.iter().map(|p| shape_pt(*p)).collect::<Vec<_>>().join(" -> ");
        let fill = |f: bool| if f { " fill" } else { "" };
        let mut out = format!("shape {} {{\n", self.name);
        for pin in &self.pins {
            out.push_str(&format!("    pin {} at ({}, {})", pin.name, pin.at[0], pin.at[1]));
            if pin.lead.len() > 1 {
                out.push_str(&format!(" lead {}", path(&pin.lead[1..])));
            }
            if pin.optional {
                out.push_str(" optional");
            }
            out.push_str(";\n");
        }
        for prim in &self.prims {
            let line = match prim {
                ShapePrim::Line { pts, closed: false, .. } => format!("line {}", path(pts)),
                ShapePrim::Line { pts, closed: true, fill: f } => format!("polygon {}{}", path(pts), fill(*f)),
                ShapePrim::Rect { a, b, fill: f } => format!("rect {} {}{}", shape_pt(*a), shape_pt(*b), fill(*f)),
                ShapePrim::Circle { c, r, fill: f } => format!("circle {} r {}{}", shape_pt(*c), shape_num(*r), fill(*f)),
                ShapePrim::Arc { c, r, from, to } => {
                    format!("arc {} r {} from {} to {}", shape_pt(*c), shape_num(*r), shape_num(*from), shape_num(*to))
                }
                ShapePrim::Text { at, text } => format!("text {} \"{}\"", shape_pt(*at), text.replace('"', "'")),
            };
            out.push_str(&format!("    {line};\n"));
        }
        if let Some(b) = self.bounds {
            out.push_str(&format!("    bounds {} {};\n", shape_pt([b[0], b[1]]), shape_pt([b[2], b[3]])));
        }
        out.push_str("}\n");
        out
    }

    /// The shape turned clockwise on paper by a multiple of 90 degrees.
    pub fn rotated(&self, degrees: i32) -> Self {
        let turns = degrees.rem_euclid(360) / 90;
        let turn = |p: [f64; 2]| {
            let (mut x, mut y) = (p[0], p[1]);
            for _ in 0..turns {
                (x, y) = (-y, x);
            }
            [x, y]
        };
        let mut out = self.clone();
        for pin in &mut out.pins {
            let q = turn([pin.at[0] as f64, pin.at[1] as f64]);
            pin.at = [q[0].round() as i32, q[1].round() as i32];
            pin.lead.iter_mut().for_each(|p| *p = turn(*p));
        }
        for prim in &mut out.prims {
            match prim {
                ShapePrim::Line { pts, .. } => pts.iter_mut().for_each(|p| *p = turn(*p)),
                ShapePrim::Rect { a, b, .. } => {
                    *a = turn(*a);
                    *b = turn(*b);
                }
                ShapePrim::Circle { c, .. } => *c = turn(*c),
                ShapePrim::Arc { c, from, to, .. } => {
                    *c = turn(*c);
                    *from += 90.0 * turns as f64;
                    *to += 90.0 * turns as f64;
                }
                ShapePrim::Text { at, .. } => *at = turn(*at),
            }
        }
        if let Some(b) = out.bounds {
            let (p, q) = (turn([b[0], b[1]]), turn([b[2], b[3]]));
            out.bounds = Some([p[0].min(q[0]), p[1].min(q[1]), p[0].max(q[0]), p[1].max(q[1])]);
        }
        out
    }
}
