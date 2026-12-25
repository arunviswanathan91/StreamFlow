//! `index_sort` for AI agents: the well each sorted cell went to (see `crate::index_sort`), each well's event and its
//! parameter values, the plate picture coloured by a parameter (also through `plate_map` with `index_sort_sample`),
//! and on request a "Sorted wells" population.

use super::assistant_tools::{fmt_count, fmt_val, path_arg, path_text};
use super::App;
use crate::assist::ToolOutput;
use crate::index_sort::{parse, well_name, Hints, IndexSort, Order};
use crate::plate::PlateMap;
use sf_core::json::Json;

type R<T> = Result<T, String>;

/// Every index-sort layout is read from public descriptions only: no real file was available to check it on.
pub const UNVERIFIED: &str = "Layout read from documentation, UNVERIFIED on a real index-sorted file: check a few wells against the sort report before relying on it.";

impl App {
    pub(super) fn run_indexsort_tool(&mut self, name: &str, input: &Json) -> Option<ToolOutput> {
        match name {
            "index_sort" => Some(self.t_index_sort(input).unwrap_or_else(ToolOutput::err)),
            _ => None,
        }
    }

    fn index_hints(&self, si: usize, input: &Json) -> R<Hints> {
        let order = match input.get("order").and_then(Json::as_str) {
            None | Some("auto") => None,
            Some("row_column") => Some(Order::RowColumn),
            Some("column_row") => Some(Order::ColumnRow),
            Some(o) => return Err(format!("order is auto, row_column or column_row, not '{o}'")),
        };
        let base = match input.get("base").and_then(Json::as_f64) {
            None => None,
            Some(b) if b == 0.0 || b == 1.0 => Some(b as usize),
            Some(b) => return Err(format!("base is 0 or 1, not {b}")),
        };
        let plate = match input.get("plate").and_then(Json::as_f64) {
            None => None,
            Some(w) => Some(crate::index_sort::plate_of(w as usize).ok_or(format!("plate is 6, 12, 24, 48, 96, 384 or 1536 wells, not {w}"))?),
        };
        let chan = |k: &str| -> R<Option<String>> {
            match input.get(k).and_then(Json::as_str) {
                Some(c) => Ok(Some(self.channel_arg(si, c)?)),
                None => Ok(None),
            }
        };
        Ok(Hints { order, base, plate, well_parameter: chan("well_parameter")?, row_parameter: chan("row_parameter")?, column_parameter: chan("column_parameter")? })
    }

    /// A sample's index sort, the events of `path` it covers, and its plate coloured by `color` (the well's median
    /// when it holds several events; the event count per well without a colour channel).
    pub(super) fn index_plate(&mut self, si: usize, input: &Json, path: &[String], color: Option<&str>) -> R<(IndexSort, PlateMap, Vec<String>, Option<Vec<bool>>)> {
        let hints = self.index_hints(si, input)?;
        let s = self.session.sample(si);
        let ix = parse(&s.keywords, &s.channels[..s.n_base], &base_events(s), s.n_events, &hints)?
            .ok_or_else(|| format!("sample {si} ({}) carries no index-sort locations: no INDEX SORTING LOCATIONS keyword, no row / column or well parameter. If a parameter holds the well, name it: well_parameter, or row_parameter and column_parameter", s.name))?;
        let mut notes = Vec::new();
        let inside: Option<Vec<bool>> = if path.is_empty() {
            None
        } else {
            let node = self.node_at(si, path)?;
            let rows = self.session.evaluation(si)?.masks.get(node).and_then(|m| m.as_ref()).ok_or("that population has no events")?.indices();
            let mut m = vec![false; self.session.sample(si).n_events];
            rows.iter().for_each(|&r| m[r] = true);
            Some(m)
        };
        let s = self.session.sample(si);
        let d = s.channels.len();
        let ci = match color {
            Some(c) => Some(s.channel_index(c).ok_or(format!("no channel {c}"))?),
            None => None,
        };
        let mut wells: Vec<Option<(usize, Option<f64>)>> = vec![None; ix.rows * ix.cols];
        let mut outside = 0;
        let mut multi = 0;
        for ((r, c), evs) in ix.by_well() {
            let evs: Vec<usize> = evs.into_iter().filter(|&e| inside.as_ref().map_or(true, |m| m[e])).collect();
            if evs.is_empty() {
                outside += 1;
                continue;
            }
            multi += (evs.len() > 1) as usize;
            let v = match ci {
                Some(ci) => sf_core::stats::median(&evs.iter().map(|&e| s.events[e * d + ci] as f64).collect::<Vec<_>>()),
                None => evs.len() as f64,
            };
            wells[r * ix.cols + c] = Some((evs[0], Some(v)));
        }
        if outside > 0 {
            notes.push(format!("{outside} sorted well(s) hold no event of {}", path_text(path)));
        }
        if multi > 0 {
            notes.push(format!("{multi} well(s) hold more than one sorted event{}", if ci.is_some() { " (the plate shows their median)" } else { "" }));
        }
        let map = PlateMap { rows: ix.rows, cols: ix.cols, wells, notes: vec![], unplaced: vec![], shared: vec![], missing: vec![], names: Default::default() };
        Ok((ix, map, notes, inside))
    }

