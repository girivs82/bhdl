//! Authored schematic layouts (docs/spec/Schematic_Drawn_Layout.md): the
//! checked-in Arduino Uno R3 layout must PROVE its wiring against the
//! netlist the real pipeline synthesizes, and a layout with a wire moved
//! onto the wrong pin must be rejected.

use std::path::PathBuf;
use std::process::Command;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// Copy the board next to a layout in a temp dir so the run never touches
/// the tracked `.refdes` sidecar.
fn stage(name: &str, layout: &str) -> (PathBuf, PathBuf) {
    stage_with(name, layout, "")
}

/// As [`stage`], with BHDL appended to the board's source.
fn stage_with(name: &str, layout: &str, extra_source: &str) -> (PathBuf, PathBuf) {
    let root = workspace_root();
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let board = dir.join("arduino_uno_r3.bhdl");
    let source = std::fs::read_to_string(root.join("tests/circuits/realistic/arduino_uno_r3.bhdl")).unwrap();
    std::fs::write(&board, source + extra_source).unwrap();
    std::fs::write(dir.join("arduino_uno_r3.bhdl.sch.json"), layout).unwrap();
    (dir, board)
}

fn run(dir: &PathBuf, board: &PathBuf) -> (bool, String) {
    let root = workspace_root();
    let out = Command::new(env!("CARGO_BIN_EXE_bhdl-cli"))
        .current_dir(&root)
        .env_remove("BHDL_LIB_PATH")
        .arg(board)
        .args(["visualize", "-o"])
        .arg(dir.join("view.html"))
        .arg("--drawn")
        .arg(dir.join("uno.svg"))
        .output()
        .expect("spawn bhdl-cli");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr))
}

fn layout() -> String {
    std::fs::read_to_string(workspace_root().join("tests/circuits/realistic/arduino_uno_r3.bhdl.sch.json")).unwrap()
}

#[test]
fn uno_layout_verifies_against_netlist() {
    let (dir, board) = stage("bhdl_drawn_ok", &layout());
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist"), "{log}");
    assert!(log.contains("0 readability warnings"), "{log}");
    for n in 1..=4 {
        let svg = std::fs::read_to_string(dir.join(format!("uno_{n}.svg"))).unwrap();
        assert!(svg.contains("wiring verified against netlist"));
    }
}

