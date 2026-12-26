//! Formula channels (derived parameters, plan F5): a new channel computed per event from others, e.g.
//! `[CD4] / [CD8]`, `log10([FSC-A] / [FSC-H])`, `asinh([PE-A], 150) - asinh([FITC-A], 150)`. Added to every sample as
//! `Fx-<name>`, kept with the workspace, and recomputed whenever the channels it reads change (compensation,
//! unmixing, normalisation), so gates on it follow.
//!
//! Grammar (recursive descent): `expr = term (("+" | "-") term)*`, `term = unary (("*" | "/") unary)*`,
//! `unary = "-" unary | power`, `power = atom ("^" unary)?`, `atom = number | "[" channel or marker "]" |
//! function "(" expr ("," expr)* ")" | "(" expr ")"`. Functions: log10, ln, exp, sqrt, abs, asinh (one argument,
//! or a value and a cofactor), min and max (two or more). A result that is not a finite number (a ratio over 0,
//! the log of a negative value) is left empty (NaN): no gate holds it.

use crate::sample::LoadedSample;

pub const FX_PREFIX: &str = "Fx-";

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Num(f64),
    Ref(String),
    Neg(Box<Node>),
    Bin(char, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

/// A named formula as the user wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct Formula {
    pub name: String,
    pub expression: String,
    ast: Node,
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
    /// How deep the descent is now (brackets, signs, powers, function arguments).
    depth: usize,
}

/// Formulas come from the user and from agents: deeper nesting, or a longer text, is refused rather than allowed to
/// overflow the stack (the parser, `eval` and dropping the tree all recurse).
const MAX_DEPTH: usize = 100;
const MAX_LEN: usize = 2000;

const FUNCS: [&str; 8] = ["log10", "ln", "exp", "sqrt", "abs", "asinh", "min", "max"];

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("{what} at character {}", self.i + 1))
    }
    fn expr(&mut self) -> Result<Node, String> {
        let mut l = self.term()?;
        while let Some(c @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            l = Node::Bin(c as char, Box::new(l), Box::new(self.term()?));
        }
        Ok(l)
    }
    fn term(&mut self) -> Result<Node, String> {
        let mut l = self.unary()?;
        while let Some(c @ (b'*' | b'/')) = self.peek() {
            self.i += 1;
            l = Node::Bin(c as char, Box::new(l), Box::new(self.unary()?));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Node, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err(&format!("the formula is nested too deeply (at most {MAX_DEPTH} levels)"));
        }
        let r = self.unary_inner();
        self.depth -= 1;
        r
    }
    fn unary_inner(&mut self) -> Result<Node, String> {
        if self.peek() == Some(b'-') {
            self.i += 1;
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        if self.peek() == Some(b'+') {
            self.i += 1;
            return self.unary();
        }
        let base = self.atom()?;
        if self.peek() == Some(b'^') {
            self.i += 1;
            return Ok(Node::Bin('^', Box::new(base), Box::new(self.unary()?)));
        }
        Ok(base)
    }
    fn atom(&mut self) -> Result<Node, String> {
        match self.peek() {
            None => self.err("the formula ends too early"),
            Some(b'(') => {
                self.i += 1;
                let e = self.expr()?;
                if self.peek() != Some(b')') {
                    return self.err("a ')' is missing");
                }
                self.i += 1;
                Ok(e)
            }
            Some(b'[') => {
                self.i += 1;
                let start = self.i;
                while self.i < self.s.len() && self.s[self.i] != b']' {
                    self.i += 1;
                }
                if self.i >= self.s.len() {
                    return self.err("a ']' is missing");
                }
                let name = String::from_utf8_lossy(&self.s[start..self.i]).trim().to_string();
                self.i += 1;
                if name.is_empty() {
                    return self.err("an empty channel name []");
                }
                Ok(Node::Ref(name))
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => {
                let start = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.') {
                    self.i += 1;
                }
                // exponent: 1e5, 2.5E-3
                if self.i < self.s.len() && (self.s[self.i] == b'e' || self.s[self.i] == b'E') {
                    let save = self.i;
                    self.i += 1;
                    if self.i < self.s.len() && (self.s[self.i] == b'+' || self.s[self.i] == b'-') {
                        self.i += 1;
                    }
                    if self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                        while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                            self.i += 1;
                        }
                    } else {
                        self.i = save;
                    }
                }
                let t = String::from_utf8_lossy(&self.s[start..self.i]).to_string();
                t.parse::<f64>().map(Node::Num).or_else(|_| self.err(&format!("'{t}' is not a number")))
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let start = self.i;
                while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_') {
                    self.i += 1;
                }
                let f = String::from_utf8_lossy(&self.s[start..self.i]).to_ascii_lowercase();
                if !FUNCS.contains(&f.as_str()) {
                    let hint = if f == "log" { " (write log10 or ln)" } else { " (channels and markers go in brackets, e.g. [CD4] or [FSC-A])" };
                    self.i = start;
                    return self.err(&format!("unknown name '{f}'{hint}"));
                }
                if self.peek() != Some(b'(') {
                    return self.err(&format!("{f} needs its argument in parentheses"));
                }
                self.i += 1;
                let mut args = vec![self.expr()?];
                while self.peek() == Some(b',') {
                    self.i += 1;
                    args.push(self.expr()?);
                }
                if self.peek() != Some(b')') {
                    return self.err("a ')' is missing");
                }
                self.i += 1;
                let ok = match f.as_str() {
                    "min" | "max" => args.len() >= 2,
                    "asinh" => args.len() == 1 || args.len() == 2,
                    _ => args.len() == 1,
                };
                if !ok {
                    return self.err(&format!("{f} takes {}", match f.as_str() {
                        "min" | "max" => "two or more values",
                        "asinh" => "a value, or a value and a cofactor",
                        _ => "one value",
                    }));
                }
                Ok(Node::Call(f, args))
            }
            Some(c) => self.err(&format!("unexpected '{}'", c as char)),
        }
    }
}

