//! `bhdl-import-shape`: turn a KiCad symbol or an SVG drawing into a BHDL
//! `shape` block (specification §9.1).
//!
//! The output is BHDL text for a person to review and commit to a symbol
//! library. Nothing reads KiCad or SVG files at build time.
//!
//! ```text
//! bhdl-import-shape kicad Device.kicad_sym --symbol R --rotate 270
//! bhdl-import-shape svg relay.svg --name relay --pin 1@0,10 --pin 2@60,10
//! ```

use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use bhdl_components::kicad::parser::KiCadSymbolParser;
use bhdl_components::shape_import::{kicad_symbol_to_shape, sanitize_name, svg_to_shape, Imported, SvgOptions};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "bhdl-import-shape", about = "Convert a KiCad symbol or an SVG drawing into a BHDL `shape` block")]
struct Cli {
    #[command(subcommand)]
    source: Source,
}

#[derive(Subcommand)]
enum Source {
    /// One unit of a symbol from a KiCad symbol library (.kicad_sym)
    Kicad {
        /// The .kicad_sym file
        library: PathBuf,
        /// Symbol to convert. Leave out to list the symbols in the library.
        #[arg(long)]
        symbol: Option<String>,
        /// KiCad unit number, for a multi-unit part
        #[arg(long, default_value_t = 1)]
        unit: i32,
        #[command(flatten)]
        common: Common,
    },
    /// The strokes of an SVG drawing
    Svg {
        /// The .svg file
        drawing: PathBuf,
        /// A pin as NAME@x,y in the drawing's own units. Repeat for each
        /// pin. Pins may instead be marked in the drawing by elements
        /// whose id is `pin-NAME`.
        #[arg(long = "pin", value_name = "NAME@X,Y")]
        pins: Vec<String>,
        /// Drawing units per grid unit (one grid unit is 50 mil)
        #[arg(long, default_value_t = 10.0)]
        scale: f64,
        /// The point of the drawing that becomes the shape's origin, as
        /// x,y. Default: the middle of the pins.
        #[arg(long, value_name = "X,Y")]
        origin: Option<String>,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(clap::Args)]
struct Common {
    /// Name of the shape (default: from the symbol or file name)
    #[arg(long)]
    name: Option<String>,
    /// Turn the shape clockwise by 0, 90, 180 or 270 degrees. KiCad draws
    /// two-pin parts upright; 270 lays them flat with pin 1 on the left.
    #[arg(long, default_value_t = 0)]
    rotate: i32,
    /// Rename a pin: OLD=NEW. Repeat as needed.
    #[arg(long = "rename", value_name = "OLD=NEW")]
    renames: Vec<String>,
    /// Write the shape block here instead of to standard output
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn pair(text: &str) -> Result<[f64; 2]> {
    let (x, y) = text.split_once(',').ok_or_else(|| anyhow!("\"{text}\" is not x,y"))?;
    Ok([x.trim().parse().context("x")?, y.trim().parse().context("y")?])
}

fn finish(mut imported: Imported, common: &Common, source: &str) -> Result<()> {
    if common.rotate % 90 != 0 {
        bail!("--rotate takes 0, 90, 180 or 270");
    }
    imported.shape = imported.shape.rotated(common.rotate);
    let text = format!("// Imported from {source}. Review before committing.\n{}", imported.shape.to_bhdl());
    // The block has to read back as the same shape, or it is not worth writing.
    let parsed = bhdl_analyzer::parse_shape_library(&text).map_err(|e| {
        anyhow!("the converted shape is not valid BHDL ({e}); a pin name is probably a reserved word, so give it another with --rename")
    })?;
    if parsed.get(&imported.shape.name).map(|s| s.pins.len()) != Some(imported.shape.pins.len()) {
        bail!("the converted shape did not read back with all its pins");
    }
    match &common.output {
        Some(path) => {
            std::fs::write(path, &text).with_context(|| format!("cannot write {}", path.display()))?;
            eprintln!("wrote shape {} ({} pins) to {}", imported.shape.name, imported.shape.pins.len(), path.display());
        }
        None => print!("{text}"),
    }
    for note in &imported.notes {
        eprintln!("note: {note}");
    }
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.source {
        Source::Kicad { library, symbol, unit, common } => {
            let text = std::fs::read_to_string(&library).with_context(|| format!("cannot read {}", library.display()))?;
            let symbols = KiCadSymbolParser::new()
                .parse_symbol_library(&text)
                .map_err(|e| anyhow!("{}: {e}", library.display()))?;
            let Some(wanted) = symbol else {
                for s in &symbols {
                    println!("{}", s.name);
                }
                return Ok(());
            };
            let found = symbols
                .iter()
                .find(|s| s.name == wanted)
                .ok_or_else(|| anyhow!("{} has no symbol named \"{wanted}\"; run without --symbol to list them", library.display()))?;
            let renames: Vec<(String, String)> = common
                .renames
                .iter()
                .map(|r| r.split_once('=').map(|(a, b)| (a.to_string(), sanitize_name(b))).ok_or_else(|| anyhow!("--rename takes OLD=NEW, got \"{r}\"")))
                .collect::<Result<_>>()?;
            let rename = |old: &str| renames.iter().find(|(a, _)| a == old).map(|(_, b)| b.clone());
            let name = common.name.clone().unwrap_or_else(|| wanted.to_lowercase());
            let imported = kicad_symbol_to_shape(found, unit, &name, &rename).map_err(|e| anyhow!(e))?;
            finish(imported, &common, &format!("KiCad symbol {wanted} in {}", library.file_name().unwrap_or_default().to_string_lossy()))
        }
        Source::Svg { drawing, pins, scale, origin, common } => {
            let text = std::fs::read_to_string(&drawing).with_context(|| format!("cannot read {}", drawing.display()))?;
            let mut given = Vec::new();
            for p in &pins {
                let (name, at) = p.split_once('@').ok_or_else(|| anyhow!("--pin takes NAME@x,y, got \"{p}\""))?;
                let [x, y] = pair(at)?;
                given.push((sanitize_name(name), x, y));
            }
            let name = common
                .name
                .clone()
                .unwrap_or_else(|| drawing.file_stem().unwrap_or_default().to_string_lossy().to_lowercase());
            let opts = SvgOptions { name, scale, pins: given, origin: origin.as_deref().map(pair).transpose()? };
            let mut imported = svg_to_shape(&text, &opts).map_err(|e| anyhow!(e))?;
            for r in &common.renames {
                let (old, new) = r.split_once('=').ok_or_else(|| anyhow!("--rename takes OLD=NEW, got \"{r}\""))?;
                match imported.shape.pins.iter_mut().find(|p| p.name == old) {
                    Some(pin) => pin.name = sanitize_name(new),
                    None => bail!("--rename {r}: the drawing has no pin {old}"),
                }
            }
            finish(imported, &common, &format!("{}", drawing.file_name().unwrap_or_default().to_string_lossy()))
        }
    }
}
