//! Stopping the network traffic of a background worker.

use std::sync::Arc;
use std::sync::atomic::{
    AtomicBool,
    Ordering,
};

use crate::error::{
    Error,
    Result,
};

/// A flag that a worker's network clients check before every connection and
/// request. Clones share it.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// An error once cancelled. It is of the kind that is never retried.
    pub fn check(&self) -> Result<()> {
        if self.0.load(Ordering::SeqCst) {
            return Err(Error::Chain("cancelled".into()));
        }
        Ok(())
    }
}

/// Held by the owner of a worker: dropping it cancels the worker.
#[derive(Debug, Default)]
pub struct CancelOnDrop(pub Cancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
