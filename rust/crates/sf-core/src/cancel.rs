//! Stopping a long computation from another thread: the engines that take an `Option<&AtomicBool>` look at it once per
//! round and give up with [`CANCELLED`] as their error when it is set.

use std::sync::atomic::{AtomicBool, Ordering};

/// The error text of a computation that was stopped on request (compare with `==` to tell it from a real failure).
pub const CANCELLED: &str = "cancelled";

/// `Err(CANCELLED)` once the flag is set; `None` never cancels.
pub fn check(flag: Option<&AtomicBool>) -> Result<(), String> {
    match flag {
        Some(f) if f.load(Ordering::Relaxed) => Err(CANCELLED.into()),
        _ => Ok(()),
    }
}
