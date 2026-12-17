//! The version this binary reports: the console's About row, and what its update check
//! compares.
//!
//! Linux packaging sets `PUNKTFUNK_BUILD_VERSION` to the package version, and build.rs stamps
//! it in. On Windows the build fills a fixed slot with the workspace version, and
//! `pack-msix.ps1` overwrites it in the finished exe before signing
//! (`packaging/windows/stamp-version.ps1`), so the run number never reaches cargo.

#[cfg(windows)]
use punktfunk_core::version_slot::{self, Slot};

#[cfg(windows)]
#[used]
static SLOT: Slot = version_slot::slot(env!("CARGO_PKG_VERSION"));

#[cfg(windows)]
pub(crate) fn get() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| version_slot::read(&SLOT))
}

#[cfg(not(windows))]
pub(crate) fn get() -> &'static str {
    env!("PUNKTFUNK_VERSION")
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn an_unstamped_exe_reports_the_workspace_version() {
        assert_eq!(super::get(), env!("CARGO_PKG_VERSION"));
    }
}
