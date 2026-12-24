//! When a panel is full: two markers in one colour, the room left for one more, the controls to stain first, and
//! brightness from the user's own tubes. All of it works on a [`Suggestion`] and answers in the panel's own terms
//! (detectors, spread factors of [`crate::panel::hotspots`]).

use crate::dyelib::DyeLibrary;
use crate::panel::hotspots;
use crate::panelbuild::{predict, signature_matrix, suggest_sold, Curves, Cytometer, DetRef, Kind, Marker, Options, Sold, Spread, Suggestion, MIN_SIGNAL};
use std::collections::BTreeMap;

/// Two markers never found on the same cell, read in one colour. A bright event in it says "a or b"; row `by`, on
/// one of the two cell types only, says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    pub a: usize,
    pub b: usize,
    pub by: usize,
}

/// Why a pair cannot share a colour, or `None`. Whether the two really never meet on a cell is the user's knowledge:
/// the program checks only what the panel itself says.
pub fn share_problem(markers: &[Marker], same_cells: &[(String, String)], others: &[Share], s: Share) -> Option<String> {
    let (Some(a), Some(b), Some(by)) = (markers.get(s.a), markers.get(s.b), markers.get(s.by)) else { return Some("a row of the pair is not in the panel".into()) };
    if s.a == s.b || s.by == s.a || s.by == s.b {
        return Some("the pair and the marker that tells it apart must be three rows".into());
    }
    if [a, b, by].iter().any(|m| m.kind != Kind::Antigen) {
        return Some("only antigens can share a colour".into());
    }
    if same_cells.iter().any(|(x, y)| (*x == a.name && *y == b.name) || (*x == b.name && *y == a.name)) {
        return Some(format!("{} and {} are found on the same cells", a.name, b.name));
    }
    if others.iter().filter(|o| **o != s).any(|o| [o.a, o.b].iter().any(|r| [s.a, s.b].contains(r))) {
        return Some("a marker can share with one other only".into());
    }
    // the marker that tells a pair apart must be readable on its own
    if others.iter().any(|o| o.a == s.by || o.b == s.by || (*o != s && (s.a == o.by || s.b == o.by))) {
        return Some(format!("{} must keep a colour of its own: it tells another pair apart", if others.iter().any(|o| o.a == s.by || o.b == s.by) { &by.name } else if others.iter().any(|o| o.by == s.a) { &a.name } else { &b.name }));
    }
    if let (Some(x), Some(y)) = (&a.lock, &b.lock) {
        if x != y {
            return Some(format!("{} is set to {x} and {} to {y}", a.name, b.name));
        }
    }
    None
}

/// Whether the marker that tells a pair apart sits on the cells of `a` (`Some(true)`) or of `b` (`Some(false)`), from
/// the pairs marked in the panel and, where they say nothing, the antigen table. `None` when they do not decide it.
pub fn told_by_a(markers: &[Marker], same_cells: &[(String, String)], s: Share) -> Option<bool> {
    let n = |i: usize| markers.get(i).map(|m| m.name.as_str());
    let (a, b, by) = (n(s.a)?, n(s.b)?, n(s.by)?);
    let marked = |x: &str| same_cells.iter().any(|(p, q)| (p == x && q == by) || (p == by && q == x));
    let known = |x: &str| crate::antigens::co_expressed(x, by);
    match (marked(a), marked(b)) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        (true, true) => None,
        (false, false) => (known(a) != known(b)).then(|| known(a)),
    }
}

/// The marker of the panel best suited to tell `a` and `b` apart: found on the cells of one of them only, a must-have
/// and a clear on/off marker before others. `None` when the panel holds none that is known to do it.
pub fn best_teller(markers: &[Marker], same_cells: &[(String, String)], others: &[Share], a: usize, b: usize) -> Option<usize> {
    (0..markers.len())
        .filter(|&by| {
            let s = Share { a, b, by };
            share_problem(markers, same_cells, others, s).is_none() && told_by_a(markers, same_cells, s).is_some()
        })
        .max_by(|&x, &y| (markers[x].priority.tier(), -markers[x].density.need()).partial_cmp(&(markers[y].priority.tier(), -markers[y].density.need())).unwrap_or(std::cmp::Ordering::Equal).then(y.cmp(&x)))
}

