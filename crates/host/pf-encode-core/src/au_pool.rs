//! Spent access-unit buffers, handed back so the next AU reuses the allocation. On Windows an AU
//! past about 1 MB is a fresh `VirtualAlloc`, and its first write faults in every page, every
//! frame. Whoever ends an AU hands its buffer back with [`give`]; a backend that builds one
//! starts from [`take`] or [`copied`]. A backend that allocates its own still works: the pool
//! fills to [`KEEP`] and later buffers drop.
//!
//! One pool per process, shared by its sessions: a buffer carries no session state.

use std::sync::{Mutex, MutexGuard};

/// Buffers kept. More than the AUs between an encoder and its send thread.
const KEEP: usize = 4;
/// A larger buffer drops, so an outsized keyframe is not held for the life of the process.
const MAX_BYTES: usize = 16 << 20;

static POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn pool() -> MutexGuard<'static, Vec<Vec<u8>>> {
    POOL.lock().unwrap_or_else(|p| p.into_inner())
}

/// A spent buffer as it was given, its bytes stale, or an empty one. A caller that `resize`s it
/// and then overwrites every byte zero-fills only what it grows by.
pub fn take() -> Vec<u8> {
    pool().pop().unwrap_or_default()
}

/// `bytes` in a taken buffer: `to_vec` without the allocation.
pub fn copied(bytes: &[u8]) -> Vec<u8> {
    let mut buf = take();
    buf.clear();
    buf.extend_from_slice(bytes);
    buf
}

/// Keep `buf` for a later [`take`]. It drops instead when the pool is full or `buf` is empty or
/// past [`MAX_BYTES`]; the drop happens after the lock is released.
pub fn give(buf: Vec<u8>) {
    if (1..=MAX_BYTES).contains(&buf.capacity()) {
        let mut pool = pool();
        if pool.len() < KEEP {
            pool.push(buf);
        }
    }
}
