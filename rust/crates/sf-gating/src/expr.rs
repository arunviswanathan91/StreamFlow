//! Boolean expressions over populations written as text: `"CD3+" and not ("CD4+" or "CD8+")`.
//!
//! Operators, loosest first: `or` (`|`, `||`), `and` (`&`, `&&`), `not` (`!`); words in any case; parentheses group.
//! A population is its name, or its path from All Events with `/` or ` > ` between the names. A name may be written
//! bare when it holds no operator, bracket or quote (`CD3+ and CD4+`, `Live cells or Dead cells`); any other name goes
//! in double quotes, with `""` for a quote inside it (`"CD4+ & !CD8+" or "NOT CD3+"`).

use crate::{BoolExpr, GateTree, NodeId};

/// Parentheses and NOTs may nest this deep in the text (the parser is recursive; the tree has its own limit).
const MAX_NESTING: usize = 48;
/// The longest expression read, in bytes.
const MAX_TEXT: usize = 20_000;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Or,
    And,
    Not,
    Open,
    Close,
    Name(String),
}

impl Tok {
    fn show(&self) -> String {
        match self {
            Tok::Or => "'or'".into(),
            Tok::And => "'and'".into(),
            Tok::Not => "'not'".into(),
            Tok::Open => "'('".into(),
            Tok::Close => "')'".into(),
            Tok::Name(n) => format!("\"{n}\""),
        }
    }
}

fn tokens(text: &str) -> Result<Vec<Tok>, String> {
    // words of a bare name in the making
    fn flush(words: &mut Vec<String>, out: &mut Vec<Tok>) {
        if !words.is_empty() {
            out.push(Tok::Name(words.join(" ")));
            words.clear();
        }
    }
    let mut out = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(&c) = it.peek() {
        let op = match c {
            '(' => Some(Tok::Open),
            ')' => Some(Tok::Close),
            '!' => Some(Tok::Not),
            '&' => Some(Tok::And),
            '|' => Some(Tok::Or),
            _ => None,
        };
        if let Some(op) = op {
            it.next();
            if matches!(c, '&' | '|') && it.peek() == Some(&c) {
                it.next();
            }
            flush(&mut words, &mut out);
            out.push(op);
        } else if c.is_whitespace() {
            it.next();
        } else if c == '"' {
            it.next();
            flush(&mut words, &mut out);
            let mut name = String::new();
            loop {
                match it.next() {
                    Some('"') if it.peek() == Some(&'"') => {
                        it.next();
                        name.push('"');
                    }
                    Some('"') => break,
                    Some(ch) => name.push(ch),
                    None => return Err(format!("the quote before {name} is never closed")),
                }
            }
            if name.trim().is_empty() {
                return Err("an empty population name (\"\")".into());
            }
            out.push(Tok::Name(name));
        } else {
            let mut w = String::new();
            while let Some(&ch) = it.peek() {
                if ch.is_whitespace() || matches!(ch, '(' | ')' | '!' | '&' | '|' | '"') {
                    break;
                }
                w.push(ch);
                it.next();
            }
            let op = match w.to_ascii_lowercase().as_str() {
                "and" => Some(Tok::And),
                "or" => Some(Tok::Or),
                "not" => Some(Tok::Not),
                _ => None,
            };
            match op {
                Some(op) => {
                    flush(&mut words, &mut out);
                    out.push(op);
                }
                None => words.push(w),
            }
        }
    }
    flush(&mut words, &mut out);
    Ok(out)
}

struct Parser<'a> {
    toks: Vec<Tok>,
    at: usize,
    find: &'a dyn Fn(&str) -> Result<NodeId, String>,
}