fn refs_of(n: &Node, out: &mut Vec<String>) {
    match n {
        Node::Ref(r) => {
            if !out.contains(r) {
                out.push(r.clone());
            }
        }
        Node::Neg(a) => refs_of(a, out),
        Node::Bin(_, a, b) => {
            refs_of(a, out);
            refs_of(b, out);
        }
        Node::Call(_, args) => args.iter().for_each(|a| refs_of(a, out)),
        Node::Num(_) => {}
    }
}

fn eval(n: &Node, col: &dyn Fn(&str) -> f64) -> f64 {
    match n {
        Node::Num(v) => *v,
        Node::Ref(r) => col(r),
        Node::Neg(a) => -eval(a, col),
        Node::Bin(op, a, b) => {
            let (x, y) = (eval(a, col), eval(b, col));
            match op {
                '+' => x + y,
                '-' => x - y,
                '*' => x * y,
                '/' => x / y,
                _ => x.powf(y),
            }
        }
        Node::Call(f, args) => {
            let v: Vec<f64> = args.iter().map(|a| eval(a, col)).collect();
            match f.as_str() {
                "log10" => v[0].log10(),
                "ln" => v[0].ln(),
                "exp" => v[0].exp(),
                "sqrt" => v[0].sqrt(),
                "abs" => v[0].abs(),
                "asinh" => (v[0] / v.get(1).copied().unwrap_or(1.0)).asinh(),
                // NaN in any argument makes the result NaN (f64::min would skip it)
                "min" => if v.iter().any(|x| x.is_nan()) { f64::NAN } else { v.iter().cloned().fold(f64::INFINITY, f64::min) },
                _ => if v.iter().any(|x| x.is_nan()) { f64::NAN } else { v.iter().cloned().fold(f64::NEG_INFINITY, f64::max) },
            }
        }
    }
}

impl Formula {
    /// Parse `expression` as the formula of channel `name` (without the `Fx-` prefix).
    pub fn parse(name: &str, expression: &str) -> Result<Formula, String> {
        let name = name.trim();
        let name = name.strip_prefix(FX_PREFIX).unwrap_or(name).trim();
        if name.is_empty() {
            return Err("a formula channel needs a name".into());
        }
        if name.contains(['[', ']']) {
            return Err("a formula channel's name cannot hold [ or ]".into());
        }
        if expression.len() > MAX_LEN {
            return Err(format!("the formula is longer than {MAX_LEN} characters"));
        }
        let mut p = Parser { s: expression.as_bytes(), i: 0, depth: 0 };
        let ast = p.expr()?;
        if p.peek().is_some() {
            return p.err("unexpected text after the formula");
        }
        let f = Formula { name: name.to_string(), expression: expression.trim().to_string(), ast };
        if f.references().is_empty() {
            return Err("the formula reads no channel: put a channel or marker in brackets, e.g. [CD4] / [CD8]".into());
        }
        Ok(f)
    }

    /// The channel this formula makes, `Fx-<name>`.
    pub fn channel(&self) -> String {
        format!("{FX_PREFIX}{}", self.name)
    }

    /// The channels and markers it reads, as written.
    pub fn references(&self) -> Vec<String> {
        let mut v = Vec::new();
        refs_of(&self.ast, &mut v);
        v
    }

