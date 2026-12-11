//! Names of the virtual outputs the host creates where it picks the name: `PF-<slot>` for a
//! device's standing head, `PF-<pid>-<n>` from a per-process counter. Hyprland, niri,
//! Umbriel and mango name their heads with these. sway names its own (`HEADLESS-<n>`).

use std::sync::atomic::{AtomicU32, Ordering};

/// Per-process seq for `PF-<pid>-<n>`. Named outputs skip sway's before/after
/// diff race.
static OUTPUT_SEQ: AtomicU32 = AtomicU32::new(0);

/// `PF-<pid>-<n>`: the name of a head whose standing name is listed already, such as a second
/// head while the device's own is still up (a rebuild creates before it drops). The pid is the
/// reclaim's key for these; a standing head's is the journal. niri mints from the same counter.
pub(crate) fn next_output_name() -> String {
    format!(
        "PF-{}-{}",
        std::process::id(),
        OUTPUT_SEQ.fetch_add(1, Ordering::Relaxed) + 1
    )
}

/// The name a create gives its head: the standing `PF-<slot>`, or `PF-0` for a device with no
/// slot (Moonlight, shared identity), which compositor config can key on. Slot ids start at 1.
/// A standing name the compositor lists already (the device's own head during a rebuild, or a
/// leftover the journal has not taken back) takes the counter's. Nothing is removed here.
pub(crate) fn head_name(slot: Option<u32>, listed: impl FnOnce(&str) -> bool) -> String {
    let standing = format!("PF-{}", slot.unwrap_or(0));
    if listed(&standing) {
        next_output_name()
    } else {
        standing
    }
}

/// `PF-<slot>` or `PF-<pid>-<n>`. A user's own `PF-office` must not match.
pub(crate) fn is_managed_output(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("PF-") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_names_are_unique_and_prefixed() {
        let a = next_output_name();
        let b = next_output_name();
        assert!(a.starts_with("PF-") && b.starts_with("PF-"));
        assert_ne!(a, b);
    }

    /// A head takes its standing name, `PF-0` with no slot, while the compositor does not list
    /// it; a listed one (its own head during a rebuild, or a leftover) takes the counter's.
    #[test]
    fn a_head_takes_its_standing_name_only_while_free() {
        let counter = format!("PF-{}-", std::process::id());
        assert_eq!(head_name(Some(3), |_| false), "PF-3");
        let taken = head_name(Some(3), |n| n == "PF-3");
        assert!(taken.starts_with(&counter), "{taken}");
        assert_eq!(head_name(None, |_| false), "PF-0");
        assert!(is_managed_output("PF-0"));
        assert!(head_name(None, |n| n == "PF-0").starts_with(&counter));
    }

    /// The counter name carries the creating host's pid, so a second host's names never
    /// collide with ours. A slot head `PF-<n>` is managed too.
    #[test]
    fn a_name_carries_its_owner_pid_and_only_ours_is_managed() {
        let mine = next_output_name();
        assert!(mine.starts_with(&format!("PF-{}-", std::process::id())));
        assert!(is_managed_output(&mine));
        assert!(is_managed_output("PF-1"));

        // A user's own monitor that happens to start with the prefix, and the
        // connectors every wlr-family compositor mints.
        for theirs in ["PF-office", "PF-", "PF-12-abc", "HEADLESS-1", "DP-1", ""] {
            assert!(!is_managed_output(theirs), "{theirs:?} is not ours");
        }
    }
}
