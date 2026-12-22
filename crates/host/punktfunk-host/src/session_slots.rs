//! The host's session limit: one slot per streaming session, since each has an encoder of its own.
//! `serve` makes the pool, and a session holds its slot until it ends.

use std::sync::Arc;
use tokio::sync::Semaphore;

/// Default cap on concurrent streaming sessions.
pub(crate) const DEFAULT_MAX_CONCURRENT: usize = 4;

/// The slots of a host that streams `max_concurrent` sessions at once. `0` is unlimited.
pub(crate) fn pool(max_concurrent: usize) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(match max_concurrent {
        0 => Semaphore::MAX_PERMITS,
        n => n,
    }))
}
