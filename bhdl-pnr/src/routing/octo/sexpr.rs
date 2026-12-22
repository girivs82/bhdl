//! S-expression reader and writer for KiCad files.
//!
//! The tree is kept generic so that everything the tool does not understand
//! survives a read/modify/write cycle untouched.

use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum Sx {
    /// Bare token: keyword or number.
    Atom(String),
    /// Quoted string, stored with its escapes as they appear in the file.
    Str(String),
    List(Vec<Sx>),
}

#[derive(Debug)]
pub struct ParseError {
    pub pos: usize,
    pub msg: &'static str,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "s-expression error at byte {}: {}", self.pos, self.msg)
    }
}

pub fn parse(text: &str) -> Result<Sx, ParseError> {
    let b = text.as_bytes();
    let mut stack: Vec<Vec<Sx>> = Vec::new();
    let mut i = 0;
    let mut root: Option<Sx> = None;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'(' => {
                stack.push(Vec::new());
                i += 1;
            }
            b')' => {
                let done = stack.pop().ok_or(ParseError { pos: i, msg: "unbalanced ')'" })?;
                let node = Sx::List(done);
                match stack.last_mut() {
                    Some(parent) => parent.push(node),
                    None => {
                        if root.is_some() {
                            return Err(ParseError { pos: i, msg: "more than one root" });
                        }
                        root = Some(node);
                    }
                }
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                let mut j = start;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                if j >= b.len() {
                    return Err(ParseError { pos: i, msg: "unterminated string" });
                }
                let s = text[start..j].to_string();
                stack
                    .last_mut()
                    .ok_or(ParseError { pos: i, msg: "string outside list" })?
                    .push(Sx::Str(s));
                i = j + 1;
            }
            _ => {
                let start = i;
                while i < b.len() && !matches!(b[i], b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')' | b'"') {
                    i += 1;
                }
                stack
                    .last_mut()
                    .ok_or(ParseError { pos: start, msg: "atom outside list" })?
                    .push(Sx::Atom(text[start..i].to_string()));
            }
        }
    }
    if !stack.is_empty() {
        return Err(ParseError { pos: b.len(), msg: "unbalanced '('" });
    }
    root.ok_or(ParseError { pos: 0, msg: "empty input" })
}

impl Sx {
    pub fn list(head: &str, mut rest: Vec<Sx>) -> Sx {
        let mut v = Vec::with_capacity(rest.len() + 1);
        v.push(Sx::Atom(head.to_string()));
        v.append(&mut rest);
        Sx::List(v)
    }

    pub fn atom(s: &str) -> Sx {
        Sx::Atom(s.to_string())
    }

    pub fn string(s: &str) -> Sx {
        Sx::Str(s.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// A number in millimetres, from nanometres.
    pub fn mm(nm: i64) -> Sx {
        Sx::Atom(fmt_mm(nm))
    }

    pub fn num(v: f64) -> Sx {
        Sx::Atom(fmt_f64(v))
    }

    pub fn items(&self) -> &[Sx] {
        match self {
            Sx::List(v) => v,
            _ => &[],
        }
    }

    pub fn items_mut(&mut self) -> Option<&mut Vec<Sx>> {
        match self {
            Sx::List(v) => Some(v),
            _ => None,
        }
    }

    /// The keyword a list starts with.
    pub fn head(&self) -> &str {
        match self.items().first() {
            Some(Sx::Atom(s)) => s,
            _ => "",
        }
    }

    /// Text of an atom or string (strings are unescaped).
    pub fn text(&self) -> Option<String> {
        match self {
            Sx::Atom(s) => Some(s.clone()),
            Sx::Str(s) => Some(unescape(s)),
            Sx::List(_) => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Sx::Atom(s) => s.parse().ok(),
            _ => None,
        }
    }

    /// The i-th item after the head keyword.
    pub fn arg(&self, i: usize) -> Option<&Sx> {
        self.items().get(i + 1)
    }

    pub fn arg_f64(&self, i: usize) -> Option<f64> {
        self.arg(i).and_then(|a| a.as_f64())
    }

    pub fn arg_text(&self, i: usize) -> Option<String> {
        self.arg(i).and_then(|a| a.text())
    }

    /// First child list with the given head.
    pub fn find(&self, key: &str) -> Option<&Sx> {
        self.items().iter().find(|c| matches!(c, Sx::List(_)) && c.head() == key)
    }

    pub fn find_mut(&mut self, key: &str) -> Option<&mut Sx> {
        self.items_mut()?.iter_mut().find(|c| matches!(c, Sx::List(_)) && c.head() == key)
    }

    pub fn find_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Sx> + 'a {
        self.items().iter().filter(move |c| matches!(c, Sx::List(_)) && c.head() == key)
    }

    /// True if the list holds the bare atom `word`.
    pub fn has_atom(&self, word: &str) -> bool {
        self.items().iter().skip(1).any(|c| matches!(c, Sx::Atom(s) if s == word))
    }

    pub fn write(&self) -> String {
        let mut out = String::new();
        write_node(self, 0, &mut out);
        out.push('\n');
        out
    }
}

pub fn unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn fmt_f64(v: f64) -> String {
    let mut s = format!("{:.6}", v);
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".into();
    }
    s
}

pub fn fmt_mm(nm: i64) -> String {
    fmt_f64(nm as f64 / 1e6)
}

fn write_leaf(sx: &Sx, out: &mut String) {
    match sx {
        Sx::Atom(s) => out.push_str(s),
        Sx::Str(s) => {
            out.push('"');
            out.push_str(s);
            out.push('"');
        }
        Sx::List(_) => unreachable!(),
    }
}

fn is_flat(v: &[Sx]) -> bool {
    v.iter().all(|c| !matches!(c, Sx::List(_)))
}

fn write_node(sx: &Sx, depth: usize, out: &mut String) {
    let v = match sx {
        Sx::List(v) => v,
        leaf => return write_leaf(leaf, out),
    };
    out.push('(');
    if is_flat(v) {
        for (i, c) in v.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            write_leaf(c, out);
        }
        out.push(')');
        return;
    }
    // Leading leaves stay on the opening line; everything else gets a line each.
    let mut i = 0;
    while i < v.len() && !matches!(v[i], Sx::List(_)) {
        if i > 0 {
            out.push(' ');
        }
        write_leaf(&v[i], out);
        i += 1;
    }
    // Coordinate lists are long runs of tiny lists: pack them several to a line.
    let pack = v[i..].iter().all(|c| c.head() == "xy");
    let mut col = 0;
    for c in &v[i..] {
        if !pack || col == 0 {
            out.push('\n');
            for _ in 0..=depth {
                out.push('\t');
            }
        } else {
            out.push(' ');
        }
        write_node(c, depth + 1, out);
        col = (col + 1) % 5;
    }
    out.push('\n');
    for _ in 0..depth {
        out.push('\t');
    }
    out.push(')');
    let _ = write!(out, "");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let src = "(a 1 \"two \\\" q\" (b (c 3) d) (e))";
        let t = parse(src).unwrap();
        let again = parse(&t.write()).unwrap();
        assert_eq!(t, again);
        assert_eq!(t.find("b").unwrap().find("c").unwrap().arg_f64(0), Some(3.0));
        assert_eq!(t.arg_text(1).unwrap(), "two \" q");
    }

    #[test]
    fn numbers() {
        assert_eq!(fmt_mm(1_250_000), "1.25");
        assert_eq!(fmt_mm(-500), "-0.0005");
        assert_eq!(fmt_mm(0), "0");
    }
}
