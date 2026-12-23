//! Damaged FCS files: `Fcs::parse` must answer every one with `Ok` or `Err`, never a panic, an endless loop or a huge
//! allocation. Small valid files are built here (the crate's writer, and a hand builder for integer, double, mixed
//! and empty files), then damaged in seeded, repeatable ways. A failing case prints its seed so it can be replayed:
//!     DAMAGED_SEED=<seed> cargo test --release -p sf-fcs --test damaged_files -- --nocapture one_seed
//!
//! Huge `$TOT` / `$PAR` values are included: read first, `parse` checks `$PAR` against the number of TEXT keywords and
//! `$TOT x $PAR` against the DATA segment's length (`lib.rs`, "check them against what the file can actually hold")
//! before anything is sized by them, so they cannot ask for billions of values.

use sf_fcs::{write_fcs, Fcs, Param};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

/// SplitMix64: a tiny seeded generator (sf-fcs has no dependencies to draw one from).
struct Sm(u64);
impl Sm {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
}

/// A file described by its keywords (in order), its TEXT delimiter and its DATA bytes.
#[derive(Clone)]
struct Spec {
    kv: Vec<(String, String)>,
    delim: u8,
    data: Vec<u8>,
    /// Write the closing delimiter after the last value.
    closed: bool,
}

impl Spec {
    fn set(&mut self, k: &str, v: &str) {
        match self.kv.iter_mut().find(|(a, _)| a == k) {
            Some(e) => e.1 = v.to_string(),
            None => self.kv.push((k.to_string(), v.to_string())),
        }
    }
    fn remove(&mut self, k: &str) {
        self.kv.retain(|(a, _)| a != k);
    }
    /// Bytes with consistent HEADER offsets (TEXT at 58, DATA right after).
    fn bytes(&self) -> Vec<u8> {
        let mut t = vec![self.delim];
        for (k, v) in &self.kv {
            t.extend(k.as_bytes());
            t.push(self.delim);
            t.extend(v.as_bytes());
            t.push(self.delim);
        }
        if !self.closed {
            t.pop();
        }
        let t0 = 58usize;
        let t1 = t0 + t.len() - 1;
        let d0 = t1 + 1;
        let d1 = (d0 + self.data.len()).saturating_sub(1);
        let mut out = format!("FCS3.1    {t0:>8}{t1:>8}{d0:>8}{d1:>8}{:>8}{:>8}", 0, 0).into_bytes();
        out.resize(t0, b' ');
        out.extend(t);
        out.extend(&self.data);
        out
    }
}

fn base_kv(dtype: &str, byteord: &str, par: usize, tot: usize) -> Vec<(String, String)> {
    vec![
        ("$BYTEORD".into(), byteord.into()),
        ("$DATATYPE".into(), dtype.into()),
        ("$MODE".into(), "L".into()),
        ("$PAR".into(), par.to_string()),
        ("$TOT".into(), tot.to_string()),
        ("$NEXTDATA".into(), "0".into()),
    ]
}

