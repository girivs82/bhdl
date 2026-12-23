//! `shape` definitions (the drawn ink of a schematic symbol) and the
//! `symbol` statements that refer to them: `body <shape>`, pin maps,
//! `when` conditions and multi-unit `part` blocks.

use bhdl_parser::parse;

fn errors(src: &str) -> Vec<String> {
    parse(src).errors().iter().map(|e| e.message.clone()).collect()
}

#[test]
fn shape_with_every_statement_parses() {
    let src = r#"
shape demo {
    pin 1 at (-3, 0) lead (-1.6, 0);
    pin K at (3, 0) lead (1.6, 0) -> (1.6, 1);
    pin CASE at (0, 3) lead (0, 1.15) optional;
    line (-0.3, -1.1) -> (-0.3, 1.1);
    polygon (-0.8, -0.8) -> (-0.8, 0.8) -> (0.8, 0) fill;
    rect (-1.6, -0.6) (1.6, 0.6) fill;
    circle (-0.8, 0) r 2.3 fill;
    arc (0.4, 0) r 0.4 from 180 to 360;
    text (3.2, -2) "+";
    bounds (-1.6, -1.1) (1.6, 1.1);
}
"#;
    assert_eq!(errors(src), Vec::<String>::new());
}

#[test]
fn symbol_bodies_maps_conditions_and_units_parse() {
    let src = r#"
symbol Res { body resistor; }
symbol Varistor { body varistor { 1 = A, 2 = B } }
symbol MOSFET {
    body nmos;
    body pmos when transistor_type == "pmos";
}
symbol LMV358 {
    part "A" { body opamp { INP = IN_A_P, INN = IN_A_N, OUT = OUT_A, VP = V_PLUS, VN = V_MINUS } }
    part "B" { body opamp { INP = IN_B_P, INN = IN_B_N, OUT = OUT_B } }
    part "P" { top { V_PLUS } bottom { V_MINUS } }
}
symbol TPS54302 {
    body rectangle;
    left { VIN, EN }
    right { SW, FB }
}
"#;
    assert_eq!(errors(src), Vec::<String>::new());
}

#[test]
fn shape_stays_usable_as_a_name() {
    // `shape` opens a definition only as `shape <name> {` at the top level.
    let src = r#"
entity Pad(shape: string = "round") {
    pin 1: signal inout;
    attribute shape = shape;
}
"#;
    assert_eq!(errors(src), Vec::<String>::new());
}

#[test]
fn shape_geometry_takes_plain_numbers_only() {
    let with_unit = r#"
shape bad {
    pin 1 at (-3mm, 0);
}
"#;
    assert!(
        errors(with_unit).iter().any(|e| e.contains("plain number")),
        "a unit in shape geometry must be rejected: {:?}",
        errors(with_unit)
    );
    let unknown = r#"
shape bad {
    pin 1 at (0, 0);
    squiggle (0, 0) (1, 1);
}
"#;
    assert!(
        errors(unknown).iter().any(|e| e.contains("in shape definition")),
        "an unknown statement must be rejected: {:?}",
        errors(unknown)
    );
}

#[test]
fn symbol_sides_take_renamed_and_merged_pins() {
    let src = r#"
symbol Big {
    part "PWR" {
        left   { VDD = [VDD_1, VDD_2, 3], VDDA, D13 = PB5 }
        bottom { VSS = [VSS_1, VSS_2] }
    }
}
"#;
    assert_eq!(errors(src), Vec::<String>::new());
    assert!(!errors("symbol Big { left { VDD = [VDD_1, VDD_2 } }").is_empty());
}
