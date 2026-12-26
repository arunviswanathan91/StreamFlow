//! A small regular-expression matcher for channel names (scaling rules, plan I4), so sf-core stays free of
//! dependencies. Our own backtracking implementation of the common subset:
//! literals, `.`, classes `[a-z0-9_]` / `[^...]`, escapes `\d \w \s \D \W \S` and escaped punctuation, the
//! quantifiers `*`, `+`, `?` (greedy), anchors `^` and `$`, groups `( )` and alternation `|`.
//! Matching is a search (anywhere in the name) unless anchored. Patterns are limited to 256 characters: channel
//! names are short, and that bounds the backtracking.

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Char(char),
    Any,
    /// Ranges (inclusive), negated.
    Class(Vec<(char, char)>, bool),
    Start,
    End,
    Group(Vec<Vec<Node>>),
    Repeat(Box<Node>, usize, Option<usize>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Regex {
    alts: Vec<Vec<Node>>,
    ci: bool,
    source: String,
}

fn class_of(e: char) -> Option<(Vec<(char, char)>, bool)> {
    let digit = vec![('0', '9')];
    let word = vec![('a', 'z'), ('A', 'Z'), ('0', '9'), ('_', '_')];
    let space = vec![(' ', ' '), ('\t', '\t'), ('\n', '\n'), ('\r', '\r')];
    Some(match e {
        'd' => (digit, false),
        'D' => (digit, true),
        'w' => (word, false),
        'W' => (word, true),
        's' => (space, false),
        'S' => (space, true),
        _ => return None,
    })
}

/// Every character outside `r` (the ranges of one escape class, which do not overlap).
fn all_but(mut r: Vec<(char, char)>) -> Vec<(char, char)> {
    r.sort_unstable();
    let mut out = Vec::new();
    let mut from = 0u32;
    for (lo, hi) in r {
        if lo as u32 > from {
            out.extend(char::from_u32(from).zip(char::from_u32(lo as u32 - 1)));
        }
        from = hi as u32 + 1;
    }
    out.extend(char::from_u32(from).map(|c| (c, char::MAX)));
    out
}

/// Lower case, character by character (one that becomes two, as the Turkish capital I does, is left as it is).
fn fold_case(c: char) -> char {
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

struct Parser<'a> {
    c: &'a [char],
    i: usize,
}

impl Parser<'_> {
    fn alts(&mut self, depth: usize) -> Result<Vec<Vec<Node>>, String> {
        if depth > 20 {
            return Err("groups nested too deeply".into());
        }
        let mut alts = vec![self.seq(depth)?];
        while self.i < self.c.len() && self.c[self.i] == '|' {
            self.i += 1;
            alts.push(self.seq(depth)?);
        }
        Ok(alts)
    }

    fn seq(&mut self, depth: usize) -> Result<Vec<Node>, String> {
        let mut out = Vec::new();
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            if ch == '|' || ch == ')' {
                break;
            }
            self.i += 1;
            let atom = match ch {
                '.' => Node::Any,
                '^' => Node::Start,
                '$' => Node::End,
                '(' => {
                    let g = self.alts(depth + 1)?;
                    if self.i >= self.c.len() || self.c[self.i] != ')' {
                        return Err("a '(' is not closed".into());
                    }
                    self.i += 1;
                    Node::Group(g)
                }
                '[' => self.class()?,
                '\\' => {
                    let e = *self.c.get(self.i).ok_or("the pattern ends with '\\'")?;
                    self.i += 1;
                    match class_of(e) {
                        Some((r, neg)) => Node::Class(r, neg),
                        None if e.is_ascii_alphanumeric() => return Err(format!("unknown escape '\\{e}'")),
                        None => Node::Char(e),
                    }
                }
                '*' | '+' | '?' => return Err(format!("'{ch}' has nothing to repeat")),
                c => Node::Char(c),
            };
            let atom = match self.c.get(self.i) {
                Some('*') => (1, Node::Repeat(Box::new(atom), 0, None)),
                Some('+') => (1, Node::Repeat(Box::new(atom), 1, None)),
                Some('?') => (1, Node::Repeat(Box::new(atom), 0, Some(1))),
                _ => (0, atom),
            };
            self.i += atom.0;
            if matches!(atom.1, Node::Repeat(ref a, ..) if matches!(**a, Node::Start | Node::End)) {
                return Err("an anchor cannot be repeated".into());
            }
            out.push(atom.1);
        }
        Ok(out)
    }

    fn class(&mut self) -> Result<Node, String> {
        let mut neg = false;
        if self.c.get(self.i) == Some(&'^') {
            neg = true;
            self.i += 1;
        }
        let mut ranges = Vec::new();
        let mut first = true;
        loop {
            let ch = *self.c.get(self.i).ok_or("a '[' is not closed")?;
            self.i += 1;
            if ch == ']' && !first {
                break;
            }
            first = false;
            let lo = if ch == '\\' {
                let e = *self.c.get(self.i).ok_or("a '[' is not closed")?;
                self.i += 1;
                match class_of(e) {
                    Some((r, false)) => {
                        ranges.extend(r);
                        continue;
                    }
                    Some((r, true)) => {
                        ranges.extend(all_but(r));
                        continue;
                    }
                    None if e.is_ascii_alphanumeric() => return Err(format!("unknown escape '\\{e}'")),
                    None => {}
                }
                e
            } else {
                ch
            };
            if self.c.get(self.i) == Some(&'-') && self.c.get(self.i + 1).is_some_and(|&n| n != ']') {
                let mut hi = self.c[self.i + 1];
                self.i += 2;
                if hi == '\\' {
                    hi = *self.c.get(self.i).ok_or("a '[' is not closed")?;
                    self.i += 1;
                    if hi.is_ascii_alphanumeric() {
                        return Err(format!("a range cannot end in '\\{hi}'"));
                    }
                }
                if hi < lo {
                    return Err(format!("range {lo}-{hi} is backwards"));
                }
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        Ok(Node::Class(ranges, neg))
    }
}

impl Regex {
    /// Compile `pattern`; `case_insensitive` folds ASCII case.
    pub fn new(pattern: &str, case_insensitive: bool) -> Result<Regex, String> {
        if pattern.chars().count() > 256 {
            return Err("the pattern is longer than 256 characters".into());
        }
        // escapes are case-sensitive (\d vs \D): fold everything but the character after a backslash
        let mut escaped = false;
        let chars: Vec<char> = pattern
            .chars()
            .map(|c| {
                let keep = escaped || !case_insensitive;
                escaped = c == '\\' && !escaped;
                if keep { c } else { fold_case(c) }
            })
            .collect();
        let mut p = Parser { c: &chars, i: 0 };
        let alts = p.alts(0)?;
        if p.i != chars.len() {
            return Err("unbalanced ')'".into());
        }
        Ok(Regex { alts, ci: case_insensitive, source: pattern.to_string() })
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// Does the pattern match anywhere in `text`?
    pub fn is_match(&self, text: &str) -> bool {
        let t: Vec<char> = if self.ci { text.chars().map(fold_case).collect() } else { text.chars().collect() };
        let mut steps = 0usize;
        (0..=t.len()).any(|start| self.alts.iter().any(|seq| m_seq(seq, &t, start, &mut steps, &mut |_, _| true)))
    }
}

/// Backtracking budget: a pathological pattern gives up (no match) instead of hanging the app.
const MAX_STEPS: usize = 200_000;

fn single(n: &Node, c: char) -> bool {
    match n {
        Node::Char(x) => *x == c,
        Node::Any => true,
        Node::Class(r, neg) => r.iter().any(|&(lo, hi)| c >= lo && c <= hi) != *neg,
        _ => false,
    }
}

fn m_seq(seq: &[Node], t: &[char], pos: usize, steps: &mut usize, k: &mut dyn FnMut(usize, &mut usize) -> bool) -> bool {
    *steps += 1;
    if *steps > MAX_STEPS {
        return false;
    }
    match seq.split_first() {
        None => k(pos, steps),
        Some((n, rest)) => m_node(n, t, pos, steps, &mut |p, s| m_seq(rest, t, p, s, k)),
    }
}

fn m_node(n: &Node, t: &[char], pos: usize, steps: &mut usize, k: &mut dyn FnMut(usize, &mut usize) -> bool) -> bool {
    match n {
        Node::Start => pos == 0 && k(pos, steps),
        Node::End => pos == t.len() && k(pos, steps),
        Node::Group(alts) => alts.iter().any(|seq| m_seq(seq, t, pos, steps, k)),
        Node::Repeat(inner, min, max) => m_rep(inner, *min, *max, 0, t, pos, steps, k),
        _ => pos < t.len() && single(n, t[pos]) && k(pos + 1, steps),
    }
}

#[allow(clippy::too_many_arguments)]
fn m_rep(inner: &Node, min: usize, max: Option<usize>, count: usize, t: &[char], pos: usize, steps: &mut usize, k: &mut dyn FnMut(usize, &mut usize) -> bool) -> bool {
    *steps += 1;
    if *steps > MAX_STEPS {
        return false;
    }
    // one character repeated needs no recursion per character: take all it can, then give back one at a time
    if !matches!(inner, Node::Start | Node::End | Node::Group(_) | Node::Repeat(..)) {
        let most = max.map_or(usize::MAX, |m| m - count);
        let mut n = 0;
        while n < most && pos + n < t.len() && single(inner, t[pos + n]) {
            n += 1;
        }
        *steps += n;
        loop {
            if count + n >= min && k(pos + n, steps) {
                return true;
            }
            if n == 0 || *steps > MAX_STEPS {
                return false;
            }
            n -= 1;
        }
    }
    // a repeated group recurses once per repetition: far more of them than any name holds would exhaust the stack
    if count > 500 {
        return false;
    }
    // greedy: one more first (an empty repetition never counts twice, which would loop)
    if max.is_none_or(|m| count < m) && m_node(inner, t, pos, steps, &mut |p, s| (p != pos || count < min) && m_rep(inner, min, max, count + 1, t, p, s, k)) {
        return true;
    }
    count >= min && k(pos, steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> bool {
        Regex::new(p, false).unwrap().is_match(t)
    }

    #[test]
    fn the_usual_channel_patterns_match() {
        assert!(m("^ImgB", "ImgBArea"));
        assert!(!m("^ImgB", "XImgB"));
        assert!(m("-T$", "Size-T") && !m("-T$", "Size-TA"));
        assert!(m("^(UV|V|B|YG|R)[0-9]+-A$", "YG12-A"));
        assert!(!m("^(UV|V|B|YG|R)[0-9]+-A$", "YG12-H") && !m("^(UV|V|B|YG|R)[0-9]+-A$", "BV421-A"));
        assert!(m("\\d\\d\\d", "BV421-A") && !m("\\d\\d\\d\\d", "BV421-A"));
        assert!(m("::", "PE-A :: CD4-A"));
        assert!(m("^P.*-A$", "PE-Cy7-A") && !m("^P.+7$", "PE-Cy7-A"));
        assert!(m("colou?r", "color") && m("colou?r", "colour") && !m("^colou?r$", "colouur"));
        assert!(m("[^a-z]", "abc1") && !m("^[^a-z]+$", "abc1"));
        assert!(m("a\\.b", "a.b") && !m("a\\.b", "axb"));
        assert!(m("", "anything"));
        assert!(m("(a|b)+c", "xxababc"));
    }

    #[test]
    fn case_folding_and_errors() {
        let r = Regex::new("^fitc", true).unwrap();
        assert!(r.is_match("FITC-A") && r.is_match("fitc-a"));
        assert!(Regex::new("\\D", true).unwrap().is_match("1a") && !Regex::new("^\\D+$", true).unwrap().is_match("12"));
        for bad in ["(ab", "ab)", "[ab", "*a", "\\q", "[z-a]", "^*"] {
            assert!(Regex::new(bad, false).is_err(), "{bad}");
        }
        // a pathological pattern stops instead of hanging
        let r = Regex::new("(a*)*b", false).unwrap();
        assert!(!r.is_match(&"a".repeat(40)));
    }
}
