//! Antibody products for the Panel Builder: conjugated antibodies per antigen, read from the user's own file.
//!
//! Nothing is shipped. The file is `{"source", "retrieved", "byAntigen": {"CD3": [record, ...], ...}}`, each record
//! `{"dye", "vendor", "cat", "clone", "name", "rrid", "sp": ["human", ...], "url", "disc"}`: `dye` is the conjugate
//! already matched to the dye database's name, `sp` the species the clone reacts with (human when missing), `disc`
//! true for a discontinued product. Records from The Antibody Registry carry an RRID, by which each product is cited.

use crate::json::Json;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Product {
    pub dye: String,
    pub vendor: String,
    pub catalogue: String,
    pub clone: String,
    pub name: String,
    pub rrid: String,
    pub species: Vec<String>,
    pub url: String,
    pub discontinued: bool,
}

impl Product {
    pub fn reacts_with(&self, species: &str) -> bool {
        self.species.iter().any(|s| s.eq_ignore_ascii_case(species))
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Products {
    pub source: String,
    pub retrieved: String,
    /// Antigen -> its products, in file order.
    pub by_antigen: BTreeMap<String, Vec<Product>>,
}

impl Products {
    pub fn parse(text: &str) -> Result<Products, String> {
        let j = Json::parse(text).map_err(|e| format!("not JSON: {e:?}"))?;
        let s = |v: Option<&Json>| v.and_then(|x| x.as_str().map(str::to_string).or_else(|| x.as_f64().map(|n| format!("{n}")))).unwrap_or_default();
        let by = j.get("byAntigen").and_then(Json::as_obj).ok_or("no \"byAntigen\" object")?;
        let mut by_antigen = BTreeMap::new();
        for (antigen, rows) in by {
            let list: Vec<Product> = rows
                .as_arr()
                .unwrap_or_default()
                .iter()
                .filter_map(|r| {
                    let dye = s(r.get("dye"));
                    if dye.is_empty() {
                        return None;
                    }
                    let mut species: Vec<String> = r.get("sp").and_then(Json::as_arr).unwrap_or_default().iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                    if species.is_empty() {
                        species.push("human".into());
                    }
                    Some(Product {
                        dye,
                        vendor: s(r.get("vendor")),
                        catalogue: s(r.get("cat")),
                        clone: s(r.get("clone")),
                        name: s(r.get("name")),
                        rrid: s(r.get("rrid")),
                        species,
                        url: s(r.get("url")),
                        discontinued: r.get("disc").and_then(Json::as_bool).unwrap_or(false),
                    })
                })
                .collect();
            by_antigen.insert(antigen.clone(), list);
        }
        Ok(Products { source: s(j.get("source")), retrieved: s(j.get("retrieved")), by_antigen })
    }

    pub fn is_empty(&self) -> bool {
        self.by_antigen.values().all(Vec::is_empty)
    }

    /// The antigen's records, matched without regard to case (the exact spelling is looked up first; only a
    /// different case reads every antigen).
    pub fn for_antigen(&self, antigen: &str) -> &[Product] {
        let a = antigen.trim();
        if let Some(v) = self.by_antigen.get(a) {
            return v;
        }
        self.by_antigen.iter().find(|(k, _)| k.eq_ignore_ascii_case(a)).map(|(_, v)| v.as_slice()).unwrap_or_default()
    }

    /// Every vendor with at least one product still sold, most products first.
    pub fn vendors(&self) -> Vec<String> {
        let mut c: BTreeMap<&str, usize> = BTreeMap::new();
        for p in self.by_antigen.values().flatten().filter(|p| !p.discontinued) {
            *c.entry(p.vendor.as_str()).or_default() += 1;
        }
        let mut v: Vec<(&str, usize)> = c.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        v.into_iter().map(|(s, _)| s.to_string()).collect()
    }

    /// How widely each fluorochrome is sold among the products `keep` lets through (not discontinued), 0 to 1: the
    /// mean of the share of antigens sold on it and of its number of vendors on a log scale, [`MANY_VENDORS`] or
    /// more counting as 1. FITC or PE, sold for every antigen by many vendors, is 1; a conjugate one vendor makes
    /// for one antigen is near 0.
    pub fn availability(&self, keep: impl Fn(&Product) -> bool) -> BTreeMap<String, f64> {
        let mut antigens: BTreeMap<&str, usize> = BTreeMap::new();
        let mut vendors: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut total = 0usize;
        for rows in self.by_antigen.values() {
            let mut seen: Vec<&str> = Vec::new();
            for p in rows.iter().filter(|p| !p.discontinued && keep(p)) {
                if !seen.contains(&p.dye.as_str()) {
                    seen.push(&p.dye);
                    *antigens.entry(&p.dye).or_default() += 1;
                }
                let v = vendors.entry(&p.dye).or_default();
                if !v.contains(&p.vendor.as_str()) {
                    v.push(&p.vendor);
                }
            }
            total += usize::from(!seen.is_empty());
        }
        let full = (1.0 + MANY_VENDORS).ln();
        antigens.into_iter().map(|(d, a)| (d.to_string(), 0.5 * a as f64 / total as f64 + 0.5 * ((1.0 + vendors[d].len() as f64).ln() / full).min(1.0))).collect()
    }
}

/// This many vendors or more selling a fluorochrome count as "everyone sells it" in [`Products::availability`].
pub const MANY_VENDORS: f64 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn products_are_read_with_species_defaulting_to_human() {
        let p = Products::parse(r#"{"source":"x","retrieved":"2026-12-08","byAntigen":{"CD3":[
            {"dye":"FITC","vendor":"A","cat":"1","clone":"UCHT1","name":"FITC anti-human CD3","rrid":"AB_1","sp":["human","mouse"],"disc":false},
            {"dye":"PE","vendor":"B","cat":2,"rrid":"AB_2","disc":true},
            {"vendor":"C","rrid":"AB_3"}]}}"#)
        .unwrap();
        let cd3 = p.for_antigen("cd3");
        assert_eq!(cd3.len(), 2);
        assert!(cd3[0].reacts_with("mouse") && cd3[1].reacts_with("human"));
        assert_eq!(cd3[1].catalogue, "2");
        assert!(cd3[1].discontinued);
        assert_eq!(p.vendors(), vec!["A".to_string()]);
        assert!(Products::parse("{}").is_err());
    }

    #[test]
    fn a_fluorochrome_sold_for_every_antigen_by_many_vendors_is_the_most_available() {
        let rec = |dye: &str, vendor: &str, extra: &str| format!(r#"{{"dye":"{dye}","vendor":"{vendor}","rrid":"AB_{dye}{vendor}"{extra}}}"#);
        let many: Vec<String> = (0..9).map(|v| rec("FITC", &format!("V{v}"), "")).collect();
        let text = format!(
            r#"{{"byAntigen":{{"CD3":[{},{},{}],"CD4":[{},{}],"CD8":[]}}}}"#,
            many.join(","),
            rec("Rare", "V0", ""),
            rec("Gone", "V0", r#","disc":true"#),
            rec("FITC", "V0", ""),
            rec("Mouse", "V1", r#","sp":["mouse"]"#)
        );
        let p = Products::parse(&text).unwrap();
        let a = p.availability(|p| p.reacts_with("human"));
        // two antigens have human products; FITC is on both, from 9 vendors
        assert_eq!(a["FITC"], 1.0);
        let rare = 0.5 * 0.5 + 0.5 * (2.0_f64.ln() / 9.0_f64.ln());
        assert!((a["Rare"] - rare).abs() < 1e-12, "{}", a["Rare"]);
        assert!(!a.contains_key("Gone") && !a.contains_key("Mouse"));
        // one vendor only: FITC and the mouse-only conjugate are each on one of the two antigens, from one vendor
        let b = p.availability(|p| p.vendor == "V1");
        assert!((b["Mouse"] - rare).abs() < 1e-12 && b["FITC"] == b["Mouse"]);
    }
}
