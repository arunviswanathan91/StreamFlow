//! Damaged GatingML and FlowJo workspace files: `from_gatingml` and `parse_wsp` must answer every one with `Ok` or
//! `Err`, never a panic or an endless loop. Valid documents (FlowKit's GatingML export kept in `tests/data`, a short
//! hand-written GatingML, and the hand-written workspace of `wsp_synth.rs`) are damaged in seeded, repeatable ways.
//! A failing case prints its seed; replay one with
//!     DAMAGED_SEED=<seed> DAMAGED_READER=gml|wsp cargo test --release -p sf-gating --test damaged_files -- --nocapture one_seed
//!
//! Memory: the XML reader caps nesting at 2,000 levels and builds only what the text holds; the workspace reader caps a
//! compensation matrix at 1,024 detectors and checks that every cell is written before it allocates the matrix. No
//! damage here can ask for more than a few times the document's own size.

use sf_gating::gatingml_import::from_gatingml;
use sf_gating::wsp::parse_wsp;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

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

const NS: &str = r#"xmlns:gating="http://www.isac-net.org/std/Gating-ML/v2.0/gating" xmlns:data-type="http://www.isac-net.org/std/Gating-ML/v2.0/datatypes" xmlns:transforms="http://www.isac-net.org/std/Gating-ML/v2.0/transformations""#;

fn flowkit_gml() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gatingml_import_flowkit.xml")).expect("tests/data/gatingml_import_flowkit.xml")
}

/// A short GatingML with every gate kind the importer reads, a Boolean gate and an ellipse.
fn small_gml() -> String {
    format!(
        r#"<?xml version="1.0"?>
<gating:Gating-ML {NS}>
 <transforms:transformation transforms:id="lg"><transforms:logicle transforms:T="262144" transforms:W="0.5" transforms:M="4.5" transforms:A="0"/></transforms:transformation>
 <transforms:transformation transforms:id="as"><transforms:fasinh transforms:T="1000" transforms:M="4" transforms:A="0"/></transforms:transformation>
 <gating:RectangleGate gating:id="R"><gating:dimension gating:min="10" gating:max="900"><data-type:fcs-dimension data-type:name="A"/></gating:dimension></gating:RectangleGate>
 <gating:PolygonGate gating:id="P" gating:parent_id="R">
  <gating:dimension gating:transformation-ref="lg"><data-type:fcs-dimension data-type:name="A"/></gating:dimension>
  <gating:dimension gating:transformation-ref="as"><data-type:fcs-dimension data-type:name="B"/></gating:dimension>
  <gating:vertex><gating:coordinate data-type:value="0.1"/><gating:coordinate data-type:value="0.1"/></gating:vertex>
  <gating:vertex><gating:coordinate data-type:value="0.9"/><gating:coordinate data-type:value="0.2"/></gating:vertex>
  <gating:vertex><gating:coordinate data-type:value="0.5"/><gating:coordinate data-type:value="0.8"/></gating:vertex>
 </gating:PolygonGate>
 <gating:EllipsoidGate gating:id="E">
  <gating:dimension gating:compensation-ref="FCS"><data-type:fcs-dimension data-type:name="A"/></gating:dimension>
  <gating:dimension><data-type:fcs-dimension data-type:name="B"/></gating:dimension>
  <gating:mean><gating:coordinate data-type:value="5"/><gating:coordinate data-type:value="6"/></gating:mean>
  <gating:covarianceMatrix><gating:row><gating:entry data-type:value="2"/><gating:entry data-type:value="0.5"/></gating:row><gating:row><gating:entry data-type:value="0.5"/><gating:entry data-type:value="1"/></gating:row></gating:covarianceMatrix>
  <gating:distanceSquare data-type:value="4"/>
 </gating:EllipsoidGate>
 <gating:BooleanGate gating:id="B1" gating:parent_id="R"><gating:and><gating:gateReference gating:ref="P"/><gating:gateReference gating:ref="E" gating:use-as-complement="true"/></gating:and></gating:BooleanGate>
</gating:Gating-ML>"#
    )
}

