//! Files real cytometers wrote, kept beside the test assets (`real-fcs-collection`, not in the repository). Each answer
//! comes from the file itself or from another reader, not from this one. Skipped where the files are not there.

use sf_fcs::Fcs;
use std::path::PathBuf;

fn file(name: &str) -> Option<Vec<u8>> {
    let base = PathBuf::from(std::env::var("STREAMFLOW_TEST_ASSETS").ok()?);
    let p = base.parent()?.join("real-fcs-collection").join(name);
    // a folder that is there must hold the file
    p.parent()?.is_dir().then(|| std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())))
}

fn of_parser(name: &str) -> Option<Vec<u8>> {
    file(&format!("eyurtsev-fcsparser/fcsparser__tests__data__FlowCytometers__{name}"))
}

#[test]
fn cytek_24_bit_integers() {
    let Some(b) = of_parser("Cytek_xP5__Cytek_xP5.fcs") else { return };
    let f = Fcs::parse(&b).unwrap();
    assert_eq!((f.n_events, f.params.len()), (23_126, 8));
    // FlowCal reads a sum of 210494488 ticks of 0.001 s
    let t: f64 = f.column("TIME").unwrap().iter().sum();
    assert!((t - 210_494.488).abs() < 0.01, "{t}");
}

#[test]
fn macsquant_empty_values_lose_no_keyword() {
    let Some(b) = of_parser("MiltenyiBiotec__FCS3.1__EY_2013-07-19_PBS_FCS_3.1_Well_A1.001.fcs") else { return };
    let f = Fcs::parse(&b).unwrap();
    assert!(f.text.contains_key("@MB_EXPERIMENT") && f.text.contains_key("@MB_P10_BASE"));
    assert_eq!((f.n_events, f.params.len()), (10_000, 19));
}

#[test]
fn guava_runs_and_gains() {
    let Some(b) = of_parser("GuavaMuse__Guava Muse.fcs") else { return };
    let (all, e) = Fcs::parse_all(&b).unwrap();
    assert!(e.is_none());
    assert_eq!(all.iter().map(|f| f.n_events).collect::<Vec<_>>(), [108, 50_081, 111_496, 50_037]);
    // the logarithm of the stored FSC-HLin is stored beside it, so it says what was stored: that / 2.95 is the value
    let (lin, log) = (all[1].column("FSC-HLin").unwrap(), all[1].column("FSC-HLog").unwrap());
    let checked = lin.iter().zip(&log).filter(|(_, l)| **l > 1.0).map(|(v, l)| assert!((v * 2.95 / 10f64.powf(*l) - 1.0).abs() < 0.01, "{v} {l}")).count();
    assert!(checked > 10_000, "{checked}");
}

#[test]
fn cyan_header_and_text_disagree() {
    let Some(b) = file("tlnagy-fcsexamples/Beckman Coulter - Cyan.fcs") else { return };
    let f = Fcs::parse(&b).unwrap();
    assert!(f.repairs.iter().any(|r| r.code == "FCS-R8"));
    // read from the wrong place the values pass the channels' range
    assert!(f.params.iter().enumerate().all(|(c, p)| f.events.iter().skip(c).step_by(f.params.len()).all(|v| (*v as f64) <= p.range.max(65_536.0))));
}

#[test]
fn a_cut_file_is_refused() {
    let Some(b) = of_parser("cytek-nl-2000__sample_header.fcs") else { return };
    assert!(Fcs::parse(&b).is_err());
}
