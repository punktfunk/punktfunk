# Vendored `mdns-sd` 0.22.0 (patched)

Copy of the published `mdns-sd` 0.22.0 crate (https://crates.io/crates/mdns-sd,
MIT OR Apache-2.0, © Han Xu and contributors), wired in via `[patch.crates-io]` in the workspace
root. The `.crate` file it came from has sha256
`9aaf7ecb589a3bb5e9642c3e5f79e1e54a8ea8c1c48bc9975c39d77fa640764c`, the checksum the workspace
`Cargo.lock` held for it. Upstream commit `1de5aaf636d8d951d6a70ce195e961bfaa8622df`.

It lives under `crates/core/vendor` because the host and the clients both link it.

Left out: `tests/`, `examples/`, `.github/`, `.gitignore`, `.cargo_vcs_info.json`, `Cargo.lock`
and `Cargo.toml.orig`. `Cargo.toml` loses the `[[test]]` and `[[example]]` entries that named
them.

## Patch

Grep for `punktfunk vendored patch` to find it.

- **P1**, `src/service_daemon.rs` `handle_response`: `is_for_us` starts as "this daemon has a
  service querier or a hostname resolver". A daemon that neither browses nor resolves (the
  host's advertisers) then caches no record from a response, so a LAN sender can't grow its
  cache. `accept_unsolicited` still overrides. A browsing daemon starts at `true`, as upstream.
  `test_unsolicited_records_need_a_reader` covers it.

## Re-sync

1. Fetch the new published `.crate` and check its sha256 against the checksum `Cargo.lock`
   records for it on a throwaway branch.
2. Replace this directory with its contents, minus the files above, and drop the same
   `Cargo.toml` entries.
3. Re-apply P1, unless upstream has made it unnecessary.
4. Run the crate's own tests from a copy outside the workspace before merging:
   `cp -R crates/core/vendor/mdns-sd <tmp>` then
   `cargo test --manifest-path <tmp>/mdns-sd/Cargo.toml --lib`. CI does not run them.
5. Update the version and sha256 here, in `compliance/vendored-components.md` and in
   `compliance/sbom/manual-components.cdx.json`.