/// The workspace of `wsp_synth.rs` (same text), with a compensation matrix added.
fn workspace() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Workspace {NS}>
 <SampleList>
  <Sample>
   <DataSet uri="file:/C:/data/My%20Run/s1.fcs" sampleID="1"/>
   <spilloverMatrix prefix="Comp-"><parameters><parameter name="X"/><parameter name="W"/></parameters>
    <spillover parameter="X"><coefficient parameter="X" value="1"/><coefficient parameter="W" value="0.1"/></spillover>
    <spillover parameter="W"><coefficient parameter="X" value="0.05"/><coefficient parameter="W" value="1"/></spillover>
   </spilloverMatrix>
   <Transformations>
    <transforms:linear transforms:minRange="0" transforms:maxRange="10"><data-type:parameter data-type:name="X"/></transforms:linear>
    <transforms:biex transforms:length="256" transforms:maxRange="262144" transforms:neg="0" transforms:width="-10" transforms:pos="4.41854"><data-type:parameter data-type:name="Y"/></transforms:biex>
    <transforms:logicle transforms:T="262144" transforms:W="0.5" transforms:M="4.5" transforms:A="0"><data-type:parameter data-type:name="V"/></transforms:logicle>
    <transforms:log transforms:offset="1" transforms:decades="5"><data-type:parameter data-type:name="U"/></transforms:log>
    <transforms:fasinh transforms:T="1" transforms:A="0" transforms:M="1"><data-type:parameter data-type:name="Z"/></transforms:fasinh>
    <transforms:linear transforms:minRange="0" transforms:maxRange="10"><data-type:parameter data-type:name="W"/></transforms:linear>
   </Transformations>
   <SampleNode name="s1.fcs" count="10">
    <Subpopulations>
     <Population name="Box" count="4">
      <Gate id="a"><gating:RectangleGate gating:eventsInside="1">
        <gating:dimension gating:min="2" gating:max="6"><data-type:fcs-dimension data-type:name="X"/></gating:dimension>
        <gating:dimension gating:min="-5" gating:max="50"><data-type:fcs-dimension data-type:name="Y"/></gating:dimension>
      </gating:RectangleGate></Gate>
      <Subpopulations>
       <Population name="HighX" count="2">
        <Gate id="b"><gating:RectangleGate gating:eventsInside="1">
          <gating:dimension gating:min="4"><data-type:fcs-dimension data-type:name="V"/></gating:dimension>
        </gating:RectangleGate></Gate>
       </Population>
      </Subpopulations>
     </Population>
     <Population name="Tri" count="3">
      <Gate id="d"><gating:PolygonGate gating:eventsInside="1">
        <gating:dimension><data-type:fcs-dimension data-type:name="X"/></gating:dimension>
        <gating:dimension><data-type:fcs-dimension data-type:name="U"/></gating:dimension>
        <gating:vertex><gating:coordinate data-type:value="0"/><gating:coordinate data-type:value="1"/></gating:vertex>
        <gating:vertex><gating:coordinate data-type:value="10"/><gating:coordinate data-type:value="1"/></gating:vertex>
        <gating:vertex><gating:coordinate data-type:value="0"/><gating:coordinate data-type:value="10"/></gating:vertex>
      </gating:PolygonGate></Gate>
     </Population>
     <Population name="Round" count="3">
      <Gate id="e"><gating:EllipsoidGate gating:eventsInside="1">
        <gating:dimension><data-type:fcs-dimension data-type:name="X"/></gating:dimension>
        <gating:dimension><data-type:fcs-dimension data-type:name="W"/></gating:dimension>
        <gating:foci>
         <gating:vertex><gating:coordinate data-type:value="194.5107"/><gating:coordinate data-type:value="128"/></gating:vertex>
         <gating:vertex><gating:coordinate data-type:value="61.4893"/><gating:coordinate data-type:value="128"/></gating:vertex>
        </gating:foci>
        <gating:edge>
         <gating:vertex><gating:coordinate data-type:value="204.8"/><gating:coordinate data-type:value="128"/></gating:vertex>
         <gating:vertex><gating:coordinate data-type:value="51.2"/><gating:coordinate data-type:value="128"/></gating:vertex>
         <gating:vertex><gating:coordinate data-type:value="128"/><gating:coordinate data-type:value="166.4"/></gating:vertex>
         <gating:vertex><gating:coordinate data-type:value="128"/><gating:coordinate data-type:value="89.6"/></gating:vertex>
        </gating:edge>
      </gating:EllipsoidGate></Gate>
     </Population>
     <AndNode name="Both" count="4"><Dependents><Dependent name="Box"/><Dependent name="Tri"/></Dependents></AndNode>
     <NotNode name="NotHigh" count="8"><Dependents><Dependent name="Box/HighX"/></Dependents>
      <Subpopulations>
       <Population name="LowW" count="2">
        <Gate id="i"><gating:RectangleGate><gating:dimension gating:max="2"><data-type:fcs-dimension data-type:name="Comp-W"/></gating:dimension></gating:RectangleGate></Gate>
       </Population>
      </Subpopulations>
     </NotNode>
    </Subpopulations>
   </SampleNode>
  </Sample>
 </SampleList>