/// [`suggest_sold`] with some pairs in one colour: a pair is fitted as one row that takes only fluorochromes on
/// offer for both, is as hard to see as the dimmer of the two, and is on the same cells as either.
#[allow(clippy::too_many_arguments)]
pub fn suggest_shared(markers: &[Marker], offers: &[Vec<String>], same_cells: &[(String, String)], shares: &[Share], lib: &DyeLibrary, cyt: &Cytometer, opt: Options, sold: &Sold) -> Result<Suggestion, String> {
    for s in shares {
        if let Some(p) = share_problem(markers, same_cells, shares, *s) {
            return Err(p);
        }
    }
    let keep: Vec<usize> = (0..markers.len()).filter(|i| !shares.iter().any(|s| s.b == *i)).collect();
    let mut pairs = same_cells.to_vec();
    let mut ms = Vec::new();
    let mut of = Vec::new();
    for &i in &keep {
        let mut m = markers[i].clone();
        let mut o = offers.get(i).cloned().unwrap_or_default();
        if let Some(s) = shares.iter().find(|s| s.a == i) {
            let b = &markers[s.b];
            let on_b = offers.get(s.b).cloned().unwrap_or_default();
            o.retain(|d| on_b.contains(d));
            if b.density.need() > m.density.need() {
                m.density = b.density;
            }
            m.key |= b.key;
            m.intracellular |= b.intracellular;
            m.lock = m.lock.or_else(|| b.lock.clone());
            if b.priority.tier() > m.priority.tier() {
                m.priority = b.priority;
            }
            for (x, y) in same_cells {
                for (u, v) in [(x, y), (y, x)] {
                    if *u == b.name {
                        pairs.push((m.name.clone(), v.clone()));
                    }
                }
            }
        }
        ms.push(m);
        of.push(o);
    }
    let mut r = suggest_sold(&ms, &of, &pairs, lib, cyt, opt, sold);
    // back to the user's rows
    let back = |k: usize| keep[k];
    for w in r.why.iter_mut().flatten() {
        w.most_alike = w.most_alike.map(|(c, k)| (c, back(k)));
        w.spill_in = w.spill_in.map(|(c, k)| (c, back(k)));
    }
    r.alternatives.iter_mut().flatten().for_each(|a| a.clash = a.clash.map(back));
    r.unplaced.iter_mut().for_each(|u| u.0 = back(u.0));
    let n = markers.len();
    for s in shares {
        // neither is at fault alone: nothing is on offer for the two together
        if !offers.get(s.a).is_some_and(|o| o.iter().any(|d| offers.get(s.b).is_some_and(|v| v.contains(d)))) {
            r.unplaced.iter_mut().filter(|u| u.0 == s.a).for_each(|u| u.1 = format!("no fluorochrome is on offer for both {} and {}", markers[s.a].name, markers[s.b].name));
        }
    }
    let (mut assign, mut why, mut alts) = (vec![None; n], vec![None; n], vec![Vec::new(); n]);
    for i in 0..n {
        let from = shares.iter().find(|s| s.b == i).map_or(i, |s| s.a);
        let k = keep.iter().position(|&x| x == from).expect("every kept row is there");
        assign[i] = r.assign[k].clone();
        why[i] = r.why[k].clone();
        alts[i] = r.alternatives[k].clone();
        if from != i {
            if let Some(u) = r.unplaced.iter().find(|u| u.0 == from).cloned() {
                r.unplaced.push((i, u.1));
            }
        }
    }
    (r.assign, r.why, r.alternatives) = (assign, why, alts);
    Ok(r)
}

