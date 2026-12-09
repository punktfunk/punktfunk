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

## Patches

Grep for `punktfunk vendored patch` to find them. Each hunk names its patch, `(P1)` to `(P5)`.
Together they bound what a LAN sender can make a daemon hold: the cache, its timers and the
set of resolved instances.

- **P1**, which records a daemon caches. `src/service_daemon.rs` `records_read`, called from
  `handle_response`. A PTR must name a browsed type. An SRV or TXT must sit under a browsed
  type. An A or AAAA must name a resolved hostname or an SRV target, from the same response or
  the cache. An NSEC passes either rule. Upstream caches every record of a response that has no
  PTR answer. A daemon that neither browses nor resolves, like the host's advertisers, caches
  nothing. `accept_unsolicited` still caches everything. An address that arrives before its SRV
  is dropped and asked for again, which costs one round trip. Tests:
  `test_unsolicited_records_need_a_reader`, `test_a_browse_caches_what_it_reads`.
- **P2**, cache caps. `src/dns_cache.rs` `MAX_CACHE_ENTRIES` (8192 keys plus records),
  `MAX_RECORDS_PER_NAME` (256), `len` and `add_or_update`. A full cache takes no new name. A full
  cache, or a name at 256 records, takes new rdata only in place of a record the same cache-flush
  record just doomed, never for a PTR. 256 PTRs per type keep a browse's replay of the cache
  (513 events) inside its 1000-event channel, which a `const` assert checks. One `warn` line
  reports a full cache, and another only after it drains below three quarters. Tests:
  `test_full_cache_refuses_new_records`, `test_one_name_holds_at_most_256_records`,
  `test_a_browse_stops_at_the_cap`.
- **P3**, timer cap. `src/service_daemon.rs` `MAX_TIMERS` (65536), `add_timer` and
  `schedule_ip_check`. Each refreshed record queues two wake times, so a refresh flood would
  grow the heap without end. A refused wake time only delays its work, which stays queued. The
  IP check's wake time is never refused, so all due work runs at most one IP-check interval
  late (5 s, the default). This relies on a nonzero interval, and the workspace never changes
  it. Test: `test_timer_cap_spares_the_ip_check`.
- **P4**, TTL clamp. `src/dns_parser.rs` `read_rr_records`: a record in a response keeps a TTL
  of at most 4500 s (`DNS_OTHER_TTL`, made crate-visible in `src/service_info.rs`), so every
  cached record expires. Known answers in a query keep theirs. Test:
  `test_response_ttl_is_clamped`.
- **P5**, orphan drain. `src/dns_cache.rs` `evict_expired_rest` drops what upstream's evictions
  leave: expired SRV and TXT records with no PTR, expired NSEC records, empty keys and subtypes
  with no instance record. `src/service_daemon.rs` `evict_expired_rest` runs it in every pass of
  `run` and forgets a resolved instance whose SRV is gone. Tests:
  `test_evict_expired_rest_drops_orphans`, `test_resolved_stays_within_the_cache`.

Test call sites of `add_or_update` pass `&mut None` for P2's new argument. `src/lib.rs` gains a
no-op `warn` macro for builds without the `logging` feature.

## Re-sync

1. Fetch the new published `.crate` and check its sha256 against the checksum `Cargo.lock`
   records for it on a throwaway branch.
2. Replace this directory with its contents, minus the files above, and drop the same
   `Cargo.toml` entries.
3. Re-apply P1 to P5, each unless upstream has made it unnecessary. Keep the hunk markers.
4. Run the crate's own tests from a copy outside the workspace before merging:
   `cp -R crates/core/vendor/mdns-sd <tmp>` then
   `cargo test --manifest-path <tmp>/mdns-sd/Cargo.toml --lib`. CI does not run them. Compare
   a failure with the unpatched crate: some timing and interface tests fail there too.
5. Update the version and sha256 here, in `compliance/vendored-components.md` and in
   `compliance/sbom/manual-components.cdx.json`.