impl Parser<'_> {
    fn eat(&mut self, t: &Tok) -> bool {
        let hit = self.toks.get(self.at) == Some(t);
        self.at += hit as usize;
        hit
    }

    /// `a op b op c` as one flat node, the form the rest of the app (FlowJo and GatingML export) handles best.
    fn chain(&mut self, op: Tok, depth: usize) -> Result<BoolExpr, String> {
        let next = |p: &mut Self| if op == Tok::Or { p.chain(Tok::And, depth) } else { p.factor(depth) };
        let mut v = vec![next(self)?];
        while self.eat(&op) {
            v.push(next(self)?);
        }
        Ok(match (v.len(), op) {
            (1, _) => v.remove(0),
            (_, Tok::Or) => BoolExpr::Or(v),
            _ => BoolExpr::And(v),
        })
    }

    fn factor(&mut self, depth: usize) -> Result<BoolExpr, String> {
        if depth > MAX_NESTING {
            return Err(format!("the expression nests more than {MAX_NESTING} levels deep"));
        }
        let t = self.toks.get(self.at).cloned();
        self.at += 1;
        match t {
            Some(Tok::Not) => Ok(BoolExpr::Not(Box::new(self.factor(depth + 1)?))),
            Some(Tok::Open) => {
                let e = self.chain(Tok::Or, depth + 1)?;
                if !self.eat(&Tok::Close) {
                    return Err(match self.toks.get(self.at) {
                        Some(t) => format!("expected ')' or an operator before {}", t.show()),
                        None => "a '(' is never closed".into(),
                    });
                }
                Ok(e)
            }
            Some(Tok::Name(n)) => Ok(BoolExpr::Ref((self.find)(&n)?)),
            Some(t) => Err(format!("expected a population before {}", t.show())),
            None => Err("the expression ends where a population is expected".into()),
        }
    }
}

/// Read an expression; `find` turns a population's name or path into its node.
pub fn parse(text: &str, find: &dyn Fn(&str) -> Result<NodeId, String>) -> Result<BoolExpr, String> {
    if text.len() > MAX_TEXT {
        return Err(format!("the expression is longer than {MAX_TEXT} characters"));
    }
    let mut p = Parser { toks: tokens(text)?, at: 0, find };
    if p.toks.is_empty() {
        return Err("the expression is empty".into());
    }
    let e = p.chain(Tok::Or, 0)?;
    match p.toks.get(p.at) {
        None => Ok(e),
        Some(t) => Err(format!("expected 'and' or 'or' before {} (a name that holds an operator or a bracket goes in double quotes)", t.show())),
    }
}

/// The population a name or path stands for: a path from All Events (`Cells/CD3+`, `Cells > CD3+`), else the one
/// population of that name anywhere in the tree. So a name directly under All Events, being a full path, is that
/// population even when a deeper one shares its name. A name found only deeper and at several places is an error that lists them.
pub fn find_population(tree: &GateTree, text: &str) -> Result<NodeId, String> {
    let text = text.trim();
    let all: Vec<(NodeId, Vec<String>)> = tree.self_and_descendants(GateTree::ROOT).map_err(|e| e.to_string())?.into_iter().filter(|&n| n != GateTree::ROOT).filter_map(|n| Some((n, tree.path(n).ok()?))).collect();
    let paths: Vec<&(NodeId, Vec<String>)> = all.iter().filter(|(_, p)| p.join("/") == text || p.join(" > ") == text).collect();
    let hits = if paths.is_empty() { all.iter().filter(|(_, p)| p.last().is_some_and(|l| l == text)).collect() } else { paths };
    match hits.as_slice() {
        [one] => Ok(one.0),
        [] => Err(format!("no population \"{text}\"")),
        many => Err(format!("\"{text}\" is the name of {} populations; give its path: {}", many.len(), many.iter().map(|(_, p)| format!("\"{}\"", p.join(" > "))).collect::<Vec<_>>().join(", "))),
    }
}

/// The populations an expression names, in the order written, each once.
pub fn populations(e: &BoolExpr) -> Vec<NodeId> {
    fn walk(e: &BoolExpr, out: &mut Vec<NodeId>) {
        match e {
            BoolExpr::Ref(n) if !out.contains(n) => out.push(*n),
            BoolExpr::Ref(_) => {}
            BoolExpr::Not(x) => walk(x, out),
            BoolExpr::And(v) | BoolExpr::Or(v) => v.iter().for_each(|x| walk(x, out)),
        }
    }
    let mut out = Vec::new();
    walk(e, &mut out);
    out
}

