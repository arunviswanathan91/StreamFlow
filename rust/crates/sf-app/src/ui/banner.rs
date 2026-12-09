//! "Displaying N of M events" (differentiator #21): wherever a plot draws a subset of a population's events (the
//! pooled map's corner label and view_map's reply, the 3D cloud, the analysis scatter), it says so in the same words,
//! so a picture of 10,000 pooled events is never read as the whole file. Graph windows bin every event and say
//! nothing. The label sits where each plot already printed its event count: no plot is restyled.

use super::assistant_tools::fmt_count;

/// The banner's words, or `None` when every event is drawn.
pub(crate) fn subsample_text(shown: usize, total: usize) -> Option<String> {
    (total > shown).then(|| {
        let pct = 100.0 * shown as f64 / total.max(1) as f64;
        let pct = if pct < 1.0 { format!("{pct:.2}") } else { format!("{pct:.0}") };
        format!("Displaying {} of {} events ({pct} %)", fmt_count(shown), fmt_count(total))
    })
}


impl super::App {
    /// Events of the pooled population in the samples a map was pooled from (the M of "N of M").
    pub(crate) fn pooled_total(&mut self, req: &crate::embed::EmbedRequest) -> usize {
        let refs: Vec<&str> = req.restrict.iter().map(String::as_str).collect();
        let mut total = 0;
        for &s in &req.samples {
            if s >= self.session.samples().len() {
                continue;
            }
            let node = if refs.is_empty() { Some(sf_gating::GateTree::ROOT) } else { self.session.tree(s).find(&refs) };
            if let Some(n) = node {
                total += self.session.count(s, n);
            }
        }
        total
    }

    /// The map's corner label: the method and how many events it shows, "of M" when they are a subset.
    pub(crate) fn map_label(&mut self, input: &crate::embed::EmbedInput) -> String {
        let n = input.n();
        let total = self.pooled_total(&input.request);
        match subsample_text(n, total) {
            Some(t) => format!("{} · {t}", input.request.method.label()),
            None => format!("{} · {} events", input.request.method.label(), n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::subsample_text;

    #[test]
    fn the_banner_says_how_many_events_are_drawn_and_is_silent_when_all_are() {
        assert_eq!(subsample_text(10_000, 250_000).as_deref(), Some("Displaying 10,000 of 250,000 events (4 %)"));
        assert_eq!(subsample_text(500, 1_000_000).as_deref(), Some("Displaying 500 of 1,000,000 events (0.05 %)"));
        assert_eq!(subsample_text(3000, 3000), None);
        assert_eq!(subsample_text(0, 0), None);
    }
}