/// What one more fluorochrome in an empty detector would do.
#[derive(Debug, Clone, PartialEq)]
pub struct Room {
    pub detector: DetRef,
    pub dye: String,
    /// How much wider its own negatives would be than alone.
    pub own: f64,
    /// The panel's largest factor with it added.
    pub worst: f64,
    /// The row that would suffer most from it, and its factor then.
    pub hurts: (usize, f64),
}

/// For every detector nothing reads in, the fluorochrome of `dyes` that disturbs the panel least (the smallest
/// worst factor, then the smallest of its own). Detectors no dye reads best in are left out.
pub fn room(assign: &[Option<String>], markers: &[Marker], dyes: &[String], lib: &DyeLibrary, cyt: &Cytometer) -> Vec<Room> {
    let (rows, m, d) = signature_matrix(assign, lib, cyt);
    let f = rows.len();
    let of = |n: &str| lib.get(n).and_then(Curves::of);
    let mut taken: Vec<DetRef> = markers.iter().filter_map(|m| if let Kind::Reserved(d) = m.kind { d } else { None }).collect();
    for x in assign.iter().flatten() {
        if let Some(c) = of(x) {
            let p = predict(cyt, &[&c]);
            taken.push(p.detectors[p.primary[0]]);
        }
    }
    let mut best: BTreeMap<(usize, usize), Room> = BTreeMap::new();
    for name in dyes {
        let Some(c) = of(name) else { continue };
        let p = predict(cyt, &[&c]);
        let det = p.detectors[p.primary[0]];
        if p.signal[0] < MIN_SIGNAL || taken.contains(&det) {
            continue;
        }
        let col = p.signature(0);
        let t: Vec<f64> = (0..d).flat_map(|i| m[i * f..(i + 1) * f].iter().copied().chain([col[i]])).collect();
        let Ok(h) = hotspots(&t, d, f + 1) else { continue };
        let worst = h.sif.iter().copied().fold(1.0, f64::max);
        let hurts = (0..f).max_by(|&a, &b| h.sif[a].total_cmp(&h.sif[b])).map_or((0, 1.0), |k| (rows[k], h.sif[k]));
        let r = Room { detector: det, dye: name.clone(), own: h.sif[f], worst, hurts };
        let better = best.get(&det).is_none_or(|b| (r.worst, r.own).partial_cmp(&(b.worst, b.own)) == Some(std::cmp::Ordering::Less));
        if better {
            best.insert(det, r);
        }
    }
    best.into_values().collect()
}

/// One fluorescence-minus-one tube.
#[derive(Debug, Clone, PartialEq)]
pub struct Fmo {
    pub row: usize,
    /// A dim marker (or a dim one sharing the colour): its cutoff cannot be placed without this tube.
    pub dim: bool,
    /// The spread the rest of the panel puts into the row's detector, as the panel score counts it (more for a dim
    /// marker, and for light from a marker on the same cells).
    pub received: f64,
    /// The rows it comes from and how much each gives, most first (those giving at least a tenth of it). A colour two
    /// markers share gives its light once, at the first of the two.
    pub from: Vec<(usize, f64)>,
}

/// The FMO tubes: dim markers first, then by the light received. Those that receive nothing are left out. Two markers
/// in one colour are one tube: leave out both, listed at the first.
///
/// `received` says where light comes from, not which tube may be skipped: against the real FMO tubes of four open
/// panels (112 tubes, 21 to 34 each) an order by received light alone agreed no better than chance.
pub fn fmo_order(markers: &[Marker], assign: &[Option<String>], spread: &Spread) -> Vec<Fmo> {
    let mut out: Vec<Fmo> = Vec::new();
    for (i, m) in markers.iter().enumerate() {
        if m.kind != Kind::Antigen || assign[i].is_none() || (0..i).any(|k| assign[k] == assign[i]) {
            continue;
        }
        let mates: Vec<usize> = (i..markers.len()).filter(|&k| assign[k] == assign[i]).collect();
        let give: Vec<(usize, f64)> = (0..markers.len())
            .filter(|&k| assign[k].is_none() || !(0..k).any(|e| assign[e] == assign[k]))
            .map(|k| (k, (k..markers.len()).filter(|&e| e == k || (assign[k].is_some() && assign[e] == assign[k])).flat_map(|e| mates.iter().map(move |&t| spread.cost[e][t])).fold(0.0, f64::max)))
            .collect();
        let received: f64 = give.iter().map(|g| g.1).sum();
        if received <= 0.0 {
            continue;
        }
        let mut from: Vec<(usize, f64)> = give.into_iter().filter(|g| g.1 >= 0.1 * received).collect();
        from.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let dim = mates.iter().any(|&t| markers[t].density == crate::panelbuild::Density::Dim);
        out.push(Fmo { row: i, dim, received, from });
    }
    out.sort_by(|a, b| b.dim.cmp(&a.dim).then(b.received.total_cmp(&a.received)).then(a.row.cmp(&b.row)));
    out
}