/// Five small valid files: float LE, 16-bit integer BE with a log channel and Time, double, mixed types, no events.
fn bases() -> Vec<Spec> {
    let mut out = Vec::new();
    // float, little-endian, 3 x 20
    let mut kv = base_kv("F", "1,2,3,4", 3, 20);
    for (i, n) in ["FSC-A", "SSC-A", "FITC-A"].iter().enumerate() {
        let i = i + 1;
        kv.push((format!("$P{i}N"), n.to_string()));
        kv.push((format!("$P{i}B"), "32".into()));
        kv.push((format!("$P{i}R"), "262144".into()));
        kv.push((format!("$P{i}E"), "0,0".into()));
    }
    let data: Vec<u8> = (0..60).flat_map(|v| (v as f32 * 13.5 - 40.0).to_le_bytes()).collect();
    out.push(Spec { kv, delim: b'/', data, closed: true });
    // 16-bit integer, big-endian, 3 x 10, channel 2 log-amplified, channel 3 Time with $TIMESTEP
    let mut kv = base_kv("I", "2,1", 3, 10);
    kv.push(("$TIMESTEP".into(), "0.01".into()));
    for (i, (n, e)) in [("FL1", "0,0"), ("FL2-H", "4,1"), ("Time", "0,0")].iter().enumerate() {
        let i = i + 1;
        kv.push((format!("$P{i}N"), n.to_string()));
        kv.push((format!("$P{i}B"), "16".into()));
        kv.push((format!("$P{i}R"), "1024".into()));
        kv.push((format!("$P{i}E"), e.to_string()));
    }
    let data: Vec<u8> = (0..30u16).flat_map(|v| (v * 31 % 1024).to_be_bytes()).collect();
    out.push(Spec { kv, delim: b'|', data, closed: true });
    // double, little-endian, 2 x 8
    let mut kv = base_kv("D", "1,2,3,4", 2, 8);
    for i in 1..=2 {
        kv.push((format!("$P{i}N"), format!("CH{i}")));
        kv.push((format!("$P{i}B"), "64".into()));
        kv.push((format!("$P{i}R"), "1000".into()));
    }
    let data: Vec<u8> = (0..16).flat_map(|v| (v as f64 * 0.25).to_le_bytes()).collect();
    out.push(Spec { kv, delim: b'/', data, closed: true });
    // FCS 3.2 mixed: an 8-bit integer channel beside a float one, 2 x 5
    let mut kv = base_kv("F", "1,2,3,4", 2, 5);
    kv.extend([("$P1N", "IDX"), ("$P1B", "8"), ("$P1R", "256"), ("$P1DATATYPE", "I"), ("$P2N", "FL"), ("$P2B", "32"), ("$P2R", "1024")].map(|(a, b)| (a.to_string(), b.to_string())));
    let data: Vec<u8> = (0..5u8).flat_map(|i| std::iter::once(i * 7).chain((i as f32 * 2.5).to_le_bytes())).collect();
    out.push(Spec { kv, delim: b'/', data, closed: true });
    // no events
    let mut kv = base_kv("F", "1,2,3,4", 2, 0);
    kv.extend([("$P1N", "A"), ("$P1B", "32"), ("$P1R", "10"), ("$P2N", "B"), ("$P2B", "32"), ("$P2R", "10")].map(|(a, b)| (a.to_string(), b.to_string())));
    out.push(Spec { kv, delim: b'/', data: Vec::new(), closed: true });
    out
}

/// The crate's own writer, for a file exactly as StreamFLOW saves it.
fn written() -> Vec<u8> {
    let params: Vec<Param> = ["FSC-A", "PE/A", "Time"].iter().map(|n| Param { name: n.to_string(), stain: "CD4".into(), range: 1024.0, bits: 32, exponent: "0,0".into() }).collect();
    let ev: Vec<f32> = (0..36).map(|i| i as f32 * 3.0).collect();
    write_fcs(&params, &ev, &[("$CYT".into(), "Test".into())]).expect("the writer accepts a valid matrix")
}

const VALUES: &[&str] = &[
    "", " ", "0", "1", "-1", "2", "7", "17", "abc", "3.5", "1e400", "NaN", "inf", "-0", "65", "32", "64", "128",
    "4294967296", "2147483648", "18446744073709551615", "99999999999999999999", "1000000000", "999999", "0,0", "4,0",
    "1000,1", "-2,1", "I", "F", "D", "A", "4,3,2,1", "1,2", "3,1,2,4", "C", "L",
];

/// Keywords worth damaging.
fn keys(spec: &Spec) -> Vec<String> {
    let mut k: Vec<String> = ["$PAR", "$TOT", "$DATATYPE", "$BYTEORD", "$MODE", "$BEGINDATA", "$ENDDATA", "$TIMESTEP", "$NEXTDATA"].iter().map(|s| s.to_string()).collect();
    k.extend(spec.kv.iter().filter(|(a, _)| a.starts_with("$P") && a.as_bytes().get(2).is_some_and(|c| c.is_ascii_digit())).map(|(a, _)| a.clone()));
    k.extend(["$P1DATATYPE", "$P2DATATYPE", "$P9N", "$P0N"].iter().map(|s| s.to_string()));
    k
}