</Workspace>"#
    )
}

const NUMBERS: &[&str] = &["NaN", "inf", "-inf", "1e308", "-1e308", "1e-320", "0", "-0", "", " ", "x", "-1", "1", "4.5e300", "262144", "0.5", "-10", "1e5", "3,4", "0x10"];
const TAGS: &[&str] = &["RectangleGate", "PolygonGate", "EllipsoidGate", "BooleanGate", "QuadrantGate", "Population", "Subpopulations", "dimension", "vertex", "coordinate", "fcs-dimension", "and", "or", "not", "gateReference", "transformation", "logicle", "hyperlog", "flog", "biex", "Gate", "Sample", "SampleNode", "spillover", "coefficient", "parameters", "x"];

/// Byte offsets of every attribute value (`="..."`): (start of value, end quote).
fn attr_values(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'=' && b[i + 1] == b'"' {
            if let Some(e) = s[i + 2..].find('"') {
                out.push((i + 2, i + 2 + e));
                i += 2 + e;
            }
        }
        i += 1;
    }
    out
}

/// Byte offsets of element names right after `<` or `</`.
fn tag_names(s: &str) -> Vec<(usize, usize)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    for i in 0..b.len() {
        if b[i] == b'<' {
            let st = if b.get(i + 1) == Some(&b'/') { i + 2 } else { i + 1 };
            let mut e = st;
            while e < b.len() && (b[e].is_ascii_alphanumeric() || b[e] == b':' || b[e] == b'-' || b[e] == b'_') {
                e += 1;
            }
            if e > st {
                // keep the prefix, change the local name
                let local = s[st..e].rfind(':').map_or(st, |p| st + p + 1);
                out.push((local, e));
            }
        }
    }
    out
}

fn line_spans(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut st = 0;
    for (i, c) in s.char_indices() {
        if c == '\n' {
            out.push((st, i + 1));
            st = i + 1;
        }
    }
    out.push((st, s.len()));
    out
}