/// What an isotype control can and cannot say.
pub const ISOTYPE_NOTE: &str = "An isotype control can only show that an antibody sticks. It sets no gate and gives no background level: gates come from the FMO tubes. Match species, isotype, fluorochrome and amount.";

/// Cells that carry a marker besides the ones it is used for. IgD on basophils: Chen et al., Nat Immunol 2009, 10:889.
const ALSO_ON: [(&str, &str); 2] = [("IgD", "basophils"), ("CD8", "some NK cells")];

/// A third cell type that spoils a shared colour (human). Cells without `by` are read as the marker `by` is not on, so
/// they are misread when they carry the other marker of the pair all the same.
pub fn share_stray(markers: &[Marker], same_cells: &[(String, String)], s: Share) -> Option<String> {
    let on_a = told_by_a(markers, same_cells, s)?;
    let (with, without) = if on_a { (s.a, s.b) } else { (s.b, s.a) };
    let cells = ALSO_ON.iter().find(|(m, _)| crate::antigens::same(m, &markers[with].name))?.1;
    let (with, without, by) = (&markers[with].name, &markers[without].name, &markers[s.by].name);
    Some(format!("{with} is also found on {cells}. They have no {by}, so here they would be read as {without}: exclude them, or ask for a marker of the {without} cells as well."))
}

/// What to do about antibodies that stick to Fc receptors instead of their antigen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FcAdvice {
    /// The block to use for the species, in one sentence.
    pub block: String,
    /// Without a block: the rows an optional isotype check looks at, the dim antigens (where sticking is taken for
    /// staining); every antigen when none is dim. Empty with a block.
    pub isotype: Vec<usize>,
    pub notes: Vec<String>,
}

