//! Stopping a long computation from another thread: the engines that take an `Option<&AtomicBool>` look at it once per
//! round and give up with [`CANCELLED`] as their error when it is set.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The error text of a computation that was stopped on request (compare with `==` to tell it from a real failure).
pub const CANCELLED: &str = "cancelled";

/// `Err(CANCELLED)` once the flag is set; `None` never cancels.
pub fn check(flag: Option<&AtomicBool>) -> Result<(), String> {
    here();
    match flag {
        Some(f) if f.load(Ordering::Relaxed) => Err(CANCELLED.into()),
        _ => Ok(()),
    }
}

thread_local! {
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Run `f` so that every engine under it gives up at its next round once `flag` is set: the engines that take no flag
/// of their own ask [`here`]. `Err(CANCELLED)` when it was stopped; any other panic goes on.
pub fn stoppable<T>(flag: Arc<AtomicBool>, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let before = STOP.with(|s| s.borrow_mut().replace(flag));
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    STOP.with(|s| *s.borrow_mut() = before);
    match out {
        Ok(r) => r,
        Err(p) if p.is::<Stopped>() => Err(CANCELLED.into()),
        Err(p) => std::panic::resume_unwind(p),
    }
}

/// `f` for a thread an engine starts itself: [`here`] works in it as on the thread that called this.
pub fn carry<T>(f: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let flag = STOP.with(|s| s.borrow().clone());
    move || {
        STOP.with(|s| *s.borrow_mut() = flag);
        f()
    }
}

struct Stopped;

/// Called once per round of a long computation: leaves it when the work around it was stopped (see [`stoppable`]).
/// Costs one read of a flag; without a flag, and on the threads an engine starts itself, it does nothing.
pub fn here() {
    let stop = STOP.with(|s| s.borrow().as_ref().is_some_and(|f| f.load(Ordering::Relaxed)));
    if stop {
        // not `panic!`: nothing went wrong, so nothing is printed
        std::panic::resume_unwind(Box::new(Stopped));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stopped_computation_leaves_at_its_next_round_and_a_crash_stays_a_crash() {
        let flag = Arc::new(AtomicBool::new(false));
        assert_eq!(stoppable(flag.clone(), || { here(); Ok(3) }), Ok(3));
        let f = flag.clone();
        let mut rounds = 0;
        let r: Result<(), String> = stoppable(flag, || loop {
            here();
            rounds += 1;
            f.store(rounds == 5, Ordering::Relaxed);
        });
        assert_eq!((r, rounds), (Err(CANCELLED.to_string()), 5));
        here(); // outside there is nothing to stop
        assert!(std::panic::catch_unwind(|| stoppable(Arc::new(AtomicBool::new(false)), || -> Result<(), String> { std::panic::resume_unwind(Box::new("real")) })).is_err());
    }

    #[test]
    fn the_maps_and_the_clusterings_stop_when_asked() {
        let mut rng = crate::rng::Rng::new(1);
        let x: Vec<f64> = (0..600 * 4).map(|i| rng.next_f64() + (i / 1200) as f64 * 3.0).collect();
        let set = Arc::new(AtomicBool::new(true));
        let stopped = |f: &dyn Fn() -> Result<(), String>| stoppable(set.clone(), f) == Err(CANCELLED.to_string());
        assert!(stopped(&|| crate::umap::umap(&x, 600, 4, &Default::default()).map(|_| ())), "umap");
        assert!(stopped(&|| crate::tsne::tsne(&x, 600, 4, &Default::default()).map(|_| ())), "tsne");
        assert!(stopped(&|| crate::pacmap::pacmap(&x, 600, 4, &Default::default()).map(|_| ())), "pacmap");
    }
}
