//! The version this binary reports: `--version`, logs, the management API, update checks.
//!
//! The build fills a fixed slot with build.rs's `PUNKTFUNK_VERSION`. Packaging may overwrite
//! the slot in the finished binary (`packaging/windows/stamp-version.ps1`), so a per-run
//! version never reaches the compiler and an unchanged tree stays a cargo no-op.

use punktfunk_core::version_slot::{self, Slot};
use std::sync::OnceLock;

#[used]
static SLOT: Slot = version_slot::slot(env!("PUNKTFUNK_VERSION"));

pub(crate) fn get() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| version_slot::read(&SLOT))
}

#[cfg(test)]
mod tests {
    #[test]
    fn unstamped_slot_reads_the_build_version() {
        assert_eq!(super::get(), env!("PUNKTFUNK_VERSION"));
    }
}