    /// Every event's value on `s`. `resolve` turns a reference into a column of `s` (a channel, or a marker's
    /// channel); a reference that does not resolve is an error naming it.
    pub fn evaluate(&self, s: &LoadedSample, resolve: &dyn Fn(&str) -> Result<usize, String>) -> Result<Vec<f32>, String> {
        let refs = self.references();
        let cols: Vec<usize> = refs.iter().map(|r| resolve(r)).collect::<Result<_, _>>()?;
        let d = s.channels.len();
        Ok(s.events
            .chunks_exact(d.max(1))
            .map(|row| {
                let col = |r: &str| refs.iter().position(|x| x == r).map_or(f64::NAN, |k| row[cols[k]] as f64);
                let v = eval(&self.ast, &col);
                if v.is_finite() { v as f32 } else { f32::NAN }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deep nesting from an agent or a file is refused with an error instead of overflowing the stack.
    #[test]
    fn deeply_nested_or_very_long_formulas_are_refused_not_a_crash() {
        let deep = format!("{}[A]{}", "(".repeat(100_000), ")".repeat(100_000));
        assert!(Formula::parse("x", &deep).unwrap_err().contains("longer than"));
        for e in [format!("{}[A]{}", "(".repeat(150), ")".repeat(150)), format!("{}[A]", "- ".repeat(150)), format!("{}[A]", "[A]^".repeat(150)), format!("{}[A]{}", "abs(".repeat(150), ")".repeat(150))] {
            let err = Formula::parse("x", &e).unwrap_err();
            assert!(err.contains("nested too deeply"), "{err}");
        }
        // ordinary nesting still parses
        let ok = format!("{}[A]{}", "(".repeat(50), ")".repeat(50));
        assert!(Formula::parse("x", &ok).is_ok());
        assert!(Formula::parse("x", &format!("{}[A]", "[A] + ".repeat(300))).is_ok(), "a long flat sum is fine");
    }

    fn sample() -> LoadedSample {
        // FSC-A, FSC-H, PE-A, FITC-A
        let ev = vec![100.0, 50.0, 300.0, 3.0, 200.0, 100.0, 0.0, 10.0, 90.0, 30.0, -5.0, 0.0];
        LoadedSample::synthetic("s.fcs", &["FSC-A", "FSC-H", "PE-A", "FITC-A"], vec![262_144.0; 4], ev)
    }

    fn by_name(s: &LoadedSample) -> impl Fn(&str) -> Result<usize, String> + '_ {
        move |r: &str| s.channel_index(r).ok_or(format!("no channel {r}"))
    }

    #[test]
    fn formulas_parse_with_precedence_and_evaluate_per_event() {
        let s = sample();
        let f = Formula::parse("ratio", "[FSC-A] / [FSC-H]").unwrap();
        assert_eq!(f.channel(), "Fx-ratio");
        assert_eq!(f.evaluate(&s, &by_name(&s)).unwrap(), vec![2.0, 2.0, 3.0]);
        // precedence and power: 2 + 3 * 2^2 = 14; unary minus; right-associative power 2^3^2 = 512
        let s1 = LoadedSample::synthetic("x.fcs", &["A"], vec![10.0], vec![2.0]);
        for (e, want) in [("2 + 3 * [A]^2", 14.0), ("-[A] + 1", -1.0), ("[A]^3^2", 512.0), ("(1 + [A]) * 2", 6.0), ("max([A], 5, 1)", 5.0), ("min([A], 5)", 2.0), ("asinh([A], 2)", 1f64.asinh()), ("log10([A] * 50)", 2.0), ("sqrt(abs(-[A] * 8))", 4.0), ("2.5e1 + [A]", 27.0)] {
            let v = Formula::parse("t", e).unwrap().evaluate(&s1, &by_name(&s1)).unwrap()[0] as f64;
            assert!((v - want).abs() < 1e-5, "{e} = {v}, want {want}");
        }
        // a ratio over 0 and the log of a negative value are empty, not infinite
        let r = Formula::parse("r", "[PE-A] / [FITC-A]").unwrap().evaluate(&s, &by_name(&s)).unwrap();
        assert_eq!(r[0], 100.0);
        assert!(r[1] == 0.0 && r[2].is_nan(), "{r:?}");
        assert!(Formula::parse("l", "ln([PE-A])").unwrap().evaluate(&s, &by_name(&s)).unwrap()[2].is_nan());
    }

    #[test]
    fn bad_formulas_say_where_and_why() {
        for (e, says) in [("[CD4] /", "ends too early"), ("log([CD4])", "write log10 or ln"), ("CD4 / [CD8]", "in brackets"), ("([CD4]", "')' is missing"), ("[CD4", "']' is missing"), ("max([CD4])", "two or more"), ("2 + 3", "reads no channel"), ("[CD4] [CD8]", "unexpected text")] {
            let err = Formula::parse("x", e).unwrap_err();
            assert!(err.contains(says), "{e}: {err}");
        }
        assert!(Formula::parse("", "[A]").is_err());
        let s = sample();
        assert!(Formula::parse("x", "[CD4] / [FSC-A]").unwrap().evaluate(&s, &by_name(&s)).unwrap_err().contains("CD4"));
    }
}
