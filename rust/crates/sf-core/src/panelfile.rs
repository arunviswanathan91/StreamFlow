//! A Panel Builder panel as a file: the species, the cytometer, every row with its settings and chosen
//! fluorochrome, the pairs found on the same cells, the vendors left out. JSON, so it can be read and mended by hand.
//! The suggestion itself is not stored: it is made again from these inputs, so a saved panel always shows what the
//! current dye database and product list give.

use crate::json::Json;
use crate::panelbuild::{Cytometer, Density, Detector, Filter, Kind, Laser, Marker, Priority};

/// The format's name and version, written as `"streamflow_panel": 1`.
pub const FORMAT: &str = "streamflow_panel";
pub const VERSION: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub struct PanelDoc {
    pub species: String,
    pub cytometer: Cytometer,
    /// Which example layout the cytometer started from (for the screen's Reset).
    pub cytometer_example: usize,
    pub markers: Vec<Marker>,
    pub pairs: Vec<(String, String)>,
    /// Vendors left out.
    pub excluded: Vec<String>,
    pub any_dye: bool,
    /// Two markers read in one colour, and the marker that tells them apart.
    pub shared: Vec<[String; 3]>,
    /// Fc receptors are blocked before the antibodies.
    pub fc_block: bool,
    /// Isotype tubes were asked for, to check for sticking without a block.
    pub isotype_check: bool,
    /// The markers whose FMO tubes were chosen; `None` leaves it to the panel (the dim ones).
    pub fmo: Option<Vec<String>>,
    /// The user's own tubes (dye, stain index), and whether their brightness is used.
    pub tubes: Vec<(String, f64)>,
    pub own_brightness: bool,
}

fn s(v: &str) -> Json {
    Json::Str(v.to_string())
}

pub fn to_json(p: &PanelDoc) -> Json {
    let lasers = p
        .cytometer
        .lasers
        .iter()
        .map(|l| {
            let dets = l.detectors.iter().map(|d| Json::obj().with("name", s(&d.name)).with("filter", s(&d.filter.label())).with("dichroic", d.dichroic.map_or(Json::Null, Json::num))).collect();
            Json::obj().with("name", s(&l.name)).with("nm", Json::num(l.nm)).with("power_mw", l.power_mw.map_or(Json::Null, Json::num)).with("detectors", Json::Arr(dets))
        })
        .collect();
    let cyt = Json::obj().with("name", s(&p.cytometer.name)).with("note", s(&p.cytometer.note)).with("example", Json::num(p.cytometer_example as f64)).with("lasers", Json::Arr(lasers));
    let rows = p
        .markers
        .iter()
        .map(|m| {
            let kind = match &m.kind {
                Kind::Antigen => Json::obj().with("type", s("antigen")),
                Kind::Viability { fixable, in_dump } => Json::obj().with("type", s("viability")).with("fixable", Json::Bool(*fixable)).with("in_dump", Json::Bool(*in_dump)),
                Kind::Dump(members) => Json::obj().with("type", s("dump")).with("antigens", Json::Arr(members.iter().map(|x| s(x)).collect())),
                Kind::Reserved(d) => Json::obj().with("type", s("kept_free")).with("detector", d.map_or(Json::Null, |(l, k)| Json::Arr(vec![Json::num(l as f64), Json::num(k as f64)]))),
                Kind::Reporter => Json::obj().with("type", s("reporter")),
            };
            Json::obj()
                .with("name", s(&m.name))
                .with("density", s(m.density.word()))
                .with("key", Json::Bool(m.key))
                .with("chosen", m.lock.as_deref().map_or(Json::Null, s))
                .with("priority", s(p_word(m.priority)))
                .with("intracellular", Json::Bool(m.intracellular))
                .with("kind", kind)
        })
        .collect();
    Json::obj()
        .with(FORMAT, Json::num(VERSION))
        .with("species", s(&p.species))
        .with("cytometer", cyt)
        .with("rows", Json::Arr(rows))
        .with("same_cells", Json::Arr(p.pairs.iter().map(|(a, b)| Json::Arr(vec![s(a), s(b)])).collect()))
        .with("vendors_left_out", Json::Arr(p.excluded.iter().map(|v| s(v)).collect()))
        .with("any_dye", Json::Bool(p.any_dye))
        .with("shared_colours", Json::Arr(p.shared.iter().map(|x| Json::Arr(x.iter().map(|n| s(n)).collect())).collect()))
        .with("fc_block", Json::Bool(p.fc_block))
        .with("isotype_check", Json::Bool(p.isotype_check))
        .with("fmo_tubes", p.fmo.as_ref().map_or(Json::Null, |v| Json::Arr(v.iter().map(|n| s(n)).collect())))
        .with("own_tubes", Json::Arr(p.tubes.iter().map(|(d, v)| Json::Arr(vec![s(d), Json::num(*v)])).collect()))
        .with("own_brightness", Json::Bool(p.own_brightness))
}