    fn t_index_sort(&mut self, input: &Json) -> R<ToolOutput> {
        let si = self.sample_arg(input)?;
        let path = path_arg(input, "population")?;
        let color = match input.get("color_by").and_then(Json::as_str) {
            Some(c) => Some(self.channel_arg(si, c)?),
            None => None,
        };
        let (ix, map, notes, inside) = self.index_plate(si, input, &path, color.as_deref())?;
        let s = self.session.sample(si);
        // the parameters listed per well: those asked for, else every channel but time and the location parameters
        let loc_params: Vec<String> = match &ix.layout {
            crate::index_sort::Layout::RowColumn(r, c) => vec![r.clone(), c.clone()],
            crate::index_sort::Layout::WellNumber(w) => vec![w.clone()],
            crate::index_sort::Layout::DivaKeywords => vec![],
        };
        let chans: Vec<String> = match input.get("channels").and_then(Json::as_arr) {
            Some(a) if !a.is_empty() => a.iter().filter_map(Json::as_str).map(|c| self.channel_arg(si, c)).collect::<R<_>>()?,
            _ => s.channels.iter().filter(|c| !c.to_ascii_uppercase().contains("TIME") && !loc_params.contains(c)).cloned().collect(),
        };
        let d = s.channels.len();
        let cidx: Vec<usize> = chans.iter().map(|c| s.channel_index(c).unwrap()).collect();
        let mut t = format!(
            "Sample {si} ({}): index sort read from {}. {}\nPlate: {} x {} ({} wells){}. {} event(s) of {} carry a well; {} well(s) shown{}.\n",
            s.name,
            ix.layout.label(),
            UNVERIFIED,
            ix.rows,
            ix.cols,
            ix.rows * ix.cols,
            ix.device.as_ref().map(|d| format!(", device \"{d}\"")).unwrap_or_default(),
            fmt_count(ix.sorted()),
            fmt_count(s.n_events),
            map.wells.iter().flatten().count(),
            if path.is_empty() { String::new() } else { format!(" for {}", path_text(&path)) }
        );
        for n in ix.notes.iter().chain(&notes) {
            t.push_str(&format!("Note: {n}.\n"));
        }
        t.push_str(&format!("well\tevent\t{}\n", chans.join("\t")));
        let mut wells_json = Vec::new();
        for ((r, c), evs) in ix.by_well() {
            let evs: Vec<usize> = evs.into_iter().filter(|&e| inside.as_ref().map_or(true, |m| m[e])).collect();
            let mut ev_json = Vec::new();
            for &e in &evs {
                let vals: Vec<f64> = cidx.iter().map(|&k| s.events[e * d + k] as f64).collect();
                t.push_str(&format!("{}\t{e}\t{}\n", well_name((r, c)), vals.iter().map(|&v| fmt_val(v)).collect::<Vec<_>>().join("\t")));
                let mut o = Json::obj();
                for (ch, v) in chans.iter().zip(&vals) {
                    o = o.with(ch, if v.is_finite() { Json::num(*v) } else { Json::Null });
                }
                ev_json.push(Json::obj().with("event", Json::num(e as f64)).with("values", o));
            }
            if !evs.is_empty() {
                wells_json.push(Json::obj().with("well", Json::Str(well_name((r, c)))).with("row", Json::num(r as f64)).with("column", Json::num(c as f64)).with("events", Json::Arr(ev_json)));
            }
        }
        // the "Sorted wells" population
        if input.get("make_population").and_then(Json::as_bool).unwrap_or(false) {
            let name = input.get("population_name").and_then(Json::as_str).unwrap_or("Sorted wells").to_string();
            let parent = self.node_at(si, &path)?;
            let mut rows: Vec<u32> = ix.wells.iter().enumerate().filter(|(_, w)| w.is_some()).map(|(e, _)| e as u32).collect();
            if let Some(m) = &inside {
                rows.retain(|&r| m[r as usize]);
            }
            let k = rows.len();
            self.session.set_index_population(si, parent, &name, rows)?;
            t.push_str(&format!("Made the population \"{name}\" under {} in sample {si}: the {} sorted event(s) (one undo step).\n", path_text(&path), fmt_count(k)));
        }
        let label = color.as_deref().map(|c| self.session.channel_label(c)).unwrap_or_else(|| "sorted events per well".into());
        let fmt = |v: f64| if color.is_some() { fmt_val(v) } else { format!("{v:.0}") };
        let fig = map.figure(&format!("{}: {label}", self.session.sample(si).name.trim_end_matches(".fcs")), fmt, false);
        let png = crate::raster::to_png(&crate::raster::rasterize(&fig, 110.0, false)?, 110.0)?;
        t.push_str(&format!("Picture: the plate, one sorted cell per well, coloured by {label} ('.' in the plate table = no sorted event).\n"));
        t.push_str(&map.to_text(fmt));
        let data = Json::obj()
            .with("layout", Json::Str(ix.layout.label()))
            .with("verified", Json::Bool(ix.verified))
            .with("rows", Json::num(ix.rows as f64))
            .with("columns", Json::num(ix.cols as f64))
            .with("device", ix.device.clone().map_or(Json::Null, Json::Str))
            .with("sorted_events", Json::num(ix.sorted() as f64))
            .with("notes", Json::Arr(ix.notes.iter().chain(&notes).cloned().map(Json::Str).collect()))
            .with("wells", Json::Arr(wells_json));
        self.status = format!("AI agent read the index sort of sample {si} ({} sorted events).", ix.sorted());
        Ok(ToolOutput { text: t.trim_end().to_string(), png: Some(png), is_error: false, data: Some(data) })
    }
}

