//! The version this shell reports: Settings → About.
//!
//! The build fills a fixed slot with the workspace version. `pack-msix.ps1` overwrites it in the
//! finished exe before signing (`packaging/windows/stamp-version.ps1`), so a canary reports its
//! own build and the run number never reaches cargo.

use punktfunk_core::version_slot::{self, Slot};
use std::sync::OnceLock;

#[used]
static SLOT: Slot = version_slot::slot(env!("CARGO_PKG_VERSION"));

pub(crate) fn get() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| version_slot::read(&SLOT))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unstamped_exe_reports_the_workspace_version() {
        assert_eq!(super::get(), env!("CARGO_PKG_VERSION"));
    }
}
