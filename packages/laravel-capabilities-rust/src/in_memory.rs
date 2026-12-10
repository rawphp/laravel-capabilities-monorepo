//! What the in-memory stores share: an injectable clock and a lock that survives poisoning.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

pub(crate) type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;

/// Lock `mutex`, taking the data back from a panicked holder. Each store keeps its rows
/// consistent between statements, so a poisoned lock still guards whole rows.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