/// One damaged document from `seed` (`wsp` picks the workspace base, else a GatingML base).
fn damaged(seed: u64, wsp: bool) -> (String, String) {
    let mut r = Sm(seed);
    let mut s = if wsp { workspace() } else if r.below(2) == 0 { flowkit_gml() } else { small_gml() };
    let mut desc = String::new();
    let rounds = 1 + usize::from(r.below(4) == 0);
    for _ in 0..rounds {
        match r.below(13) {
            0 => {
                let mut at = r.below(s.len() + 1);
                while !s.is_char_boundary(at) {
                    at -= 1;
                }
                s.truncate(at);
                desc += &format!("cut to {at} bytes; ");
            }
            1 => {
                let mut b = s.into_bytes();
                for _ in 0..1 + r.below(8) {
                    if !b.is_empty() {
                        let i = r.below(b.len());
                        b[i] ^= 1 << r.below(8);
                    }
                }
                s = String::from_utf8_lossy(&b).into_owned();
                desc += "bytes flipped; ";
            }
            2 | 3 | 4 => {
                let vs = attr_values(&s);
                if !vs.is_empty() {
                    let (a, z) = *r.pick(&vs);
                    let v = *r.pick(NUMBERS);
                    desc += &format!("attribute '{}' -> '{v}'; ", &s[a..z]);
                    s.replace_range(a..z, v);
                }
            }
            5 => {
                let ts = tag_names(&s);
                if !ts.is_empty() {
                    let (a, z) = *r.pick(&ts);
                    let t = *r.pick(TAGS);
                    desc += &format!("tag '{}' -> '{t}'; ", &s[a..z]);
                    s.replace_range(a..z, t);
                }
            }
            6 => {
                let ls = line_spans(&s);
                let (a, z) = *r.pick(&ls);
                desc += &format!("line {a}..{z} removed; ");
                s.replace_range(a..z, "");
            }
            7 => {
                let ls = line_spans(&s);
                let (a, z) = *r.pick(&ls);
                let copy = s[a..z].to_string();
                let times = 1 + r.below(3);
                desc += &format!("line {a}..{z} repeated {times}x; ");
                for _ in 0..times {
                    s.insert_str(z, &copy);
                }
            }
            8 => {
                // one of the markup characters removed
                let pos: Vec<usize> = s.char_indices().filter(|(_, c)| matches!(c, '<' | '>' | '"' | '/' | '=')).map(|(i, _)| i).collect();
                if !pos.is_empty() {
                    let i = *r.pick(&pos);
                    desc += &format!("'{}' at {i} removed; ", &s[i..i + 1]);
                    s.remove(i);
                }
            }
            9 => {
                // deep nesting: a run of wrapper elements just inside the root
                let depth = *r.pick(&[10usize, 500, 1990, 1999, 2000, 2001, 5000]);
                let name = *r.pick(&["x", "Subpopulations", "dimension", "gating:and"]);
                if let Some(p) = s.find("?>").map(|p| p + 2).and_then(|p| s[p..].find('>').map(|q| p + q + 1)) {
                    let open: String = std::iter::repeat(format!("<{name}>")).take(depth).collect();
                    let close: String = std::iter::repeat(format!("</{name}>")).take(depth).collect();
                    s.insert_str(p, &(open + &close));
                }
                desc += &format!("{depth} nested <{name}>; ");
            }
            10 => {
                // entity and character-reference oddities
                let ins = *r.pick(&["&amp;", "&#0;", "&#x110000;", "&#99999999999;", "&bogus;", "&", "&#;", "<![CDATA[", "<!--", "<!DOCTYPE x [<!ENTITY a \"aaaa\">]>", "<?pi", "]]>"]);
                let vs = attr_values(&s);
                let at = if !vs.is_empty() && r.below(2) == 0 { r.pick(&vs).0 } else { s.find("<gating").or_else(|| s.find("<Sample")).unwrap_or(0) };
                s.insert_str(at, ins);
                desc += &format!("'{ins}' inserted at {at}; ");
            }
            11 => {
                s = r.pick(&["", " ", "<", "<a", "<?xml version=\"1.0\"?>", "<Workspace/>", "<Workspace><SampleList/></Workspace>", "<Gating-ML/>", "<gating:Gating-ML></gating:Gating-ML>", "\u{feff}", "<x></y>", "<a b='1' b='2'/>"]).to_string();
                desc += &format!("replaced by '{s}'; ");
            }
            _ => {
                // a region copied elsewhere (duplicate ids, elements in odd places)
                let ls = line_spans(&s);
                let (a, _) = *r.pick(&ls);
                let (_, z) = *r.pick(&ls);
                if a < z {
                    let chunk = s[a..z].to_string();
                    let (at, _) = *r.pick(&ls);
                    s.insert_str(at, &chunk);
                    desc += &format!("lines {a}..{z} copied to {at}; ");
                }
            }
        }
    }
    (desc, s)
}

