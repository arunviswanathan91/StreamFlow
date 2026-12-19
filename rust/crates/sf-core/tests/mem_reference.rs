//! Parity of `sf_core::mem` with an independent numpy transcription of Diggins et al. (2017).
//! `reference_mem.txt` is written by `rust/tools/gen_mem_reference.py`. Both sides use type-7 percentiles, so the
//! scores agree to rounding (1e-10).

use sf_core::mem::mem_scores;

#[test]
fn mem_matches_numpy() {
    let text = include_str!("reference_mem.txt");
    let mut lines = text.lines();
    let mut cases = 0;
    while let Some(head) = lines.next() {
        let h: Vec<&str> = head.split_whitespace().collect();
        assert_eq!(h[0], "case");
        let (name, n, d, k): (&str, usize, usize, usize) = (h[1], h[2].parse().unwrap(), h[3].parse().unwrap(), h[4].parse().unwrap());
        let mut field = |key: &str| -> Vec<String> {
            let l = lines.next().unwrap();
            let mut it = l.split_whitespace();
            assert_eq!(it.next(), Some(key), "{name}");
            it.map(str::to_string).collect()
        };
        let data: Vec<f64> = field("data").iter().map(|x| x.parse().unwrap()).collect();
        let labels: Vec<Option<usize>> = field("labels").iter().map(|x| x.parse::<i64>().unwrap()).map(|x| if x < 0 { None } else { Some(x as usize) }).collect();
        let want: Vec<f64> = field("scores").iter().map(|x| if x == "nan" { f64::NAN } else { x.parse().unwrap() }).collect();
        let floor: f64 = field("floor")[0].parse().unwrap();
        let m = mem_scores(&data, n, d, &labels, k).unwrap();
        assert!((m.iqr_floor - floor).abs() < 1e-12 * floor.max(1.0), "{name}: floor {} vs {floor}", m.iqr_floor);
        for (i, (a, b)) in m.scores.iter().zip(&want).enumerate() {
            assert!((a.is_nan() && b.is_nan()) || (a - b).abs() < 1e-10, "{name}: score {i}: {a} vs {b}");
        }
        cases += 1;
    }
    assert_eq!(cases, 2);
}