/// One damaged file from `seed`: the base, the kind of damage, and the bytes.
fn damaged(seed: u64) -> (String, Vec<u8>) {
    let mut r = Sm(seed);
    let bases = bases();
    let which = r.below(bases.len() + 1);
    let mut spec = if which < bases.len() { Some(bases[which].clone()) } else { None };
    let kinds = 13;
    let kind = r.below(kinds);
    let rounds = if r.below(5) == 0 { 2 } else { 1 };
    let mut desc = format!("base {which}");
    let mut bytes: Vec<u8> = spec.as_ref().map_or_else(written, Spec::bytes);
    for round in 0..rounds {
        let kind = if round == 0 { kind } else { r.below(kinds) };
        match kind {
            // cut short anywhere
            0 => {
                let at = r.below(bytes.len() + 1);
                bytes.truncate(at);
                desc += &format!(", cut to {at} bytes");
            }
            // flip 1..8 random bytes
            1 => {
                for _ in 0..1 + r.below(8) {
                    if bytes.is_empty() {
                        break;
                    }
                    let i = r.below(bytes.len());
                    bytes[i] ^= 1 << r.below(8);
                }
                desc += ", bytes flipped";
            }
            // a HEADER offset field replaced
            2 => {
                let f = r.below(6);
                let v = *r.pick(&["0", "-1", "99999999", "       ", "abcdefgh", "1", "57", "58", "10", "4294967"]);
                let s = format!("{v:>8}");
                if bytes.len() >= 10 + (f + 1) * 8 {
                    bytes[10 + f * 8..18 + f * 8].copy_from_slice(&s.as_bytes()[..8]);
                }
                desc += &format!(", header field {f} = '{v}'");
            }
            // a keyword set to a damaged value (offsets kept consistent)
            3 | 4 if spec.is_some() => {
                let s = spec.as_mut().expect("checked");
                let ks = keys(s);
                let k = r.pick(&ks).clone();
                if kind == 3 {
                    let v = *r.pick(VALUES);
                    s.set(&k, v);
                    desc += &format!(", {k} = '{v}'");
                } else {
                    s.remove(&k);
                    desc += &format!(", {k} removed");
                }
                bytes = s.bytes();
            }
            // the delimiter: changed in the first byte only, or a different one throughout
            5 if spec.is_some() => {
                let s = spec.as_mut().expect("checked");
                if r.below(2) == 0 {
                    let d = *r.pick(&[b'/', b'|', b' ', b'$', b'1', b'\\', 0u8, 255u8]);
                    bytes = s.bytes();
                    bytes[58] = d;
                    desc += &format!(", first TEXT byte {d}");
                } else {
                    s.delim = *r.pick(&[b'$', b'P', b'1', b',', b' ']);
                    bytes = s.bytes();
                    desc += &format!(", delimiter '{}'", s.delim as char);
                }
            }
            // DATA longer or shorter than the offsets say
            6 if spec.is_some() => {
                let s = spec.as_mut().expect("checked");
                let mut b = s.bytes();
                if r.below(2) == 0 && !s.data.is_empty() {
                    let cut = 1 + r.below(s.data.len());
                    b.truncate(b.len() - cut);
                    desc += &format!(", DATA {cut} bytes short");
                } else {
                    let extra = 1 + r.below(40);
                    b.extend((0..extra).map(|_| r.next() as u8));
                    desc += &format!(", {extra} bytes appended");
                }
                bytes = b;
            }
            // random bytes inserted in TEXT
            7 => {
                let n = 1 + r.below(12);
                let at = if bytes.len() > 59 { 59 + r.below(bytes.len() - 59) } else { bytes.len() };
                let ins: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
                bytes.splice(at..at, ins);
                desc += &format!(", {n} bytes inserted at {at}");
            }
            // tiny or empty files
            8 => {
                bytes = r.pick(&[&b""[..], b"F", b"FCS", b"FCS3.1", b"FCS3.1    ", &[0u8; 58][..], b"FCS3.1          58      58       0       0       0       0"]).to_vec();
                desc += &format!(", tiny file of {} bytes", bytes.len());
            }
            // HEADER offsets pointing into each other or the data
            9 => {
                let l = bytes.len();
                let fields = [0, 10, 58, l / 2, l.saturating_sub(1), l, l + 1];
                for f in 0..4 {
                    let v = *r.pick(&fields);
                    let s = format!("{v:>8}");
                    if bytes.len() >= 18 + f * 8 && s.len() == 8 {
                        bytes[10 + f * 8..18 + f * 8].copy_from_slice(s.as_bytes());
                    }
                }
                desc += ", HEADER offsets shuffled";
            }
            // TEXT not closed by its delimiter
            10 if spec.is_some() => {
                let s = spec.as_mut().expect("checked");
                s.closed = false;
                bytes = s.bytes();
                desc += ", TEXT unclosed";
            }
            // garbage after a valid-looking header
            11 => {
                let n = r.below(400);
                let mut b = b"FCS3.1          58     200     201     300       0       0".to_vec();
                b.extend((0..n).map(|_| r.next() as u8));
                bytes = b;
                desc += &format!(", random body of {n} bytes");
            }
            // a doubled delimiter or keyword-only TEXT
            _ => {
                if let Some(s) = spec.as_mut() {
                    let k = r.below(s.kv.len().max(1));
                    if r.below(2) == 0 && k < s.kv.len() {
                        let d = s.delim as char;
                        s.kv[k].1 = format!("{d}{}", s.kv[k].1);
                        desc += &format!(", value of {} starts with the delimiter", s.kv[k].0);
                    } else {
                        s.kv.truncate(k);
                        desc += &format!(", only the first {k} keywords");
                    }
                    bytes = s.bytes();
                } else {
                    bytes.reverse();
                    desc += ", reversed";
                }
            }
        }
        if round == 0 && rounds == 2 {
            desc += " +";
        }
    }
    (desc, bytes)
}