static WHERE: Mutex<Option<String>> = Mutex::new(None);
/// Documents that imported Ok, per reader (GatingML, workspace).
static OKS: [std::sync::atomic::AtomicUsize; 2] = [std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0)];

fn check(text: &str, wsp: bool) {
    let ok = if wsp { parse_wsp(text).is_ok() } else { from_gatingml(text, "Comp-").is_ok() };
    if ok {
        OKS[usize::from(wsp)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Runs the seeds on a worker thread (8 MB stack, like the app's main thread); returns the failures.
fn run(first: u64, cases: u64, wsp: bool, per_case: Duration, budget: Duration, skip: &'static [u64]) -> Vec<(u64, String, String)> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        *WHERE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{loc}: {info}"));
    }));
    let (tx, rx) = mpsc::channel::<(u64, Option<(String, String)>)>();
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            for seed in first..first + cases {
                if skip.contains(&seed) {
                    let _ = tx.send((seed, None));
                    continue;
                }
                let (desc, text) = damaged(seed, wsp);
                let t = Instant::now();
                let res = catch_unwind(AssertUnwindSafe(|| check(&text, wsp)));
                let el = t.elapsed();
                let problem = match res {
                    Ok(()) if el <= per_case => None,
                    Ok(()) => Some(format!("took {el:?}")),
                    Err(_) => Some(format!("panic at {}", WHERE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default())),
                };
                if tx.send((seed, problem.map(|p| (desc, p)))).is_err() {
                    return;
                }
            }
        })
        .expect("a worker thread");
    let start = Instant::now();
    let (mut found, mut done) = (Vec::new(), 0);
    while done < cases {
        match rx.recv_timeout(budget.saturating_sub(start.elapsed())) {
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

fn cases() -> u64 {
    std::env::var("DAMAGED_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(2500)
}

/// Seeds that show bugs (listed in the report, each tested on its own below and ignored).
const GML_BUGS: &[u64] = &[];
const WSP_BUGS: &[u64] = &[];

#[test]
fn damaged_gatingml_gets_an_answer() {
    let n = cases();
    let found = run(1, n, false, Duration::from_secs(2), Duration::from_secs(25.max(n / 60)), GML_BUGS);
    let oks = OKS[0].load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("GatingML: {n} damaged documents, {oks} imported, {} failures", found.len());
    assert!(oks as u64 > n / 10, "too few documents got past the XML reader ({oks})");
    for (s, d, e) in &found {
        eprintln!("gml seed {s}: {d}{e}");
    }
    assert!(found.is_empty(), "{} damaged GatingML documents were not answered", found.len());
}

#[test]
fn damaged_workspaces_get_an_answer() {
    let n = cases();
    let found = run(1, n, true, Duration::from_secs(2), Duration::from_secs(25.max(n / 60)), WSP_BUGS);
    let oks = OKS[1].load(std::sync::atomic::Ordering::Relaxed);
    eprintln!("workspace: {n} damaged documents, {oks} imported, {} failures", found.len());
    assert!(oks as u64 > n / 10, "too few documents got past the XML reader ({oks})");
    for (s, d, e) in &found {
        eprintln!("wsp seed {s}: {d}{e}");
    }
    assert!(found.is_empty(), "{} damaged workspaces were not answered", found.len());
}

#[test]
fn the_undamaged_documents_import() {
    assert!(from_gatingml(&flowkit_gml(), "Comp-").is_ok());
    let i = from_gatingml(&small_gml(), "Comp-").unwrap();
    assert!(i.notes.is_empty(), "{:?}", i.notes);
    let w = parse_wsp(&workspace()).unwrap();
    assert_eq!(w.len(), 1);
    assert!(w[0].comp.is_some(), "{:?}", w[0].warnings);
}

#[test]
fn long_chains_and_deep_trees_get_an_answer() {
    // 3,000 GatingML gates, each the parent of the next, listed child first (the importer's slowest order)
    let mut g = format!("<gating:Gating-ML {NS}>");
    for i in (0..3000).rev() {
        let parent = if i == 0 { String::new() } else { format!(" gating:parent_id=\"g{}\"", i - 1) };
        g += &format!("<gating:RectangleGate gating:id=\"g{i}\"{parent}><gating:dimension gating:min=\"{i}\"><data-type:fcs-dimension data-type:name=\"A\"/></gating:dimension></gating:RectangleGate>");
    }
    g += "</gating:Gating-ML>";
    let t = Instant::now();
    let imp = from_gatingml(&g, "Comp-");
    assert!(imp.is_ok() && t.elapsed() < Duration::from_secs(20), "{:?} in {:?}", imp.err(), t.elapsed());
    // a workspace population tree 600 levels deep (3 XML levels per population: 1,800 < the 2,000 cap)
    let mut w = String::from("<Workspace><SampleList><Sample><SampleNode name=\"s\">");
    for k in 0..600 {
        w += &format!("<Subpopulations><Population name=\"p{k}\"><Gate><RectangleGate><dimension min=\"{k}\"><fcs-dimension name=\"A\"/></dimension></RectangleGate></Gate>");
    }
    for _ in 0..600 {
        w += "</Population></Subpopulations>";
    }
    w += "</SampleNode></Sample></SampleList></Workspace>";
    let res = std::thread::Builder::new().stack_size(8 << 20).spawn(move || parse_wsp(&w).map(|s| s[0].tree.len())).unwrap().join();
    assert!(matches!(res, Ok(Ok(601))), "{res:?}");
}

/// The deepest nesting the XML reader accepts (1,999 open elements), parsed and dropped on a 1 MB stack (the default
/// main-thread stack on Windows). `DAMAGED_STACK_KB=<kB>` probes other sizes (64 kB overflows: the element tree is
/// dropped recursively; see the report). A stack overflow aborts the whole test binary rather than failing one test.
#[test]
fn deepest_nesting_on_a_small_stack() {
    let kb = std::env::var("DAMAGED_STACK_KB").ok().and_then(|s| s.parse::<usize>().ok()).unwrap_or(1024);
    let depth = 1999;
    let doc = format!("<Workspace>{}{}</Workspace>", "<x>".repeat(depth - 1), "</x>".repeat(depth - 1));
    let gml = format!("<gating:Gating-ML {NS}>{}{}</gating:Gating-ML>", "<x>".repeat(depth - 1), "</x>".repeat(depth - 1));
    let h = std::thread::Builder::new().stack_size(kb << 10).spawn(move || (parse_wsp(&doc).is_err(), from_gatingml(&gml, "Comp-").is_err())).unwrap();
    let res = h.join();
    eprintln!("{kb} kB stack, {depth} levels: {res:?}");
    assert!(matches!(res, Ok((true, true))), "neither document holds anything to import: both are errors");
}

/// Replay one seed: `DAMAGED_SEED=<seed> DAMAGED_READER=gml|wsp`.
#[test]
fn one_seed() {
    let Some(seed) = std::env::var("DAMAGED_SEED").ok().and_then(|s| s.parse::<u64>().ok()) else { return };
    let wsp = std::env::var("DAMAGED_READER").is_ok_and(|v| v == "wsp");
    let (desc, text) = damaged(seed, wsp);
    eprintln!("seed {seed}: {desc}\n{text}");
    check(&text, wsp);
}