fn p_word(p: Priority) -> &'static str {
    p.word()
}

/// Read a panel file. Errors name what is wrong; unknown keys are ignored (a newer file still opens).
pub fn from_json(doc: &Json) -> Result<PanelDoc, String> {
    match doc.get(FORMAT).and_then(Json::as_f64) {
        Some(v) if v <= VERSION => {}
        Some(v) => return Err(format!("made by a newer StreamFLOW (panel format {v})")),
        None => return Err("not a StreamFLOW panel file".into()),
    }
    let text = |j: &Json, k: &str| j.get(k).and_then(Json::as_str).unwrap_or("").to_string();
    let c = doc.get("cytometer").ok_or("no cytometer")?;
    let mut lasers = Vec::new();
    for (li, l) in c.get("lasers").and_then(Json::as_arr).ok_or("the cytometer has no lasers")?.iter().enumerate() {
        let nm = l.get("nm").and_then(Json::as_f64).filter(|v| (200.0..=1000.0).contains(v)).ok_or(format!("laser {} has no wavelength", li + 1))?;
        let mut detectors = Vec::new();
        for d in l.get("detectors").and_then(Json::as_arr).unwrap_or(&[]) {
            let f = text(d, "filter");
            let filter = Filter::parse(&f).ok_or(format!("detector {} has an unreadable filter '{f}'", text(d, "name")))?;
            detectors.push(Detector { name: text(d, "name"), filter, dichroic: d.get("dichroic").and_then(Json::as_f64) });
        }
        lasers.push(Laser { name: text(l, "name"), nm, power_mw: l.get("power_mw").and_then(Json::as_f64).filter(|p| *p > 0.0), detectors });
    }
    let cytometer = Cytometer { name: text(c, "name"), note: text(c, "note"), lasers };
    let mut markers = Vec::new();
    for r in doc.get("rows").and_then(Json::as_arr).unwrap_or(&[]) {
        let k = r.get("kind");
        let kt = k.map(|k| text(k, "type")).unwrap_or_default();
        let flag = |name: &str| k.and_then(|k| k.get(name)).and_then(Json::as_bool).unwrap_or(false);
        let kind = match kt.as_str() {
            "" | "antigen" => Kind::Antigen,
            "viability" => Kind::Viability { fixable: flag("fixable"), in_dump: flag("in_dump") },
            "dump" => Kind::Dump(k.and_then(|k| k.get("antigens")).and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(String::from).collect()),
            "kept_free" => Kind::Reserved(k.and_then(|k| k.get("detector")).and_then(Json::as_arr).and_then(|a| match a {
                [l, d] => Some((l.as_f64()? as usize, d.as_f64()? as usize)),
                _ => None,
            })),
            "reporter" => Kind::Reporter,
            other => return Err(format!("row {} is of an unknown kind '{other}'", text(r, "name"))),
        };
        // a detector kept free must be on this cytometer
        if let Kind::Reserved(Some((l, d))) = kind {
            if cytometer.lasers.get(l).is_none_or(|x| d >= x.detectors.len()) {
                return Err(format!("row {} keeps free a detector the cytometer does not have", text(r, "name")));
            }
        }
        markers.push(Marker {
            name: text(r, "name"),
            density: Density::parse(&text(r, "density")).unwrap_or_default(),
            key: r.get("key").and_then(Json::as_bool).unwrap_or(false),
            lock: r.get("chosen").and_then(Json::as_str).filter(|v| !v.is_empty()).map(String::from),
            priority: Priority::parse(&text(r, "priority")).unwrap_or_default(),
            kind,
            intracellular: r.get("intracellular").and_then(Json::as_bool).unwrap_or(false),
        });
    }
    let pairs = doc
        .get("same_cells")
        .and_then(Json::as_arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|p| match p.as_arr()? {
            [a, b] => Some((a.as_str()?.to_string(), b.as_str()?.to_string())),
            _ => None,
        })
        .collect();
    let list = |k: &str| doc.get(k).and_then(Json::as_arr).unwrap_or(&[]);
    Ok(PanelDoc {
        species: Some(text(doc, "species")).filter(|v| !v.is_empty()).unwrap_or_else(|| "human".into()),
        cytometer,
        cytometer_example: c.get("example").and_then(Json::as_f64).map_or(0, |v| v.max(0.0) as usize),
        markers,
        pairs,
        excluded: doc.get("vendors_left_out").and_then(Json::as_arr).unwrap_or(&[]).iter().filter_map(Json::as_str).map(String::from).collect(),
        any_dye: doc.get("any_dye").and_then(Json::as_bool).unwrap_or(true),
        shared: list("shared_colours")
            .iter()
            .filter_map(|x| match x.as_arr()? {
                [a, b, by] => Some([a.as_str()?.to_string(), b.as_str()?.to_string(), by.as_str()?.to_string()]),
                _ => None,
            })
            .collect(),
        fc_block: doc.get("fc_block").and_then(Json::as_bool).unwrap_or(false),
        isotype_check: doc.get("isotype_check").and_then(Json::as_bool).unwrap_or(false),
        fmo: doc.get("fmo_tubes").and_then(Json::as_arr).map(|v| v.iter().filter_map(Json::as_str).map(String::from).collect()),
        tubes: list("own_tubes")
            .iter()
            .filter_map(|x| match x.as_arr()? {
                [d, v] => Some((d.as_str()?.to_string(), v.as_f64().filter(|v| *v > 0.0)?)),
                _ => None,
            })
            .collect(),
        own_brightness: doc.get("own_brightness").and_then(Json::as_bool).unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panelbuild::example_cytometers;

    #[test]
    fn a_panel_reads_back_as_it_was_written() {
        let cyt = example_cytometers().remove(0);
        let p = PanelDoc {
            species: "mouse".into(),
            cytometer: cyt,
            cytometer_example: 0,
            markers: vec![
                Marker { name: "CD3".into(), density: Density::Bright, key: true, lock: Some("BV421".into()), priority: Priority::Must, ..Marker::default() },
                Marker { name: "FOXP3".into(), density: Density::Dim, intracellular: true, priority: Priority::Optional, ..Marker::default() },
                Marker { name: "Live/dead".into(), kind: Kind::Viability { fixable: true, in_dump: true }, ..Marker::default() },
                Marker { name: "Dump".into(), kind: Kind::Dump(vec!["CD14".into(), "CD19".into()]), ..Marker::default() },
                Marker { name: "GFP".into(), kind: Kind::Reserved(Some((1, 0))), ..Marker::default() },
                Marker { name: "Open".into(), kind: Kind::Reserved(None), ..Marker::default() },
                Marker { name: "CTV".into(), kind: Kind::Reporter, lock: Some("CellTrace Violet".into()), ..Marker::default() },
            ],
            pairs: vec![("CD3".into(), "FOXP3".into())],
            excluded: vec!["Vendor A".into()],
            any_dye: false,
            shared: vec![["CD8".into(), "IgD".into(), "CD19".into()]],
            fc_block: true,
            isotype_check: true,
            fmo: Some(vec!["FOXP3".into()]),
            tubes: vec![("BV421".into(), 88.5)],
            own_brightness: true,
        };
        let text = to_json(&p).write();
        let back = from_json(&Json::parse(&text).unwrap()).unwrap();
        assert_eq!(back, p);
        // a file from before these settings opens without them
        let old = from_json(&Json::parse(r#"{"streamflow_panel":1,"cytometer":{"lasers":[]}}"#).unwrap()).unwrap();
        assert!(old.shared.is_empty() && !old.fc_block && !old.isotype_check && old.fmo.is_none() && old.tubes.is_empty() && !old.own_brightness);
    }

    #[test]
    fn a_file_that_is_not_a_panel_or_is_damaged_says_why() {
        assert_eq!(from_json(&Json::parse("{}").unwrap()).unwrap_err(), "not a StreamFLOW panel file");
        assert!(from_json(&Json::parse(r#"{"streamflow_panel": 9}"#).unwrap()).unwrap_err().contains("newer"));
        let bad_filter = r#"{"streamflow_panel":1,"cytometer":{"lasers":[{"nm":488,"detectors":[{"name":"B1","filter":"blue"}]}]}}"#;
        assert!(from_json(&Json::parse(bad_filter).unwrap()).unwrap_err().contains("unreadable filter 'blue'"));
        let bad_free = r#"{"streamflow_panel":1,"cytometer":{"lasers":[{"nm":488,"detectors":[]}]},"rows":[{"name":"X","kind":{"type":"kept_free","detector":[0,5]}}]}"#;
        assert!(from_json(&Json::parse(bad_free).unwrap()).unwrap_err().contains("does not have"));
    }
}