#[test]
fn miswired_layout_is_rejected() {
    // Land the crystal's XTAL2 wire on XTAL1 instead: a short and an open.
    let bad = layout().replace(r#"["U3.PC0", "R_xt.2""#, r#"["U3.XTAL1", "R_xt.2""#);
    assert_ne!(bad, layout(), "fixture wire not found");
    let (dir, board) = stage("bhdl_drawn_bad", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok, "a miswired drawing must fail");
    assert!(log.contains("SHORT"), "{log}");
    let svg = std::fs::read_to_string(dir.join("uno_3.svg")).unwrap();
    assert!(svg.contains("NOT VERIFIED"));
}

#[test]
fn template_stamp_that_does_not_fit_is_rejected() {
    // Stamp the TX LED row with the RX LED: the row's wire then joins two nets.
    let bad = layout().replace(r#""led": "LED_TX""#, r#""led": "LED_RX""#);
    assert_ne!(bad, layout(), "fixture stamp not found");
    let (dir, board) = stage("bhdl_drawn_stamp", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok, "a stamp with the wrong part must fail");
    assert!(log.contains("LED_RX") && log.contains("LED_TX"), "{log}");
}

#[test]
fn misspelt_layout_key_is_rejected() {
    let bad = layout().replacen(r#""rot": 90"#, r#""rotation": 90"#, 1);
    assert_ne!(bad, layout());
    let (dir, board) = stage("bhdl_drawn_typo", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok);
    assert!(log.contains("unknown field"), "{log}");
}

#[test]
fn symbols_are_drawn_from_bhdl_shapes() {
    // The checked-in layout names no symbol for its discretes or its
    // op-amp: they come from `symbol`/`shape` blocks in bhdl-stdlib.
    let text = layout();
    assert!(!text.contains("\"opamp\""), "the layout must not name the op-amp symbol itself");
    // A board can restyle a part in its own source. Here every resistor
    // becomes a circle between the same two pin anchors, so the drawing
    // still verifies and the circles show up in the ink.
    let restyle = r#"
shape resistor {
    pin 1 at (-3, 0) lead (-1, 0);
    pin 2 at (3, 0) lead (1, 0);
    circle (0, 0) r 1 fill;
}
"#;
    let (dir, board) = stage("bhdl_drawn_plain", &text);
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    let plain = std::fs::read_to_string(dir.join("uno_2.svg")).unwrap();
    let (dir, board) = stage_with("bhdl_drawn_restyled", &text, restyle);
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist"), "{log}");
    let restyled = std::fs::read_to_string(dir.join("uno_2.svg")).unwrap();
    let circles = |svg: &str| svg.matches("<circle").count();
    assert!(
        circles(&restyled) > circles(&plain),
        "a board-level shape must replace the library one ({} vs {} circles)",
        circles(&restyled),
        circles(&plain)
    );
}

#[test]
fn a_unit_the_part_does_not_have_is_rejected() {
    let bad = layout().replace(r#""unit": "B""#, r#""unit": "C""#);
    assert_ne!(bad, layout(), "fixture unit not found");
    let (dir, board) = stage("bhdl_drawn_unit", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok, "an unknown unit must fail");
    assert!(log.contains("has no unit \"C\""), "{log}");
}

#[test]
fn overview_blocks_are_checked_like_any_other_wiring() {
    // Run the overview's VBUS wire into the USB bridge's +5V pin instead:
    // two nets joined on the block diagram.
    let bad = layout().replace(
        r#"["Power.VBUS", "x=46", "y=20", "USB bridge.VBUS"]"#,
        r#"["Power.VBUS", "x=46", "y=20", "USB bridge.VCC_5V"]"#,
    );
    assert_ne!(bad, layout(), "fixture wire not found");
    let (dir, board) = stage("bhdl_drawn_root_short", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok, "a block diagram that joins two nets must fail");
    assert!(log.contains("sheet \"Overview\": SHORT"), "{log}");

    // A block may only show nets its sheet really shares: USB D+ never
    // leaves the USB bridge sheet.
    let bad = layout().replace(
        r#"{"sheet": "Power", "at": [16, 50], "w": 14, "pins": {"right": ["VBUS", "VCC_5V"]"#,
        r#"{"sheet": "Power", "at": [16, 50], "w": 14, "pins": {"right": ["VBUS", "VCC_5V", "USB_DP"]"#,
    );
    assert_ne!(bad, layout(), "fixture block not found");
    let (dir, board) = stage("bhdl_drawn_root_pin", &bad);
    let (ok, log) = run(&dir, &board);
    assert!(!ok, "a block pin for a net the sheet does not share must fail");
    assert!(log.contains("USB_DP"), "{log}");
}

#[test]
fn an_imported_kicad_symbol_draws_and_verifies() {
    // Convert KiCad's resistor into a `shape`, lay it flat like the stdlib
    // one, and let the board use it in place of the library resistor.
    let root = workspace_root();
    let out = Command::new(env!("CARGO_BIN_EXE_bhdl-import-shape"))
        .current_dir(&root)
        .args(["kicad", "bhdl-components/sample_data/basic_components.kicad_sym"])
        .args(["--symbol", "R", "--rotate", "270", "--name", "resistor"])
        .output()
        .expect("spawn bhdl-import-shape");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let shape = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(shape.contains("shape resistor {"), "{shape}");
    assert!(shape.contains("pin 1 at (-3, 0)") && shape.contains("pin 2 at (3, 0)"), "{shape}");

    let (dir, board) = stage_with("bhdl_drawn_imported", &layout(), &format!("\n{shape}"));
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist"), "{log}");
}

#[test]
fn a_100_pin_part_draws_as_library_units() {
    // The STM32F103Vx symbol declares named units; its supply unit merges
    // the five VDD pins into one drawn pin, the port units hide what the
    // board leaves unused, and unconnected drawn pins are marked.
    let root = workspace_root();
    let dir = std::env::temp_dir().join("bhdl_drawn_units");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let board = dir.join("test_stm32_vb_panel.bhdl");
    for ext in ["bhdl", "bhdl.sch.json"] {
        let name = format!("test_stm32_vb_panel.{ext}");
        std::fs::copy(root.join("tests/circuits/realistic").join(&name), dir.join(&name)).unwrap();
    }
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist"), "{log}");
    assert!(log.contains("0 readability warnings"), "{log}");
    let supply = std::fs::read_to_string(dir.join("uno_1.svg")).unwrap();
    assert!(supply.contains("U1-PWR") && supply.contains(">VDD<") && !supply.contains("VDD_1"), "merged supply pin");
    let ports = std::fs::read_to_string(dir.join("uno_2.svg")).unwrap();
    assert!(ports.contains(">PA1<") && ports.contains("class=\"nc\""), "port A shows its unused pins, marked");
    assert!(ports.contains(">PE8<") && !ports.contains(">PE0<"), "port E hides its unused pins");
}

#[test]
#[cfg_attr(debug_assertions, ignore = "the megaboard only analyses in release builds")]
fn a_wire_through_a_label_and_a_covered_group_are_warned_about() {
    // The megaboard's core-rail sheet: push the feedback wire back under
    // the low-side FET's label, and shrink the sheet so the title block
    // lands on the group box. Wiring still verifies; both are warnings.
    let root = workspace_root();
    let dir = std::env::temp_dir().join("bhdl_drawn_readability");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let name = "test_megaboard_fpga_ddr4.bhdl";
    let board = dir.join(name);
    std::fs::copy(root.join("tests/circuits/realistic").join(name), &board).unwrap();
    let good = std::fs::read_to_string(root.join("tests/circuits/realistic").join(format!("{name}.sch.json"))).unwrap();
    let bad = good
        .replace("[112, 62], [112, 48]", "[108, 62], [108, 48]")
        .replace(r#""size": [180, 84]"#, r#""size": [180, 76]"#);
    assert_ne!(bad, good, "fixture text not found");
    std::fs::write(dir.join(format!("{name}.sch.json")), bad).unwrap();
    let (ok, log) = run(&dir, &board);
    assert!(ok, "{log}");
    assert!(log.contains("is struck through by a wire"), "{log}");
    assert!(log.contains("the title block covers part of the group"), "{log}");
}

/// Stage a board with NO layout file beside it and draw it.
fn draw_without_layout(name: &str, board_file: &str, extra: &[&str]) -> (PathBuf, bool, String) {
    let root = workspace_root();
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let board = dir.join(board_file);
    std::fs::copy(root.join("tests/circuits/realistic").join(board_file), &board).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_bhdl-cli"))
        .current_dir(&root)
        .env_remove("BHDL_LIB_PATH")
        .arg(&board)
        .args(["visualize", "-o"])
        .arg(dir.join("view.html"))
        .arg("--drawn")
        .arg(dir.join("auto.svg"))
        .args(extra)
        .output()
        .expect("spawn bhdl-cli");
    let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    (dir, out.status.success(), log)
}

#[test]
fn a_board_with_no_layout_file_is_laid_out_automatically() {
    let (dir, ok, log) = draw_without_layout("bhdl_drawn_auto_uno", "arduino_uno_r3.bhdl", &[]);
    assert!(ok, "{log}");
    assert!(log.contains("laying the board out automatically"), "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 70/70 parts"), "{log}");
    assert!(log.contains("0 readability warnings"), "{log}");
    // Functional sheets behind an overview, and real symbols on them.
    for (n, title) in [(1, "Overview"), (2, "Power"), (3, "ATMEGA328P-PU"), (4, "ATMEGA16U2-MU")] {
        let svg = std::fs::read_to_string(dir.join(format!("auto_{n}.svg"))).unwrap();
        assert!(svg.contains(title), "sheet {n} should be titled {title}");
        assert!(svg.contains("wiring verified against netlist"));
    }
}

#[test]
fn the_automatic_layout_can_be_saved_and_drawn_again_as_a_layout_file() {
    let (dir, ok, log) = draw_without_layout("bhdl_drawn_auto_save", "precision_opamp_circuit.bhdl", &["--save-layout"]);
    // --save-layout needs a path: the bare flag is a usage error.
    assert!(!ok, "{log}");
    let saved = dir.join("precision_opamp_circuit.bhdl.sch.json");
    let (dir, ok, log) =
        draw_without_layout("bhdl_drawn_auto_save", "precision_opamp_circuit.bhdl", &["--save-layout", saved.to_str().unwrap()]);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 18/18 parts"), "{log}");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    // Feedback is drawn around the op-amp: plain grid-point wires of four corners.
    let wires = layout["sheets"][0]["wires"].as_array().unwrap();
    assert!(wires.iter().any(|w| w.as_array().unwrap().len() == 4 && w[0].is_array()), "follower loop missing");
    // The saved file is now the board's layout: the next run reads it.
    let out = Command::new(env!("CARGO_BIN_EXE_bhdl-cli"))
        .current_dir(workspace_root())
        .env_remove("BHDL_LIB_PATH")
        .arg(dir.join("precision_opamp_circuit.bhdl"))
        .args(["visualize", "-o"])
        .arg(dir.join("view.html"))
        .arg("--drawn")
        .arg(dir.join("again.svg"))
        .output()
        .expect("spawn bhdl-cli");
    let log = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(out.status.success(), "{log}");
    assert!(!log.contains("automatically"), "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 18/18 parts"), "{log}");
}

/// Stage a board alone in a temp dir and run plain `visualize -o view.html`.
fn visualize(name: &str, board_file: &str, sidecar: Option<&str>, extra: &[&str]) -> (PathBuf, bool, String) {
    let root = workspace_root();
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let board = dir.join(board_file);
    std::fs::copy(root.join("tests/circuits/realistic").join(board_file), &board).unwrap();
    if let Some(text) = sidecar {
        std::fs::write(dir.join(format!("{board_file}.sch.json")), text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_bhdl-cli"))
        .current_dir(&root)
        .env_remove("BHDL_LIB_PATH")
        .arg(&board)
        .args(["visualize", "-o"])
        .arg(dir.join("view.html"))
        .args(extra)
        .output()
        .expect("spawn bhdl-cli");
    let log = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    (dir, out.status.success(), log)
}

#[test]
fn visualize_writes_the_drawn_sheets_by_default() {
    let (dir, ok, log) = visualize("bhdl_drawn_default", "precision_opamp_circuit.bhdl", None, &[]);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 18/18 parts"), "{log}");
    assert!(log.contains("drawn sheets, verified against the netlist"), "{log}");
    let html = std::fs::read_to_string(dir.join("view.html")).unwrap();
    assert!(html.contains("wiring verified against netlist"));
}

#[test]
fn visualize_v4_writes_the_previous_document() {
    let (dir, ok, log) = visualize("bhdl_drawn_v4", "precision_opamp_circuit.bhdl", None, &["--v4"]);
    assert!(ok, "{log}");
    assert!(log.contains("V4 schematic document generated"), "{log}");
    assert!(!log.contains("drawn schematic:"), "--v4 should not draw: {log}");
    let html = std::fs::read_to_string(dir.join("view.html")).unwrap();
    assert!(!html.contains("wiring verified against netlist"));
}

#[test]
fn a_layout_file_that_no_longer_matches_falls_back_to_the_previous_document() {
    // A layout with its wires removed: every net is left open.
    let saved = std::env::temp_dir().join("bhdl_drawn_stale_saved.sch.json");
    let (_, ok, log) = visualize("bhdl_drawn_stale_src", "precision_opamp_circuit.bhdl", None, &["--save-layout", saved.to_str().unwrap()]);
    assert!(ok, "{log}");
    let mut layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    for sheet in layout["sheets"].as_array_mut().unwrap() {
        sheet["wires"] = serde_json::json!([]);
    }
    let stale = serde_json::to_string(&layout).unwrap();

    let (dir, ok, log) = visualize("bhdl_drawn_stale", "precision_opamp_circuit.bhdl", Some(&stale), &[]);
    assert!(ok, "the default document must still be written: {log}");
    assert!(log.contains("does not match the netlist"), "{log}");
    assert!(log.contains("writing the V4 document instead"), "{log}");
    assert!(log.contains("V4 schematic document generated"), "{log}");
    assert!(dir.join("view.html").exists());

    // Asked for by name, the same layout is a failure.
    let (_, ok, log) = visualize("bhdl_drawn_stale_named", "precision_opamp_circuit.bhdl", Some(&stale), &["--layout", dir.join("precision_opamp_circuit.bhdl.sch.json").to_str().unwrap()]);
    assert!(!ok, "{log}");
}

#[test]
fn a_small_board_is_drawn_on_one_sheet() {
    let (dir, ok, log) = draw_without_layout("bhdl_drawn_auto_555", "555_astable_oscillator.bhdl", &[]);
    assert!(ok, "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 8/8 parts"), "{log}");
    assert!(dir.join("auto_1.svg").exists());
    assert!(!dir.join("auto_2.svg").exists(), "eight parts need one sheet, and no overview");
}

#[test]
fn two_ics_that_talk_to_each_other_are_wired_pin_to_pin() {
    let (_, ok, log) = draw_without_layout("bhdl_drawn_auto_ddr", "test_ddr_swizzle.bhdl", &[]);
    assert!(ok, "{log}");
    // Every net but ground is a wire between the two parts.
    assert!(log.contains("17 nets (16 fully wired, 1 by flag)"), "{log}");
}

#[test]
fn an_undeclared_supply_net_is_drawn_as_a_rail() {
    let saved = std::env::temp_dir().join("bhdl_drawn_auto_ftdi.sch.json");
    let (_, ok, log) = draw_without_layout("bhdl_drawn_auto_ftdi", "test_ftdi_breakout.bhdl", &["--save-layout", saved.to_str().unwrap()]);
    assert!(ok, "{log}");
    assert!(log.contains("0 readability warnings"), "{log}");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    let flags = layout["sheets"][0]["flags"].as_array().unwrap();
    // VCC_5V is not declared `power` on this board; the FT232's supply pins make it one.
    assert!(flags.iter().any(|f| f["net"] == "VCC_5V" && f["style"] == "pwr"), "VCC_5V should carry a supply symbol");
    assert_eq!(layout["sheets"].as_array().unwrap().len(), 1);
}

#[test]
fn a_capacitor_placed_near_a_part_is_drawn_with_that_part() {
    let saved = std::env::temp_dir().join("bhdl_drawn_auto_decap.sch.json");
    let brief_path = std::env::temp_dir().join("bhdl_drawn_auto_decap.brief.json");
    let (_, ok, log) = draw_without_layout(
        "bhdl_drawn_auto_decap",
        "test_power_domain_scalability.bhdl",
        &["--save-layout", saved.to_str().unwrap(), "--brief", brief_path.to_str().unwrap()],
    );
    assert!(ok, "{log}");
    let brief: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&brief_path).unwrap()).unwrap();
    // `near reg: 10µF @ 1, 1µF @ 2;` — the board says whose they are.
    assert_eq!(brief["instances"]["C_DECOUP_1"]["decouples"], "reg");
    assert_eq!(brief["instances"]["C_DECOUP_30"]["hints"]["placement"], "distributed");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    let sheet = layout["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["parts"].as_array().map(|p| p.iter().any(|p| p["inst"] == "C_DECOUP_1")).unwrap_or(false))
        .expect("the sheet with C_DECOUP_1");
    let rect_of = |title: &str| {
        sheet["boxes"].as_array().unwrap().iter().find(|b| b["title"].as_str().unwrap().contains(title)).map(|b| b["rect"].clone())
    };
    // It hangs on the regulator's own output, by reference to its pin.
    let cap = sheet["parts"].as_array().unwrap().iter().find(|p| p["inst"] == "C_DECOUP_1").unwrap();
    assert!(cap["at"].as_str().map(|at| at.starts_with("reg_u.")).unwrap_or(false), "C_DECOUP_1 at {}", cap["at"]);
    assert!(rect_of("DISTRIBUTED DECOUPLING").is_some(), "distributed capacitors keep a bank of their own");
}

#[test]
fn hints_steer_the_automatic_layout_and_bad_ones_are_ignored() {
    let dir = std::env::temp_dir().join("bhdl_drawn_hints_files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hints = dir.join("hints.json");
    // As a model would answer: prose around the JSON, one name that is not on the board.
    std::fs::write(
        &hints,
        r#"Here you go:
```json
{ "sheets": [ { "title": "555 blinker, gated LED", "parts": ["J1", "blinker_timer", "gate"] } ],
  "decouples": { "c_555": "blinker_timer", "c_gate": "gate", "c_bulk": "J1" },
  "names": { "auto_blinker_OUT": "BLINK" },
  "sides": { "nope.X": "left" } }
```"#,
    )
    .unwrap();
    let (saved, prompt) = (dir.join("saved.sch.json"), dir.join("prompt.txt"));
    let (out, ok, log) = draw_without_layout(
        "bhdl_drawn_hints",
        "test_ne555_blink.bhdl",
        &["--hints", hints.to_str().unwrap(), "--save-layout", saved.to_str().unwrap(), "--hints-prompt", prompt.to_str().unwrap()],
    );
    assert!(ok, "{log}");
    assert!(log.contains("(1 ignored)"), "{log}");
    assert!(log.contains("hint ignored: sides: no pin \"nope.X\" on the board"), "{log}");
    assert!(log.contains("connectivity VERIFIED against netlist — 13/13 parts"), "{log}");
    let svg = std::fs::read_to_string(out.join("auto_1.svg")).unwrap();
    assert!(svg.contains("555 blinker, gated LED"));
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    assert_eq!(layout["net_names"]["auto_blinker_OUT"], "BLINK");
    let sheet = &layout["sheets"][0];
    // Every capacitor has an owner now: no shared bank is left.
    assert!(sheet["boxes"].as_array().unwrap().iter().all(|b| b["title"] != "RAIL DECOUPLING"));
    // Sheet order follows the hint: the connector, then the timer, then the gate.
    let x_of = |inst: &str| sheet["parts"].as_array().unwrap().iter().find(|p| p["inst"] == inst).unwrap()["at"][0].as_i64().unwrap();
    assert!(x_of("J1") < x_of("blinker_timer") && x_of("blinker_timer") < x_of("gate"));
    // The prompt gives a model the format and the board.
    let text = std::fs::read_to_string(&prompt).unwrap();
    for needle in ["\"sheets\"", "MAIN PARTS", "blinker_timer (U2", "SMALL PARTS", "WHAT THE PROGRAM DRAWS WITHOUT HINTS"] {
        assert!(text.contains(needle), "prompt should contain {needle}");
    }
}

#[test]
fn a_block_is_drawn_as_its_parts_and_a_net_between_two_groups_as_a_wire() {
    let dir = std::env::temp_dir().join("bhdl_drawn_block_files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (saved, brief) = (dir.join("saved.sch.json"), dir.join("brief.json"));
    let (_, ok, log) = draw_without_layout(
        "bhdl_drawn_block",
        "test_ne555_blink.bhdl",
        &["--save-layout", saved.to_str().unwrap(), "--brief", brief.to_str().unwrap()],
    );
    assert!(ok, "{log}");
    // NE555Astable is a design block: the timer and its parts are drawn, not the block.
    let brief: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&brief).unwrap()).unwrap();
    assert!(brief["instances"].get("blinker").is_none());
    assert_eq!(brief["blocks"]["blinker"]["entity"], "NE555Astable");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    let sheet = &layout["sheets"][0];
    assert!(sheet["parts"].as_array().unwrap().iter().all(|p| p["inst"] != "blinker"));
    // The timer's output reaches the gate by a wire: no name is needed for it.
    assert!(sheet["flags"].as_array().unwrap().iter().all(|f| f["net"] != "auto_blinker_OUT"));
    let x_of = |inst: &str| sheet["parts"].as_array().unwrap().iter().find(|p| p["inst"] == inst).unwrap()["at"][0].as_i64().unwrap();
    assert!(x_of("blinker_timer") < x_of("gate"), "what drives a net stands left of what takes it");
}

#[test]
fn a_chain_ends_in_line_and_a_rail_test_point_stands_on_its_rail() {
    let dir = std::env::temp_dir().join("bhdl_drawn_compact_files");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let saved = dir.join("ladder.sch.json");
    let (_, ok, log) = draw_without_layout("bhdl_drawn_ladder", "test_595_ladder.bhdl", &["--save-layout", saved.to_str().unwrap()]);
    assert!(ok, "{log}");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    // Eight resistor-LED chains to ground: each LED lies in line with its
    // resistor, so no LED is drawn turned.
    let turned = layout["sheets"][0]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["inst"].as_str().unwrap().starts_with("led_"))
        .filter(|p| matches!(p["rot"].as_i64(), Some(90) | Some(270)))
        .count();
    assert_eq!(turned, 0, "{}", layout["sheets"][0]["parts"]);

    let saved = dir.join("reg.sch.json");
    let (_, ok, log) = draw_without_layout("bhdl_drawn_reg_tp", "test_7805_regulator_realistic.bhdl", &["--save-layout", saved.to_str().unwrap()]);
    assert!(ok, "{log}");
    let layout: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    // The output rail's test point is wired to the regulator's output lane.
    let wired = layout["sheets"][0]["wires"].as_array().unwrap().iter().any(|w| {
        let w = w.as_array().unwrap();
        w.iter().any(|p| p.as_str().map(|s| s.starts_with("tp_vout.")).unwrap_or(false))
    });
    assert!(wired, "{}", layout["sheets"][0]["wires"]);
}
