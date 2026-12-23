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
    let root = workspace_root();
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let board = dir.join("arduino_uno_r3.bhdl");
    std::fs::copy(root.join("tests/circuits/realistic/arduino_uno_r3.bhdl"), &board).unwrap();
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
    for n in 1..=3 {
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
    let svg = std::fs::read_to_string(dir.join("uno_2.svg")).unwrap();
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