static WHERE: Mutex<Option<String>> = Mutex::new(None);
/// How many damaged files parsed Ok (to show the run reaches past the first checks).
static OKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Parse, and when it succeeds check the result is usable without a panic downstream.
fn check(b: &[u8]) -> Result<(), String> {
    match Fcs::parse(b) {
        Err(_) => Ok(()),
        Ok(f) => {
            OKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = f.params.len();
            if f.events.len() != f.n_events * p {
                return Err(format!("parse returned Ok with {} values for {} events x {p} parameters", f.events.len(), f.n_events));
            }
            for prm in &f.params {
                let _ = f.column(&prm.name);
            }
            Ok(())
        }
    }
}

/// Runs `cases` seeds; returns `(seed, description, problem)` for each failure. Fails the run if any single case takes
/// longer than `per_case` or the whole run longer than `budget` (an endless loop).
fn run(first: u64, cases: u64, per_case: Duration, budget: Duration) -> Vec<(u64, String, String)> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        *WHERE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{loc}: {info}"));
    }));
    let (tx, rx) = mpsc::channel::<(u64, Option<(String, String)>)>();
    std::thread::spawn(move || {
        for seed in first..first + cases {
            let (desc, bytes) = damaged(seed);
            let t = Instant::now();
            let res = catch_unwind(AssertUnwindSafe(|| check(&bytes)));
            let el = t.elapsed();
            let problem = match res {
                Ok(Ok(())) if el <= per_case => None,
                Ok(Ok(())) => Some(format!("took {el:?}")),
                Ok(Err(e)) => Some(e),
                Err(_) => Some(format!("panic at {}", WHERE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default())),
            };
            if tx.send((seed, problem.map(|p| (desc, p)))).is_err() {
                return;
            }
        }
    });
    let start = Instant::now();
    let mut found = Vec::new();
    let mut done = 0;
    while done < cases {
        let left = budget.saturating_sub(start.elapsed());
        match rx.recv_timeout(left) {
            Ok((seed, p)) => {
                done += 1;
                if let Some((d, e)) = p {
                    found.push((seed, d, e));
                }
            }
            Err(_) => {
                std::panic::set_hook(previous);
                panic!("stopped after {done} of {cases} cases: seed {} has run past the time budget (an endless loop?)", first + done);
            }
        }
    }
    std::panic::set_hook(previous);
    found
}

/// Seeds that show bugs; listed in the report and tested on their own (ignored) below.
const KNOWN_BUGS: &[u64] = &[];

#[test]
fn three_thousand_damaged_files_get_an_answer() {
    // DAMAGED_CASES=<n> runs more (the report's exploratory run used 200,000)
    let cases = std::env::var("DAMAGED_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(3000u64);
    let found: Vec<_> = run(1, cases, Duration::from_secs(2), Duration::from_secs(50.max(cases / 40))).into_iter().filter(|(s, _, _)| !KNOWN_BUGS.contains(s)).collect();
    for (s, d, e) in &found {
        eprintln!("seed {s}: {d}: {e}");
    }
    let oks = OKS.load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("{cases} damaged files: {oks} read (some repaired), the rest refused with a message");
    assert!(oks as u64 > cases / 10, "too few damaged files got past the first checks ({oks}); the damage is not exercising the reader");
    assert!(found.is_empty(), "{} damaged files were not answered with Ok or Err", found.len());
}

#[test]
fn every_base_file_reads() {
    for (i, s) in bases().iter().enumerate() {
        let f = Fcs::parse(&s.bytes()).unwrap_or_else(|e| panic!("base {i}: {e}"));
        assert!(f.repairs.is_empty(), "base {i}: {:?}", f.repairs);
    }
    assert_eq!(Fcs::parse(&written()).map(|f| f.n_events).ok(), Some(12));
}

/// Replay one seed: `DAMAGED_SEED=<seed>`.
#[test]
fn one_seed() {
    let Some(seed) = std::env::var("DAMAGED_SEED").ok().and_then(|s| s.parse::<u64>().ok()) else { return };
    let (desc, bytes) = damaged(seed);
    eprintln!("seed {seed}: {desc}; {} bytes: {:?}", bytes.len(), String::from_utf8_lossy(&bytes));
    let _ = check(&bytes);
}
