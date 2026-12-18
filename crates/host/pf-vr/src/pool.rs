//! The buffers a session lends the driver, and the hold that hands one back.
//!
//! A [`LentPool`] is one generation: its [`Pool`] record, a descriptor per buffer, and which
//! buffers the host holds. A GBM pool is what the driver renders into on the GPU, in a modifier
//! it listed; there is no LINEAR fallback, which an NVIDIA colour attachment never takes. A memfd
//! pool is LINEAR memory any process maps, for tests and the fake driver.

use crate::server::Conn;
use anyhow::{bail, Context, Result};
use pf_vr_proto::msg::{Free, Msg, Pool};
use pf_vr_proto::MAX_POOL;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// Where a session's buffers come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolKind {
    /// GBM buffers on this render node: the GPU SteamVR renders on.
    Gbm { node: PathBuf },
    /// Sealed LINEAR memfds, CPU-mapped by both sides, for tests and the fake driver. A memfd is
    /// not a dmabuf, so no encoder imports its frames. The driver must list LINEAR.
    Memfd,
}

/// One generation of lent buffers.
pub(crate) struct LentPool {
    pub(crate) record: Pool,
    pub(crate) fds: Vec<OwnedFd>,
    /// Per buffer: the host holds it, from its ready until its hold drops.
    held: Mutex<Vec<bool>>,
    withheld_peak: AtomicU32,
}

/// The row pitch of a memfd buffer: what a GPU importing LINEAR expects.
const MEMFD_PITCH: u32 = 256;

impl LentPool {
    /// `count` buffers of `width`×`height` in `fourcc`, laid out in one of `modifiers`, which is
    /// what the driver listed for `fourcc` and the encoder can read.
    pub(crate) fn allocate(kind: &PoolKind, record: Pool, modifiers: &[u64]) -> Result<LentPool> {
        let n = record.count as usize;
        if !(1..=MAX_POOL).contains(&n) {
            bail!("vr pool depth {n} is outside 1..=6");
        }
        let (width, height, fourcc) = (record.width, record.height, record.fourcc);
        let mut record = record;
        let fds = match kind {
            PoolKind::Memfd => {
                if !modifiers.contains(&0) {
                    bail!("the vr driver can't render into LINEAR memory");
                }
                let stride = (width * 4).next_multiple_of(MEMFD_PITCH);
                record.modifier = 0;
                (0..n)
                    .map(|i| {
                        record.strides[i] = stride;
                        memfd(u64::from(stride) * u64::from(height))
                    })
                    .collect::<Result<Vec<_>>>()?
            }
            PoolKind::Gbm { node } => {
                let bufs = gbm(node, width, height, fourcc, modifiers, n)?;
                let modifier = bufs[0].modifier;
                if bufs.iter().any(|b| b.modifier != modifier) {
                    bail!("gbm laid one vr pool out in two modifiers");
                }
                record.modifier = modifier;
                bufs.into_iter()
                    .enumerate()
                    .map(|(i, b)| {
                        record.strides[i] = b.stride;
                        record.offsets[i] = b.offset;
                        b.fd
                    })
                    .collect()
            }
        };
        Ok(LentPool {
            record,
            fds,
            held: Mutex::new(vec![false; n]),
            withheld_peak: AtomicU32::new(0),
        })
    }

    /// The driver hands buffer `index` over. `false`: it is not the driver's to hand over.
    pub(crate) fn take(&self, index: u32) -> bool {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot @ false) = held.get_mut(index as usize) else {
            return false;
        };
        *slot = true;
        let now = held.iter().filter(|h| **h).count() as u32;
        self.withheld_peak.fetch_max(now, Ordering::Relaxed);
        true
    }

    /// Buffer `index` is the driver's again.
    pub(crate) fn give_back(&self, index: u32) {
        if let Some(slot) = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(index as usize)
        {
            *slot = false;
        }
    }

    /// The most buffers held at once since the last call.
    pub(crate) fn take_peak(&self) -> u32 {
        let now = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|h| **h)
            .count() as u32;
        self.withheld_peak.swap(now, Ordering::Relaxed).max(now)
    }
}

/// Returns its buffer to the driver when the last clone drops, on whatever thread that is.
pub(crate) struct BufHold {
    pub(crate) pool: Arc<LentPool>,
    pub(crate) conn: Weak<Conn>,
    pub(crate) index: u32,
}

impl BufHold {
    pub(crate) fn release(pool: &LentPool, conn: &Weak<Conn>, index: u32) {
        pool.give_back(index);
        if let Some(conn) = conn.upgrade() {
            let generation = pool.record.generation;
            conn.send(&Msg::Free(Free { generation, index }));
        }
    }
}

impl Drop for BufHold {
    fn drop(&mut self) {
        Self::release(&self.pool, &self.conn, self.index);
    }
}

fn memfd(len: u64) -> Result<OwnedFd> {
    use rustix::fs::{MemfdFlags, SealFlags};
    let fd = rustix::fs::memfd_create(
        "punktfunk-vr-buffer",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .context("create a vr buffer memfd")?;
    rustix::fs::ftruncate(&fd, len).context("size a vr buffer memfd")?;
    rustix::fs::fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)
        .context("seal a vr buffer memfd")?;
    Ok(fd)
}

struct GbmBuffer {
    fd: OwnedFd,
    stride: u32,
    offset: u32,
    modifier: u64,
}

/// GBM buffers, each kept only as a duplicate of its dmabuf descriptor: the dmabuf holds the
/// memory, so the GBM objects and the device close here, on this thread.
fn gbm(
    node: &std::path::Path,
    width: u32,
    height: u32,
    fourcc: u32,
    modifiers: &[u64],
    count: usize,
) -> Result<Vec<GbmBuffer>> {
    use pf_zerocopy::gbm::{GbmBo, GbmDevice, GBM_BO_USE_RENDERING};
    if modifiers.is_empty() {
        bail!("the vr driver and the encoder share no modifier for fourcc {fourcc:#010x}");
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(node)
        .with_context(|| format!("open {}", node.display()))?;
    let device = std::rc::Rc::new(GbmDevice::open(file).context("open the gbm device")?);
    (0..count)
        .map(|_| {
            let bo = GbmBo::alloc(
                &device,
                width,
                height,
                fourcc,
                modifiers,
                GBM_BO_USE_RENDERING,
            )?;
            if bo.planes != 1 || !modifiers.contains(&bo.modifier) {
                bail!(
                    "gbm gave a {}-plane vr buffer in modifier {:#x}",
                    bo.planes,
                    bo.modifier
                );
            }
            Ok(GbmBuffer {
                fd: bo.fd.try_clone().context("dup a vr buffer")?,
                stride: bo.stride,
                offset: bo.offset,
                modifier: bo.modifier,
            })
        })
        .collect()
}
