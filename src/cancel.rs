//! Cancellation for background scans that run between await points.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The worker's side: poll it between chunks and stop when it is set.
#[derive(Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// The owner's side: dropping it (tab closed, job replaced) cancels the
/// worker.
#[derive(Default)]
pub struct CancelOnDrop(CancelFlag);

impl CancelOnDrop {
    pub fn flag(&self) -> CancelFlag {
        self.0.clone()
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::Relaxed);
    }
}
