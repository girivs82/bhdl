//! Ink. Deterministic SVG from a resolved layout — nothing is decided here.

use super::engine::{Anchor, Dir, FlagStyle, Resolved, G};
use super::symbols::Prim;

const STYLE: &str = r#"
.sheet{fill:#fffefb}
.frame{fill:none;stroke:#7a2a2a;stroke-width:1.6}
.frame2{fill:none;stroke:#7a2a2a;stroke-width:.6}
.grp{fill:#f3f6fb;fill-opacity:.45;stroke:#5b6f95;stroke-width:.9;stroke-dasharray:7 4}
.w{stroke:#12733a;stroke-width:1.5;fill:none;stroke-linecap:square}
.j{fill:#12733a}
.nc{stroke:#1a4fa0;stroke-width:1.2;fill:none}
.s{stroke:#8a1f1f;stroke-width:1.5;fill:none;stroke-linecap:round;stroke-linejoin:round}
.b{stroke:#8a1f1f;stroke-width:1.5;fill:#fff8d6;stroke-linejoin:round}
.g{stroke:#8a1f1f;stroke-width:1.5;fill:none;stroke-linecap:round}
.port{fill:#eef3ff;stroke:#2c4a8c;stroke-width:1.1;stroke-linejoin:round}
text{font-family:"DejaVu Sans","Helvetica Neue",Arial,sans-serif}
.ref{font-weight:700;fill:#0b5f6b}
.val{fill:#0b5f6b}
.pin{fill:#6b2020}
.net{fill:#1d3f8f;font-weight:600}
.pwr{fill:#8a1f1f;font-weight:700}
.note{fill:#555;font-style:italic}
.box{fill:#3d5180;font-weight:700;letter-spacing:.4px}
.tb{fill:#7a2a2a}
.bad{fill:#b00020;font-weight:700}
.ok{fill:#12733a;font-weight:700}
"#;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn n(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One SVG per sheet: `(sheet name, svg)`.
pub fn render(doc: &Resolved) -> Vec<(String, String)> {
    let total = doc.sheets.len();
    doc.sheets
        .iter()
        .enumerate()
        .map(|(si, sheet)| {
            let (w, h) = (sheet.size[0] as f64 * G, sheet.size[1] as f64 * G);
            let mut o = String::new();
            o.push_str(&format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\">\n<style>{STYLE}</style>\n",
                n(w), n(h), n(w), n(h)
            ));
            o.push_str(&format!("<rect class=\"sheet\" width=\"{}\" height=\"{}\"/>\n", n(w), n(h)));
            o.push_str(&format!(
                "<rect class=\"frame\" x=\"8\" y=\"8\" width=\"{}\" height=\"{}\"/>\n",
                n(w - 16.0), n(h - 16.0)
            ));
            for (_, r) in &sheet.boxes {
                o.push_str(&format!(
                    "<rect class=\"grp\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"3\"/>\n",
                    n(r[0] as f64 * G), n(r[1] as f64 * G), n((r[2] - r[0]) as f64 * G), n((r[3] - r[1]) as f64 * G)
                ));
            }
            for (a, b) in &sheet.segs {
                o.push_str(&format!(
                    "<path class=\"w\" d=\"M{} {}L{} {}\"/>\n",
                    n(a.0 as f64 * G), n(a.1 as f64 * G), n(b.0 as f64 * G), n(b.1 as f64 * G)
                ));
            }
            for part in &sheet.parts {
                o.push_str(&format!("<g id=\"{}\">", esc(&part.inst)));
                for prim in &part.sym.prims {
                    match prim {
                        Prim::Line(a, b) => o.push_str(&format!(
                            "<path class=\"s\" d=\"M{} {}L{} {}\"/>",
                            n(a[0] * G), n(a[1] * G), n(b[0] * G), n(b[1] * G)
                        )),
                        Prim::Poly { pts, closed, fill } => {
                            let d: Vec<String> = pts.iter().map(|p| format!("{} {}", n(p[0] * G), n(p[1] * G))).collect();
                            o.push_str(&format!(
                                "<path class=\"{}\" d=\"M{}{}\"/>",
                                if *fill { "b" } else { "s" },
                                d.join("L"),
                                if *closed { "Z" } else { "" }
                            ));
                        }
                        Prim::Circle { c, r, fill } => o.push_str(&format!(
                            "<circle class=\"{}\" cx=\"{}\" cy=\"{}\" r=\"{}\"/>",
                            if *fill { "b" } else { "s" },
                            n(c[0] * G), n(c[1] * G), n(r * G)
                        )),
                    }
                }
                o.push_str("</g>\n");
            }
            for x in &sheet.no_connects {
                let (cx, cy) = (x.0 as f64 * G, x.1 as f64 * G);
                o.push_str(&format!(
                    "<path class=\"nc\" d=\"M{} {}L{} {}M{} {}L{} {}\"/>\n",
                    n(cx - 3.0), n(cy - 3.0), n(cx + 3.0), n(cy + 3.0), n(cx - 3.0), n(cy + 3.0), n(cx + 3.0), n(cy - 3.0)
                ));
            }
            for j in &sheet.junctions {
                o.push_str(&format!("<circle class=\"j\" cx=\"{}\" cy=\"{}\" r=\"2.6\"/>\n", n(j.0 as f64 * G), n(j.1 as f64 * G)));
            }
            for f in &sheet.flags {
                let (x, y) = (f.at.0 as f64 * G, f.at.1 as f64 * G);
                match f.style {
                    FlagStyle::Gnd => {
                        let rot = match f.dir {
                            Dir::Down => 0,
                            Dir::Left => 90,
                            Dir::Up => 180,
                            Dir::Right => 270,
                        };
                        o.push_str(&format!(
                            "<path class=\"g\" transform=\"translate({} {}) rotate({rot})\" d=\"M0 0V5M-8 5H8M-5 8.5H5M-2 12H2\"><title>{}</title></path>\n",
                            n(x), n(y), esc(&f.net)
                        ));
                    }
                    FlagStyle::Pwr => {
                        let d = match f.dir {
                            Dir::Up | Dir::Down => "M-7 0H7",
                            _ => "M0 -7V7",
                        };
                        o.push_str(&format!("<path class=\"g\" transform=\"translate({} {})\" d=\"{d}\"/>\n", n(x), n(y)));
                    }
                    FlagStyle::Port => {
                        let d: Vec<String> = f.outline.iter().map(|p| format!("{} {}", n(p[0]), n(p[1]))).collect();
                        o.push_str(&format!("<path class=\"port\" d=\"M{}Z\"/>\n", d.join("L")));
                    }
                    FlagStyle::Label => {}
                }
            }
            for t in &sheet.texts {
                let anchor = match t.anchor {
                    Anchor::Start => "start",
                    Anchor::Middle => "middle",
                    Anchor::End => "end",
                };
                o.push_str(&format!(
                    "<text class=\"{}\" x=\"{}\" y=\"{}\" font-size=\"{}\" text-anchor=\"{anchor}\">{}</text>\n",
                    t.class, n(t.x), n(t.y), n(t.size), esc(&t.text)
                ));
            }
            // Title block, bottom right — with the verification stamp: the
            // sheet says on its face whether its wiring was proven.
            let (bw, bh) = (330.0, 54.0);
            let (bx, by) = (w - 8.0 - bw, h - 8.0 - bh);
            o.push_str(&format!(
                "<rect class=\"sheet\" x=\"{}\" y=\"{}\" width=\"{bw}\" height=\"{bh}\"/><rect class=\"frame2\" x=\"{}\" y=\"{}\" width=\"{bw}\" height=\"{bh}\"/>\n",
                n(bx), n(by), n(bx), n(by)
            ));
            o.push_str(&format!(
                "<text class=\"tb\" x=\"{}\" y=\"{}\" font-size=\"13\" font-weight=\"700\">{}</text>\n",
                n(bx + 8.0), n(by + 17.0), esc(&sheet.name)
            ));
            o.push_str(&format!(
                "<text class=\"tb\" x=\"{}\" y=\"{}\" font-size=\"10\">{} · sheet {} of {total}</text>\n",
                n(bx + 8.0), n(by + 32.0), esc(&doc.board), si + 1
            ));
            let (cls, stamp) = if doc.report.verified() {
                ("ok", "wiring verified against netlist".to_string())
            } else {
                ("bad", format!("NOT VERIFIED — {} connectivity errors", doc.report.errors.len()))
            };
            o.push_str(&format!(
                "<text class=\"{cls}\" x=\"{}\" y=\"{}\" font-size=\"10\">{}</text>\n",
                n(bx + 8.0), n(by + 46.0), esc(&stamp)
            ));
            o.push_str("</svg>\n");
            (sheet.name.clone(), o)
        })
        .collect()
}
