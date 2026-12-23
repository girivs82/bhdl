//! The board model the placer, router and checker work on.

use super::geom::*;
use super::sexpr::Sx;
use std::collections::HashMap;

pub type NetId = u32;
pub type LayerMask = u32;

#[derive(Clone, Debug)]
pub struct NetClass {
    pub name: String,
    pub clearance: Nm,
    pub track_width: Nm,
    pub via_dia: Nm,
    pub via_drill: Nm,
}

#[derive(Clone, Debug)]
pub struct Rules {
    /// Class 0 is the default class.
    pub classes: Vec<NetClass>,
    pub edge_clearance: Nm,
    pub hole_clearance: Nm,
    pub min_track: Nm,
}

impl Default for Rules {
    fn default() -> Self {
        Rules {
            classes: vec![NetClass {
                name: "Default".into(),
                clearance: mm(0.2),
                track_width: mm(0.25),
                via_dia: mm(0.8),
                via_drill: mm(0.4),
            }],
            edge_clearance: mm(0.5),
            hole_clearance: mm(0.25),
            min_track: mm(0.15),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Net {
    pub name: String,
    pub class: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadKind {
    Smd,
    Thru,
    Npth,
}

#[derive(Clone, Debug)]
pub struct Pad {
    pub number: String,
    pub net: NetId,
    pub kind: PadKind,
    /// Position in the footprint's own frame.
    pub pos: Pt,
    /// Orientation as KiCad stores it: absolute, footprint rotation included.
    pub angle: f64,
    /// Copper in the pad's own frame (origin at the pad, not rotated).
    pub shapes: Vec<Shape>,
    /// Hole in the pad's own frame, if any.
    pub hole: Option<Shape>,
    pub layers: LayerMask,
    pub pin_type: String,
    pub pin_function: String,
    /// How the pad joins a pour of its net: 0 not at all, 1 thermal spokes, 2 solid.
    /// None leaves the choice to the pour.
    pub zone_connect: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct Footprint {
    pub reference: String,
    pub value: String,
    pub lib: String,
    pub pos: Pt,
    pub rot: f64,
    pub back: bool,
    pub locked: bool,
    pub pads: Vec<Pad>,
    /// Courtyard box in the footprint's own frame.
    pub courtyard: BBox,
    /// Index of this footprint's node in the file tree.
    pub sx_index: usize,
    pub orig_rot: f64,
}

impl Footprint {
    pub fn to_world(&self, local: Pt) -> Pt {
        self.pos + local.rotated(self.rot)
    }
    pub fn pad_pos(&self, pad: &Pad) -> Pt {
        self.to_world(pad.pos)
    }
    pub fn pad_shapes(&self, pad: &Pad) -> Vec<Shape> {
        let c = self.pad_pos(pad);
        pad.shapes.iter().map(|s| s.moved(|p| p.rotated(pad.angle) + c)).collect()
    }
    pub fn pad_hole(&self, pad: &Pad) -> Option<Shape> {
        let c = self.pad_pos(pad);
        pad.hole.as_ref().map(|s| s.moved(|p| p.rotated(pad.angle) + c))
    }
    /// Courtyard box in board coordinates (axis-aligned hull after rotation).
    pub fn world_courtyard(&self) -> BBox {
        let c = &self.courtyard;
        let corners = [Pt::new(c.x0, c.y0), Pt::new(c.x1, c.y0), Pt::new(c.x1, c.y1), Pt::new(c.x0, c.y1)];
        let mut b = BBox::empty();
        for p in corners {
            b.add(self.to_world(p));
        }
        b
    }
    /// Turn the footprint to `rot`, keeping pad orientations consistent.
    pub fn set_rot(&mut self, rot: f64) {
        let delta = rot - self.rot;
        self.rot = rot.rem_euclid(360.0);
        for p in &mut self.pads {
            p.angle = (p.angle + delta).rem_euclid(360.0);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub a: Pt,
    pub b: Pt,
    pub width: Nm,
    pub layer: u8,
    pub net: NetId,
}

impl Track {
    pub fn shape(&self) -> Shape {
        Shape::capsule(self.a, self.b, self.width / 2)
    }
    pub fn len(&self) -> f64 {
        self.a.dist(self.b)
    }
}

#[derive(Clone, Debug)]
pub struct Via {
    pub at: Pt,
    pub dia: Nm,
    pub drill: Nm,
    pub net: NetId,
    pub layers: LayerMask,
}

impl Via {
    pub fn shape(&self) -> Shape {
        Shape::disc(self.at, self.dia / 2)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Keepout {
    pub tracks: bool,
    pub vias: bool,
    pub copper: bool,
    pub footprints: bool,
}

#[derive(Clone, Debug)]
pub struct Zone {
    pub net: NetId,
    pub layers: LayerMask,
    pub outline: Vec<Pt>,
    pub keepout: Option<Keepout>,
    pub bbox: BBox,
    /// Gap the fill keeps from other nets' copper.
    pub clearance: Nm,
    /// Narrowest neck of fill copper that is kept.
    pub min_thickness: Nm,
    pub thermal_gap: Nm,
    pub thermal_bridge: Nm,
    /// Default pad connection: 0 none, 1 thermal spokes, 2 solid, 3 spokes for through-hole pads only.
    pub connect: u8,
    pub priority: i64,
    /// Fill polygons stored with the zone in the file.
    pub fills: Vec<Vec<Pt>>,
    /// When set, fill copper can exist only inside `fills`: the writer of
    /// the file shapes its pours itself (regions, voids, thermal rings), and
    /// the outline alone would promise copper that is never shipped.
    pub fill_is_mask: bool,
}

impl Zone {
    pub fn contains(&self, p: Pt) -> bool {
        self.bbox.contains(p) && point_in_poly(p, &self.outline)
    }
}

pub struct Board {
    /// Copper layers, front to back.
    pub layers: Vec<String>,
    /// Net 0 is "no net".
    pub nets: Vec<Net>,
    pub net_index: HashMap<String, NetId>,
    pub footprints: Vec<Footprint>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub zones: Vec<Zone>,
    /// Board edge as line segments (arcs are flattened).
    pub outline: Vec<(Pt, Pt)>,
    pub rules: Rules,
    /// The file as read; written back with our changes applied.
    pub root: Sx,
    /// Net number used by the file for each net, when the file has a net table.
    pub net_numbers: Vec<Option<i64>>,
    pub file_version: i64,
}

impl Board {
    pub fn all_layers(&self) -> LayerMask {
        (1u32 << self.layers.len()) - 1
    }
    pub fn class_of(&self, net: NetId) -> &NetClass {
        &self.rules.classes[self.nets[net as usize].class]
    }
    /// Clearance required between copper of two nets.
    pub fn clearance(&self, a: NetId, b: NetId) -> Nm {
        self.class_of(a).clearance.max(self.class_of(b).clearance)
    }
    /// Bounding box of the board edge, or of everything on it when there is none.
    pub fn bbox(&self) -> BBox {
        let mut b = BBox::empty();
        for (p, q) in &self.outline {
            b.add(*p);
            b.add(*q);
        }
        if b.is_empty() {
            for f in &self.footprints {
                b.union(&f.world_courtyard());
            }
            for t in &self.tracks {
                b.add(t.a);
                b.add(t.b);
            }
        }
        b
    }
    pub fn net_name(&self, n: NetId) -> &str {
        &self.nets[n as usize].name
    }
    pub fn track_length(&self) -> f64 {
        self.tracks.iter().map(|t| t.len()).sum()
    }
}