/// Fc receptors sit on most leukocytes, most of all on monocytes and macrophages, and bind mouse IgG1 and IgG2a
/// (Andersen et al., Cytometry A 2016, 89:1001). The same paper advises against isotype controls for gates and for the
/// background, and for a block instead: so the block is the advice, and isotype tubes are an optional check for
/// sticking ([`ISOTYPE_NOTE`]).
pub fn fc_advice(markers: &[Marker], assign: &[Option<String>], mouse: bool, blocked: bool) -> FcAdvice {
    let antigen = |i: &usize| markers[*i].kind == Kind::Antigen && assign.get(*i).is_some_and(Option::is_some);
    let placed: Vec<usize> = (0..markers.len()).filter(antigen).collect();
    if placed.is_empty() {
        return FcAdvice::default();
    }
    let block = if mouse { "Anti-mouse CD16/CD32 (clone 2.4G2 or 93), unlabelled, before the antibodies." } else { "Human Fc receptor block, or purified human IgG at 100 µg/mL, before the antibodies." };
    let mut notes = Vec::new();
    let receptors: Vec<&str> = placed.iter().map(|&i| markers[i].name.as_str()).filter(|n| ["CD16", "CD32", "CD64"].iter().any(|r| crate::antigens::same(n, r))).collect();
    if !receptors.is_empty() {
        let list = receptors.join(" and ");
        notes.push(if mouse && receptors.iter().any(|n| !crate::antigens::same(n, "CD64")) {
            format!("{list} in the panel: the block binds CD16/CD32 itself and can hide it. Stain the labelled antibody first, or block with another reagent.")
        } else {
            format!("{list} in the panel is itself an Fc receptor: check on a test tube that the block does not dim its antibody.")
        });
    }
    if mouse && placed.iter().any(|&i| crate::antigens::same(&markers[i].name, "NK1.1")) {
        // De Visscher et al., Scand J Immunol 2025, 101:e70027
        notes.push("NK1.1 in inflamed tissue: clone PK136 still binds macrophages through another Fc receptor (FcγRIV) after this block. Exclude myeloid cells, or add rat or mouse serum.".into());
    }
    let mut isotype = Vec::new();
    if blocked {
        notes.push("Block every tube with cells the same way: samples, FMO and single stains.".into());
    } else {
        isotype = placed.iter().copied().filter(|&i| markers[i].density == crate::panelbuild::Density::Dim).collect();
        if isotype.is_empty() {
            isotype = placed.clone();
        }
    }
    if mouse && placed.iter().any(|&i| markers[i].intracellular) && placed.iter().any(|&i| assign[i].as_deref().is_some_and(|d| ["PE", "R-PE"].contains(&d))) {
        // Bohacova et al., J Immunol Methods 2021, 493:113013
        notes.push("PE in a panel that is fixed: after fixation, activated (LPS) mouse B cells can hold PE itself, whatever the antibody. If yours are activated, exclude B cells or give that marker another fluorochrome.".into());
    }
    FcAdvice { block: block.into(), isotype, notes }
}

/// Brightness ratings from the user's tubes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MyBrightness {
    /// (database name, stain index measured, rating 1-5 from it, rating of the database).
    pub dyes: Vec<(String, f64, u8, Option<u8>)>,
    /// How many of them the database has a measured stain index for: the two scales are lined up on these.
    pub shared: usize,
}

/// Ratings for measured dyes on the database's own scale, so that measured and unmeasured dyes can be compared: the
/// tubes are lined up with the database on the dyes both have (median ratio of the stain indices), then rated by
/// where they fall between the database's ratings. Needs three shared dyes; the tubes must all stain one marker.
pub fn my_brightness(tubes: &[(String, f64)], lib: &DyeLibrary) -> Result<MyBrightness, String> {
    let known: Vec<(&str, f64, u8)> = lib.dyes.iter().filter_map(|d| Some((d.name.as_str(), d.stain_index.filter(|s| *s > 0.0)?.log10(), d.brightness?))).collect();
    // one line through the database's ratings: a dye's rating goes up by one every `step` of log10 stain index
    let median = |v: &mut Vec<f64>| -> Option<f64> {
        v.sort_by(f64::total_cmp);
        let n = v.len();
        (n > 0).then(|| (v[(n - 1) / 2] + v[n / 2]) / 2.0)
    };
    let mid: Vec<(f64, f64)> = (1..=5u8).filter_map(|g| Some((median(&mut known.iter().filter(|k| k.2 == g).map(|k| k.1).collect())?, f64::from(g)))).collect();
    if mid.len() < 2 {
        return Err("the dye database has too few measured dyes to line the tubes up with".into());
    }
    let (mx, my) = (mid.iter().map(|p| p.0).sum::<f64>() / mid.len() as f64, mid.iter().map(|p| p.1).sum::<f64>() / mid.len() as f64);
    let slope = mid.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / mid.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>();
    if !(slope > 0.0 && slope.is_finite()) {
        return Err("the dye database's ratings do not follow its measured dyes".into());
    }
    let mine: Vec<(&crate::dyelib::Dye, f64)> = tubes.iter().filter(|t| t.1 > 0.0).filter_map(|(n, s)| Some((lib.get(n)?, *s))).collect();
    let mut off: Vec<f64> = mine.iter().filter_map(|(d, s)| Some(s.log10() - d.stain_index.filter(|v| *v > 0.0)?.log10())).collect();
    let shared = off.len();
    if shared < 3 {
        return Err(format!("{shared} of the tubes' dyes have a measured stain index in the dye database; three are needed to line the two up"));
    }
    let off = median(&mut off).unwrap_or(0.0);
    let dyes = mine.iter().map(|(d, s)| (d.name.clone(), *s, (my + slope * (s.log10() - off - mx)).round().clamp(1.0, 5.0) as u8, d.brightness)).collect();
    Ok(MyBrightness { dyes, shared })
}

