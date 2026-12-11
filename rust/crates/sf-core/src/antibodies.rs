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
}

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
}