/// The file's own parameters (no derived Comp- channels), row-major.
fn base_events(s: &crate::sample::LoadedSample) -> Vec<f32> {
    let (d, nb) = (s.channels.len(), s.n_base);
    if d == nb {
        return s.events.clone();
    }
    (0..s.n_events).flat_map(|r| s.events[r * d..r * d + nb].iter().copied()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::LoadedSample;

    fn j(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn an_agent_reads_the_wells_of_an_index_sort_sees_the_plate_and_makes_the_population() {
        let mut app = App::new();
        // 20 events, the first 14 sorted into A1..A12, B1, B2 (Diva keywords, counting from 0)
        let ev: Vec<f32> = (0..20).flat_map(|i| [1000.0 + i as f32, 100.0 * i as f32]).collect();
        let mut s = LoadedSample::synthetic("sort plate1.fcs", &["FSC-A", "PE-A"], vec![262_144.0; 2], ev);
        let locs: Vec<String> = (0..12).map(|c| format!("0,{c}")).chain(["1,0".to_string(), "1,1".to_string()]).collect();
        s.keywords.insert("INDEX SORTING LOCATIONS".into(), locs.join(";"));
        s.keywords.insert("INDEX SORTING DEVICE TYPE".into(), "96 Well - U bottom".into());
        app.session.add_sample(s);
        let r = app.run_tool("index_sort", &j(r#"{"sample":0,"color_by":"PE-A","make_population":true}"#));
        assert!(!r.is_error, "{}", r.text);
        assert!(r.text.contains("UNVERIFIED") && r.text.contains("8 x 12") && r.text.contains("14 event(s) of 20 carry a well"), "{}", r.text);
        assert!(r.text.contains("B2\t13\t1013\t1300"), "{}", r.text);
        assert!(r.png.is_some());
        let wells = r.data.as_ref().unwrap().get("wells").and_then(Json::as_arr).unwrap();
        assert_eq!(wells.len(), 14);
        let node = app.session.tree(0).find(&["Sorted wells"]).unwrap();
        assert_eq!(app.session.count(0, node), 14);
        // the plate_map shows the same plate
        let p = app.run_tool("plate_map", &j(r#"{"index_sort_sample":0,"metric":"median","channel":"PE-A"}"#));
        assert!(!p.is_error && p.text.contains("A\t0.00\t100\t200"), "{}", p.text);
        // a file without locations says how to name a parameter
        app.session.add_sample(LoadedSample::synthetic("plain.fcs", &["FSC-A", "PE-A"], vec![262_144.0; 2], vec![1.0, 2.0]));
        let e = app.run_tool("index_sort", &j(r#"{"sample":1}"#));
        assert!(e.is_error && e.text.contains("well_parameter"), "{}", e.text);
    }
}
