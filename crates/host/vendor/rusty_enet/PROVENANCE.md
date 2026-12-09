# Vendored: rusty_enet 0.4.1 (patched)

- **Upstream:** <https://github.com/jabuwu/rusty_enet>, a Rust transpile of
  [lsalzman/enet](https://github.com/lsalzman/enet). MIT (`LICENSE`, verbatim).
- **Source:** the published crate `rusty_enet-0.4.1.crate` from crates.io, sha256
  `5944ffaf525ad41a2b9192bec1b32bd22f71e8329369c19ccb92a6e04b25937a` (the checksum the
  workspace `Cargo.lock` held for it). Upstream commit `226e6ad303f5b1b4dd4887f3068b7be31b7f3f2e`
  (`.cargo_vcs_info.json`).
- **Wiring:** `[patch.crates-io]` in the root `Cargo.toml`; `punktfunk-host` keeps its exact
  `=0.4.1` requirement. The root `exclude` keeps the copy out of the workspace.
- **Watch:** cargo-audit can't match a path crate. The row in
  `compliance/vendored-components.md` is the advisory watch.

## Left out of the copy

`Cargo.lock`, `Cargo.toml.orig` and `rust-toolchain`. Everything else is the published crate.

## Patch

Every hunk carries the comment `punktfunk vendored patch`.

1. `src/c/protocol.rs`, `enet_protocol_handle_send_unreliable_fragment`: refuse a command whose
   `total_length` is below its `fragment_count`, as `enet_protocol_handle_send_fragment` already
   does. Without it, one counted byte allocates a fragment bitmap of up to 128 KiB.
2. `src/c/peer.rs`: the waiting-data cap (`maximum_waiting_data`) counts everything a queued
   incoming command holds, not only its payload.
   - `enet_incoming_command_cost`: the command struct, its packet struct and payload, and its
     fragment bitmap.
   - The three insert sites in `enet_peer_queue_incoming_command` charge it.
   - `enet_peer_refund_incoming_command` releases it, in `enet_peer_receive` and in
     `enet_peer_remove_incoming_commands`, before each free. Upstream never released a command
     dropped there, so its count only grew.
   - `enet_peer_remove_incoming_commands` and `enet_peer_reset_incoming_commands` take `peer`.
   - `enet_peer_reset` zeroes the count after the queue reset, not before, so the refunds there
     start from the real count.
3. `src/lib.rs`: allows `unused_assignments` and `mismatched_lifetime_syntaxes`. cargo shows a
   path crate's rustc warnings, so without it every host build logs upstream's four.

Three of the host's tests in `crates/host/punktfunk-host/src/gamestream/control.rs` fail on the
unpatched crate: `an_unreliable_fragment_with_more_fragments_than_bytes_is_refused` (hunk 1),
`an_empty_held_command_counts_against_the_cap` and `a_dropped_incomplete_fragment_releases_its_count`
(hunk 2). No test covers hunk 3.

## Re-sync

1. Fetch the new published `.crate` and check its sha256 against the one `Cargo.lock` records for
   it on a throwaway branch.
2. Replace this directory with its contents, minus the three files above.
3. Re-apply the patch (grep this copy for the marker first), unless upstream has fixed it.
4. Check: `diff -r <extracted .crate> crates/host/vendor/rusty_enet` shows only
   the three left-out files, this file and the marked hunks.
5. Update the version and sha256 here, in the compliance row and in
   `compliance/sbom/manual-components.cdx.json`. Run `cargo test -p punktfunk-host gamestream`.