/// An expression in words, `name` giving each population's: `CD3+ AND NOT (CD4+ OR CD8+)`.
pub fn to_text(e: &BoolExpr, name: &dyn Fn(NodeId) -> String) -> String {
    let part = |x: &BoolExpr| match x {
        BoolExpr::And(v) | BoolExpr::Or(v) if v.len() > 1 => format!("({})", to_text(x, name)),
        _ => to_text(x, name),
    };
    match e {
        BoolExpr::Ref(n) => name(*n),
        BoolExpr::Not(x) => format!("NOT {}", part(x)),
        BoolExpr::And(v) => v.iter().map(part).collect::<Vec<_>>().join(" AND "),
        BoolExpr::Or(v) => v.iter().map(part).collect::<Vec<_>>().join(" OR "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventView, Gate};

    fn interval(lo: f64, hi: f64) -> Gate {
        Gate::interval("x", lo, hi).unwrap()
    }

    /// Events 0..100; A = 0-49, B = 25-74, C = 50-99, and a second B inside A.
    fn tree() -> GateTree {
        let mut t = GateTree::new("All Events");
        let a = t.add_gate(GateTree::ROOT, "A", interval(-0.5, 49.5)).unwrap();
        let b = t.add_gate(GateTree::ROOT, "B", interval(24.5, 74.5)).unwrap();
        t.add_gate(GateTree::ROOT, "CD4+ & !CD8+", interval(49.5, 99.5)).unwrap();
        t.add_gate(a, "Live cells", interval(-0.5, 9.5)).unwrap();
        t.add_gate(a, "B", interval(29.5, 49.5)).unwrap();
        t.add_gate(a, "Twice", interval(0.5, 5.5)).unwrap();
        t.add_gate(b, "Twice", interval(30.5, 35.5)).unwrap();
        t
    }

    fn count(text: &str) -> Result<usize, String> {
        let mut t = tree();
        let e = parse(text, &|n| find_population(&t, n))?;
        let k = t.add_boolean(GateTree::ROOT, "new", e).map_err(|e| e.to_string())?;
        let ev: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let names = vec!["x".to_string()];
        let view = EventView::new(&ev, 1, &names).unwrap();
        Ok(t.evaluate(&view).unwrap().counts[k])
    }

    #[test]
    fn precedence_brackets_and_quotes_count_the_events_they_should() {
        // and binds tighter than or: C or (A and Live cells) = 50 + 10
        assert_eq!(count(r#""CD4+ & !CD8+" or A and Live cells"#), Ok(60));
        // brackets change it: (C or A) and Live cells = 10
        assert_eq!(count(r#"("CD4+ & !CD8+" | A) & Live cells"#), Ok(10));
        assert_eq!(count("A AND NOT Live cells"), Ok(40));
        assert_eq!(count("!(A || \"CD4+ & !CD8+\")"), Ok(0));
        assert_eq!(count("not not A"), Ok(50));
        // a path picks one of two populations with the same name
        assert_eq!(count("A/B"), Ok(20));
        assert_eq!(count("\"A > B\" or Live cells"), Ok(30));
    }

    #[test]
    fn what_cannot_be_read_says_why() {
        let err = |t: &str| count(t).unwrap_err();
        // a full path wins, so B is the one under All Events; a name only found deeper must be unique
        assert_eq!(count("B"), Ok(50));
        assert!(err("Twice").contains("2 populations") && err("Twice").contains("A > Twice"), "{}", err("Twice"));
        assert!(err("A and Nope").contains("no population \"Nope\""));
        assert!(err("A and").contains("ends where"));
        assert!(err("and A").contains("expected a population before 'and'"));
        assert!(err("(A or A/B").contains("never closed"));
        assert!(err("A)").contains("before ')'"));
        assert!(err("A \"A/B\"").contains("expected 'and' or 'or'"));
        assert!(err("\"A").contains("never closed"));
        assert!(err("  ").contains("empty"));
        // hostile nesting is refused, not a stack overflow
        assert!(err(&format!("{}A{}", "(".repeat(9000), ")".repeat(9000))).contains("levels deep"));
        assert!(err(&format!("{}A", "!".repeat(9000))).contains("levels deep"));
    }

    #[test]
    fn an_expression_reads_back_from_its_own_words() {
        let t = tree();
        let e = parse(r#"not (A or "CD4+ & !CD8+") or A/B and not Live cells"#, &|n| find_population(&t, n)).unwrap();
        let words = to_text(&e, &|n| format!("\"{}\"", t.path(n).unwrap().join("/")));
        assert_eq!(words, r#"NOT ("A" OR "CD4+ & !CD8+") OR ("A/B" AND NOT "A/Live cells")"#);
        assert_eq!(parse(&words, &|n| find_population(&t, n)).unwrap(), e);
        assert_eq!(populations(&e).len(), 4);
    }
}
