//! Drawn schematics — an AUTHORED layout, machine-verified
//! (docs/spec/Schematic_Drawn_Layout.md).
//!
//! V4 composes idioms it can recognise; everything else falls back to
//! flag pairs. This module takes the other road: the drawing (which sheet,
//! where each part sits, how each wire runs, which nets become labels) is
//! written by an author — in practice an LLM agent — into a sidecar layout
//! file. BHDL contributes what it is good at:
//!
//! * the **brief** ([`brief::NetView`]): the netlist facts the author draws from;
//! * the **symbols**: shapes and pin sides come from the standard library
//!   (`shape` and `symbol` blocks, in BHDL); pin geometry is never typed by
//!   the author;
//! * the **proof** ([`engine::resolve`]): connectivity is re-extracted from the
//!   drawn geometry and compared with the netlist — shorts, opens, undrawn
//!   pins and unplaced parts are errors, so a drawing can be ugly but never
//!   wrong;
//! * the **ink** ([`svg::render`]): deterministic SVG, no LLM at build time.
//!
//! A board with no layout file is drawn by [`auto::auto_layout`]: fixed
//! drawing rules, no model, checked like any authored layout.
//!
//! Electrical data never lives in the layout file: values, reference
//! designators, pin names and net names all come from the netlist.

pub mod auto;
pub mod brief;
pub mod engine;
pub mod hints;
pub mod join;
pub mod layout;
pub mod svg;
pub mod symbols;

pub use auto::{auto_layout, auto_layout_with};
pub use hints::Hints;
pub use join::join_neighbours;
pub use brief::{net_view, NetView};
pub use engine::{resolve, Report, Resolved};
pub use layout::DrawnLayout;
pub use svg::render;
pub use symbols::SymbolLibrary;