/// The library with the measured ratings in place of its own.
pub fn with_my_brightness(lib: &DyeLibrary, mine: &MyBrightness) -> DyeLibrary {
    let mut out = lib.clone();
    for d in &mut out.dyes {
        if let Some(m) = mine.dyes.iter().find(|m| m.0 == d.name) {
            d.brightness = Some(m.2);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panelbuild::Density;

    fn rows(n: &[&str]) -> Vec<Marker> {
        n.iter().map(|x| Marker::new(x, Density::Medium)).collect()
    }

    #[test]
    fn a_pair_with_no_fluorochrome_in_common_says_so() {
        let m = |n: &str| Marker { name: n.into(), kind: Kind::Antigen, ..Marker::default() };
        let ms = [m("CD8"), m("IgD"), m("CD19")];
        let lib = DyeLibrary::from_dyes(Vec::new());
        let cyt = crate::panelbuild::example_cytometers().remove(0);
        let r = suggest_shared(&ms, &[vec!["PE".into()], vec![], vec![]], &[], &[Share { a: 0, b: 1, by: 2 }], &lib, &cyt, Options::default(), &Sold::default()).unwrap();
        for i in [0, 1] {
            assert_eq!(r.unplaced.iter().find(|u| u.0 == i).unwrap().1, "no fluorochrome is on offer for both CD8 and IgD");
        }
    }

    #[test]
    fn a_pair_needs_a_marker_that_tells_it_apart_and_nothing_shared_twice() {
        let m = rows(&["CD3", "CD19", "CD8", "IgD", "CD4"]);
        let same = vec![("CD3".to_string(), "CD4".to_string())];
        let ok = Share { a: 2, b: 3, by: 1 };
        assert_eq!(share_problem(&m, &same, &[ok], ok), None);
        assert!(share_problem(&m, &same, &[], Share { a: 0, b: 4, by: 1 }).unwrap().contains("same cells"));
        assert!(share_problem(&m, &same, &[], Share { a: 2, b: 3, by: 2 }).is_some(), "it cannot tell itself apart");
        assert!(share_problem(&m, &same, &[ok], Share { a: 2, b: 4, by: 1 }).unwrap().contains("one other"));
        assert!(share_problem(&m, &same, &[ok], Share { a: 1, b: 4, by: 0 }).unwrap().starts_with("CD19 must keep"), "CD19 tells the first pair apart");
        assert!(share_problem(&m, &same, &[ok], Share { a: 0, b: 4, by: 3 }).is_some());
    }

    #[test]
    fn the_marker_that_tells_a_pair_apart_is_on_one_side_only() {
        let m = rows(&["CD8", "IgD", "CD45", "CD19", "CD3"]);
        let same: Vec<(String, String)> = [("CD8", "CD3"), ("IgD", "CD19"), ("CD8", "CD45"), ("IgD", "CD45")].map(|(a, b)| (a.to_string(), b.to_string())).to_vec();
        let by = best_teller(&m, &same, &[], 0, 1).unwrap();
        assert!(by == 3 || by == 4, "CD45 is on both");
        assert_eq!((told_by_a(&m, &same, Share { a: 0, b: 1, by: 4 }), told_by_a(&m, &same, Share { a: 0, b: 1, by: 3 }), told_by_a(&m, &same, Share { a: 0, b: 1, by: 2 })), (Some(true), Some(false), None));
        assert_eq!(best_teller(&rows(&["x", "y", "z"]), &[], &[], 0, 1), None);
    }

    #[test]
    fn the_fmo_that_receives_most_comes_first_and_a_shared_colour_is_one_tube() {
        let mut m = rows(&["A", "B", "C", "D"]);
        let dye = |d: &str| Some(d.to_string());
        let assign = vec![dye("x"), dye("y"), dye("y"), dye("z")];
        let mut cost = vec![vec![0.0; 4]; 4];
        cost[0][2] = 0.6;
        cost[3][2] = 0.03;
        cost[0][1] = 0.2;
        cost[1][3] = 0.1;
        let sp = Spread { spill: cost.clone(), cost, complexity: 1.0 };
        let f = fmo_order(&m, &assign, &sp);
        assert_eq!(f.iter().map(|x| x.row).collect::<Vec<_>>(), [1, 3]);
        assert!((f[0].received - 0.63).abs() < 1e-12 && f[0].from.iter().map(|g| g.0).eq([0]), "{f:?}");
        m[3].density = Density::Dim;
        let f = fmo_order(&m, &assign, &sp);
        assert_eq!(f.iter().map(|x| (x.row, x.dim)).collect::<Vec<_>>(), [(3, true), (1, false)], "a dim marker goes first");
    }

    fn dye(name: &str, ex: f64, em: f64, b: u8, si: Option<f64>) -> crate::dyelib::Dye {
        let g = |mu: f64, s: f64| (300..=850).step_by(2).map(|x| (x as f64, (-((x as f64 - mu) / s).powi(2) / 2.0).exp())).collect::<Vec<_>>();
        crate::dyelib::Dye { name: name.into(), aliases: vec![], ex_max_nm: Some(ex), em_max_nm: Some(em), laser_nm: None, filter: None, brightness: Some(b), stain_index: si, tandem: None, excitation: g(ex, 25.0), emission: g(em, 20.0), excitation_is_absorption: false, source: "test".into(), note: None }
    }

    /// Three markers, two detectors' worth of dyes: alone one is left out, with a pair in one colour all are placed,
    /// and what the result says points at the user's own rows.
    #[test]
    fn a_shared_colour_places_a_marker_that_had_no_detector_left() {
        let lib = DyeLibrary::from_dyes(vec![dye("V", 405.0, 450.0, 4, None), dye("R", 640.0, 670.0, 4, None), dye("OnlyCD8", 640.0, 672.0, 5, None)]);
        let cyt = crate::panelbuild::example_cytometers().remove(0);
        let m = rows(&["IgD", "CD19", "CD8"]);
        let both = vec!["V".to_string(), "R".to_string()];
        let offers = vec![both.clone(), both.clone(), vec!["OnlyCD8".to_string(), "R".to_string(), "V".to_string()]];
        let run = |s: &[Share]| suggest_shared(&m, &offers, &[], s, &lib, &cyt, Options::default(), &Sold::new());
        assert_eq!(run(&[]).unwrap().placed(), 2);
        let r = run(&[Share { a: 0, b: 2, by: 1 }]).unwrap();
        assert_eq!(r.placed(), 3);
        assert_eq!(r.assign[0], r.assign[2]);
        assert_ne!(r.assign[0], r.assign[1]);
        assert_ne!(r.assign[2].as_deref(), Some("OnlyCD8"), "a dye not on offer for IgD");
        assert_eq!(r.why.len(), 3);
        assert!(run(&[Share { a: 0, b: 2, by: 0 }]).is_err());
        // room: every empty detector it names is empty, and a dye that looks like one of the panel costs more
        let rm = room(&[Some("V".into()), None, None], &m, &["R".into(), "V".into()], &lib, &cyt);
        assert_eq!(rm.iter().map(|x| x.dye.as_str()).collect::<Vec<_>>(), ["R"]);
        assert!(rm[0].own < 1.05 && rm[0].worst < 1.05 && rm[0].hurts.0 == 0, "{rm:?}");
    }

    /// Tubes measured on another scale (every index twice the database's) give the database's own ratings back; one dye
    /// that is dimmer on this cytometer is rated lower.
    #[test]
    fn ratings_from_tubes_are_on_the_databases_scale() {
        let lib = DyeLibrary::from_dyes((1..=5u8).map(|b| dye(&format!("D{b}"), 405.0, 450.0, b, Some(10f64.powf(0.3 * f64::from(b))))).collect());
        let mut tubes: Vec<(String, f64)> = lib.dyes.iter().map(|d| (d.name.clone(), 2.0 * d.stain_index.unwrap())).collect();
        let r = my_brightness(&tubes, &lib).unwrap();
        assert_eq!((r.shared, r.dyes.iter().map(|d| d.2).collect::<Vec<_>>()), (5, vec![1, 2, 3, 4, 5]));
        tubes[4].1 /= 10f64.powf(0.6);
        let r = my_brightness(&tubes, &lib).unwrap();
        assert_eq!((r.dyes[4].2, r.dyes[4].3), (3, Some(5)));
        assert_eq!(with_my_brightness(&lib, &r).get("D5").unwrap().brightness, Some(3));
        assert!(my_brightness(&tubes[..2], &lib).unwrap_err().contains("three are needed"));
    }

    #[test]
    fn a_block_is_the_advice_and_an_isotype_check_looks_at_the_dim_antigens() {
        let mut m = rows(&["CD3", "PD-1", "FcγRIII", "CCR7"]);
        m[1].density = Density::Dim;
        m[3].density = Density::Dim;
        let a = vec![Some("x".to_string()), Some("y".to_string()), Some("z".to_string()), None];
        let open = fc_advice(&m, &a, false, false);
        assert_eq!(open.isotype, [1], "CCR7 has no fluorochrome");
        assert!(open.block.contains("Human") && open.notes[0].contains("FcγRIII") && open.notes.iter().all(|n| !n.contains("sotype")), "{open:?}");
        let mouse = fc_advice(&m, &a, true, true);
        assert!(mouse.isotype.is_empty() && mouse.block.contains("2.4G2") && mouse.notes[0].contains("hide it"), "{mouse:?}");
        m[1].density = Density::Bright;
        assert_eq!(fc_advice(&m, &a, false, false).isotype, [0, 1, 2]);
        assert_eq!(fc_advice(&[], &[], false, false), FcAdvice::default());
        let nk = fc_advice(&rows(&["NK1.1"]), &[Some("x".into())], true, true);
        assert!(nk.notes[0].contains("PK136"), "{nk:?}");
        // PE on activated mouse B cells, only when the panel is fixed
        let mut f = rows(&["CD19", "Ki-67"]);
        let pe = [Some("PE".to_string()), Some("APC".to_string())];
        let says = |f: &[Marker], mouse| fc_advice(f, &pe, mouse, true).notes.iter().any(|n| n.starts_with("PE in"));
        f[1].intracellular = false;
        assert!(!says(&f, true));
        f[1].intracellular = true;
        assert!(says(&f, true) && !says(&f, false));
    }

    #[test]
    fn a_shared_colour_names_the_third_cell_that_spoils_it() {
        let m = rows(&["CD8", "IgD", "CD19", "CD3"]);
        let by = |k| share_stray(&m, &[], Share { a: 0, b: 1, by: k });
        // told by CD19: a basophil has IgD and no CD19, so it is read as CD8; by CD3: an NK cell has CD8 and no CD3
        let t = by(2).unwrap();
        assert!(t.starts_with("IgD is also found on basophils. They have no CD19, so here they would be read as CD8"), "{t}");
        let t = by(3).unwrap();
        assert!(t.starts_with("CD8 is also found on some NK cells. They have no CD3, so here they would be read as IgD"), "{t}");
        let m = rows(&["CD4", "CD19", "CD3"]);
        assert_eq!(share_stray(&m, &[], Share { a: 0, b: 1, by: 2 }), None);
    }
}
