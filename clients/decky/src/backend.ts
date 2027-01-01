// Bridge to the Python backend (main.py) + shared types.
//
// The calls under "The CLI shells" are thin shells over the headless `punktfunk` CLI, so their
// types are the CLI's JSON shapes rather than anything this plugin invents. The plugin never
// models the client's stores itself: it would drift from them with every field the client adds.

import { callable } from "@decky/api";

/** A preset as the CLI resolves it — ids are dangling-checked and names attached. */
export interface Preset {
  id: string;
  name: string;
}

/**
 * A host answering on mDNS right now (`punktfunk discover --json`).
 *
 * `saved`/`paired` are annotated BY THE CLI against the saved-hosts store — fingerprint first,
 * address second. The plugin does not join the two lists itself; that rule living in one place
 * is what stops this surface disagreeing with the desktop client about the same box.
 */
export interface DiscoveredHost {
  name: string;
  addr: string;
  port: number;
  fp: string; // advertised cert fingerprint (lowercase hex); "" when not advertised
  pq?: string; // the host's ML-DSA-87 fingerprint; "" from an older host, absent from an older client
  pair: string; // the HOST's policy: "required" | "optional"
  id: string; // the host's advertised stable id; "" when not advertised
  mgmt: number; // management-API port; 0 = not advertised
  os: string; // OS-identity chain, e.g. "linux/fedora/bazzite"; "" on older hosts
  saved: boolean;
  /** The saved record's id when the CLI matched one; null or absent from an older client. */
  saved_id?: string | null;
  paired: boolean;
}

/**
 * A host in the shared saved-hosts store (`punktfunk hosts list --probe --json`) — the same
 * `client-known-hosts.json` the desktop client owns.
 *
 * `online` comes from a mDNS-INDEPENDENT probe, so a host reached over Tailscale/VPN is not
 * shown offline merely because it never advertises; `null` means the probe was skipped.
 *
 * `preset` is the host's DEFAULT binding, which a plain connect applies silently. It is not
 * the same thing as `pinned_presets`, which are the cards a user chose to surface. Both come
 * back already resolved against the preset catalog, so this plugin never opens it. A client
 * older than the rename sends them only as `profile` / `pinned_profiles`.
 */
export interface SavedHost {
  id: string | null; // the record's stable id — the reference a launch should use
  name: string;
  addr: string;
  port: number;
  fp_hex: string; // "" for a placeholder saved by address with no pin yet
  pq_pin?: string; // the ML-DSA-87 pin saved for the host; "" before a rollover, absent from an older client
  paired: boolean;
  mac: string[];
  os: string;
  last_used: number | null;
  clipboard_sync: boolean;
  preset?: Preset | null;
  pinned_presets?: Preset[];
  profile?: Preset | null;
  pinned_profiles?: Preset[];
  online: boolean | null;
  /** This device's own host. Absent from a client older than the field. */
  local?: boolean;
}

/**
 * Every backend call answers in this shape. `error` is a stable code, never prose:
 *
 * - `client-unavailable` — no client is installed, or the call never ran
 * - `client-outdated`    — the installed client predates the verb (its `--json` answer says
 *                          `unknown-command`, or `discover` exits 5)
 * - `unreachable`        — the host did not answer
 * - `refused`            — trust rejected: a wrong PIN, or a fingerprint that already differs
 * - `needs-pairing`      — the CLI refused because it needs a person
 * - `unresolved`         — nothing matched what was named
 * - `bad-fingerprint`    — request access was handed a fingerprint that is not 64 hex digits
 * - `client-error`       — anything else
 *
 * `detail` is the CLI's own last line, English: for the log, never for the screen.
 */
export interface CliResult {
  ok: boolean;
  error?: string;
  detail?: string;
}

/**
 * What a verb that acts answered under `--json`: `outcome` is the CLI's id for what happened and
 * `reason` its cause, in the CLI's own words. A client too old to send an id leaves `notice`, its
 * sentence, which is English from a service.
 */
export interface Said {
  outcome?: string;
  reason?: string;
  notice?: string;
}

export interface DiscoverResult extends CliResult {
  hosts?: DiscoveredHost[];
}

export interface HostsResult extends CliResult {
  hosts?: SavedHost[];
}

export interface PairResult extends CliResult {
  fp?: string;
  /** The host's token for why it turned this device away (`not-armed`, `denied`, …). */
  reject?: string;
}

/**
 * One title of a host's library (`punktfunk library <ref> --json`). `id` is store-qualified —
 * `steam:570`, `custom:…` — and is the handle a launch names; the Steam ones are what the game
 * page matches against Steam's own appids.
 */
export interface LibraryGame {
  id: string;
  store: string;
  title: string;
}

export interface LibraryResult extends CliResult {
  games?: LibraryGame[];
}

/** One profile on a host, from `punktfunk profiles <ref> --json`. */
export interface HostProfile {
  id: string;
  display_name: string;
  accent?: string | null;
  owner: boolean;
  /** The one line under it: `Sign in to Steam on the first stream`, `In use by Ben's Apple TV`. */
  note?: string | null;
  /** The body of the take-over question, sent only when a stream as this profile must ask. */
  take_over?: string | null;
  /** When its seat was last used, in words: the row's second line. */
  last_used?: string | null;
  /** Its picture as a data URL. A client older than this field sends none. */
  picture?: string | null;
}

export interface ProfilesResult extends CliResult {
  profiles?: HostProfile[];
  /** The profile this Deck plays as on that host, if it picked one. */
  picked?: string | null;
}

export interface RunnerInfo {
  runner: string; // absolute path to bin/punktfunkrun.sh
  app_id: string; // flatpak app id
  exists: boolean;
  // Which client the backend resolved: the flatpak, a native install (.deb/rpm/sysext/AUR/nix),
  // or none at all. `runner_info` sends both; a missing `client_bin` reads as the flatpak.
  client_kind?: "flatpak" | "native" | "none";
  // Absolute path of the native binary; "" for flatpak. Passed to the wrapper as PF_CLIENT_BIN.
  client_bin?: string;
}

export interface UpdateInfo {
  current: string; // installed PLUGIN version (package.json)
  latest: string; // newest plugin version in our registry for this channel
  artifact: string; // immutable zip URL Decky should install
  hash: string; // sha256 of that zip (Decky verifies it)
  channel: string; // "latest" (stable) | "canary"
  update_available: boolean; // a newer PLUGIN build is available
  // The CLIENT versions independently of this plugin, and how it updates depends on how it was
  // installed. A flatpak is compared by OSTree commit, in the scope it is installed in (a
  // system-wide `sudo flatpak update` misses a per-user install); every other install is
  // compared by the client itself against the signed per-channel manifest
  // (`punktfunk-client --check-update`).
  client_update_available: boolean;
  client_current: string; // installed client commit (flatpak) or version (native)
  client_latest: string; // newest client commit (flatpak) or version (native)
  // "flatpak" | "apt" | "dnf" | "zypper" | "pacman" | "rpm-ostree" | "sysext" |
  // "steamos-source" | "nix" | "source" | "" (`InstallKind::as_str` in pf-update-check).
  client_install: string;
  // Who can perform the update: "flatpak" (this plugin runs it), "helper" (the client drives the
  // packaged root helper), "none" (nothing here can — show `client_command`).
  client_applier: string;
  client_command: string; // one copy-pastable line that updates this install by hand
  client_opt_in: string; // set when one-tap WOULD work after `usermod -aG punktfunk-update`
  client_channel: string; // a flatpak client's channel, "latest" | "canary"; "" otherwise
  // The client check couldn't complete — NEVER rendered as "up to date". "client-outdated" |
  // "client-unavailable" | "no-origin" | "fetch-failed" (flatpak: the remote was unreachable).
  client_error?: string;
  error?: string; // "update-channel-unknown" (dev build) | "fetch-failed"
}

// Steam-shortcut artwork (assets/ in the plugin dir): base64 PNGs keyed grid / gridwide /
// hero / logo, plus the icon's absolute path (SetShortcutIcon wants a file). Keys for
// missing files are absent.
export interface ShortcutArt {
  grid?: string;
  gridwide?: string;
  hero?: string;
  logo?: string;
  icon_path: string;
}

// ---- The CLI shells -------------------------------------------------------------------

/** Browse the LAN over mDNS. Bounded by the CLI's browse (`DISCOVER_DEFAULT_SECS`) plus a
 *  cold-start allowance. */
export const discover = callable<[], DiscoverResult>("discover");
/** The saved hosts, probed for reachability, with profiles and pinned cards resolved. */
export const hosts = callable<[], HostsResult>("hosts");
/** The PIN ceremony. `refused` = wrong PIN or a host that isn't armed. */
export const pair = callable<
  [addr: string, port: number, pin: string, name: string],
  PairResult
>("pair");
/**
 * No-PIN pairing: wait for the host's operator to approve this Deck (`REQUEST_ACCESS_TIMEOUT` in
 * pf-client-core), pinned to `fp`, the advertised fingerprint `trustHost` saved. The address
 * alone names both OS installs of a dual-boot box. Never streams.
 */
export const requestAccess = callable<
  [addr: string, port: number, name: string, fp: string],
  PairResult
>("request_access");
/**
 * This Deck's device code, which the host's console shows beside a request for access. A client
 * too old for it answers `client-outdated`.
 */
export const deviceCode = callable<
  [],
  { ok: true; code: string } | { ok: false; error: string }
>("device_code");
/**
 * Step 1 of request access: save the host with its ADVERTISED fingerprints, pinned but unpaired.
 * The connect that follows holds the host to `pq`, which is the only thing standing between the
 * wait for approval and an impostor answering for the host. Idempotent; a host already saved
 * under a DIFFERENT `fp` comes back `refused` rather than being overwritten.
 */
export const trustHost = callable<
  [addr: string, port: number, fp: string, name: string, pq: string],
  CliResult
>("trust_host");
/**
 * The host's game library. Paired hosts only: the library routes take the paired identity
 * over mTLS, so a host that merely has a pinned fingerprint answers `needs-pairing`.
 */
export const library = callable<[ref: string], LibraryResult>("library");

export const profiles = callable<[ref: string], ProfilesResult>("profiles");

/** One action the host lets this Deck run (`punktfunk actions <ref> --json`). */
export interface HostAction {
  id: string; // `power.sleep`, `power.reboot`, …; a later host may add more
  label: string; // the CLI's words, for an id this plugin has none for
  danger: boolean; // the host loses what it is running: confirm first
  available: boolean;
  unavailable_reason?: string | null;
}

export interface ActionsResult extends CliResult {
  actions?: HostAction[];
}

/** The host's actions this Deck's access grants. A host that is off lists none. */
export const actions = callable<[ref: string], ActionsResult>("actions");
/** Run one by id. `outcome` is `sent` or `failed`. */
export const runAction = callable<[ref: string, actionId: string], CliResult & Said>("run_action");
/** Wake a saved host and wait for it (`WAKE_TIMEOUT_SECS` in pf-client-core). `unresolved`: no
 *  MAC is known. */
export const wake = callable<[ref: string], CliResult>("wake");

/** One row of the host's Screen section (`punktfunk screen <ref> --json`), as data to word. */
export interface ScreenRow {
  kind: "role" | "monitor" | "own"; // `own`: a host without roles
  id: string; // `only` | `main` | `second`, a connector, or `own`
  label: string | null; // the host's name for a monitor
  detail: string; // a monitor's connector and mode
  header: boolean; // the first monitor under "Show a monitor"
  checked: boolean; // what a connect gets now
  pickable: boolean;
  in_use_by: string | null; // the device streaming this monitor now
  off: boolean;
}

/** Why nothing can be picked: the host's settings file, its access, or the host's preset. */
export type ScreenNote = "locked" | "host_decides" | "preset";

export interface ScreensResult extends CliResult {
  rows?: ScreenRow[];
  note?: ScreenNote | null;
  preset?: string | null; // the preset's name, with note `preset`
  may_choose?: boolean;
  notice?: string; // a refused pick: the CLI's sentence
}

/** The host's Screen section for this Deck. A host that is off lists no rows. */
export const screens = callable<[ref: string], ScreensResult>("screens");
/** Pick a row by id; the answer is the rows read back. */
export const pickScreen = callable<[ref: string, rowId: string], ScreensResult>("pick_screen");

// ---- Steam / plugin business (only a Decky plugin can do these) ------------------------

export const runnerInfo = callable<[], RunnerInfo>("runner_info");
export const shortcutArt = callable<[], ShortcutArt>("shortcut_art");

// ---- This device's own host, through `punktfunk-host ctl steam` -------------------------

/** One source of the host's library (`ROM Manager`) and how many titles it can sync. */
export interface LocalSource {
  id: string;
  name: string;
  games: number;
}

/** One title the host's library can launch: no launcher, no `steam:*`. `art` names the kinds the
 *  host has: `portrait`, `hero`, `logo`, `header`. */
export interface LocalEntry {
  id: string;
  title: string;
  source: string;
  platform?: string | null;
  art: string[];
}

/** `GET /api/v1/steam/entries` as `ctl steam entries --json` prints it. */
export interface LocalEntriesResult {
  ok: boolean;
  error?: string; // "host-unavailable" | "host-error"
  steam_owns_desk?: boolean;
  sources?: LocalSource[];
  entries?: LocalEntry[];
}

/** The map the host keeps of what was synced: library id → 32-bit app id, and every other entry
 *  the plugin made, so the host's library hides them. */
export interface SteamMap {
  version: 1;
  entries: Record<string, number>;
  own: number[];
}

/** This device's `punktfunk-host`; "" when there is none. */
export const hostBin = callable<[], { path: string }>("host_bin");
export const localEntries = callable<[], LocalEntriesResult>("local_entries");
/** One image of a title, base64, `type` `png` | `jpg` | `gif` | `webp`. */
export const localArt = callable<
  [gameId: string, kind: string],
  { ok: boolean; data?: string; type?: string; error?: string }
>("local_art");
export const localMap = callable<[steamMap: SteamMap], { ok: boolean; error?: string }>(
  "local_map",
);

/**
 * A Steam game's own artwork, for the hidden shortcut that streams it: base64 images keyed like
 * `ShortcutArt`, each with a `<key>_type` of `jpg` | `png`, and the icon as bytes. Any piece
 * Steam's cache and the store CDN both lack is absent.
 */
export interface GameArt {
  ok: boolean;
  error?: string;
  grid?: string;
  grid_type?: string;
  gridwide?: string;
  gridwide_type?: string;
  hero?: string;
  hero_type?: string;
  logo?: string;
  logo_type?: string;
  /** The icon's bytes (`jpg` from Steam's cache or CDN, `png` for the Punktfunk fallback). */
  icon?: string;
  icon_type?: string;
  /** A ready file for SetShortcutIcon — only set for the PNG fallback. */
  icon_path?: string;
}
export const gameArt = callable<[appid: number, iconHash: string], GameArt>("game_art");
/** Write a converted PNG icon for a shortcut; returns the path SetShortcutIcon wants. */
export const saveIcon = callable<
  [appid: number, pngBase64: string],
  { ok: boolean; path?: string; error?: string }
>("save_icon");
// Install the Steam Input layout (native touchscreen `ts_n` + gamepad passthrough) and point our
// shortcut(s) at it, so the Deck touchscreen reaches the client as native touch with no manual
// controller setup. Best-effort + idempotent; keyed by the shortcut NAME (the two fixed
// shortcuts share one name, so one call covers both; a per-game shortcut calls under its own).
export const applyControllerConfig = callable<
  [name: string],
  { ok: boolean; applied?: string[]; errors?: string[]; accounts?: number; error?: string; detail?: string }
>("apply_controller_config");
export const killStream = callable<[], { ok: boolean }>("kill_stream");
// Whether the streaming client's control socket accepts a connection (a stream/console client
// is up) — one of two signals behind the QAM panel's Streaming section (panel/model.ts).
export const streamRunning = callable<[], { running: boolean }>("stream_running");
// Press a HOST system button on the running stream: "guide" | "qam". The raw Steam/QAM
// presses stay on the Deck by default (the client's Controllers settings), so this — and
// holding Select — is how the host's own menus are reached.
export const hostAction = callable<[action: string], { ok: boolean; error?: string }>(
  "host_action",
);
// End a title this device launched on the host (`punktfunk end-game`). `ok` when it is gone;
// `outcome` is `ended`, `not_running`, `unsupported`, `expired` or `failed`.
export const endGame = callable<[ref: string, gameId: string], CliResult & Said>("end_game");
export const checkUpdate = callable<[force: boolean], UpdateInfo>("check_update");
// Move this Deck to the other release channel. The backend moves a flatpak client to that
// channel's branch and names the channel's plugin build, for Decky's install RPC. `error` is
// "fetch-failed" (offline), "switch-failed" (the flatpak step) or "update-channel-unknown".
export const switchChannel = callable<
  [channel: "latest" | "canary"],
  { ok: boolean; version?: string; artifact?: string; hash?: string; error?: string }
>("switch_channel");
// Update the client by whichever route its install supports: `flatpak update` in its scope for
// the flatpak, `punktfunk-client --apply-update` (the packaged root helper) for a one-tap-capable
// native install. Everything else comes back `ok: false, error: "manual"` with `command` — the
// line to run by hand. A package-manager run can take minutes; the backend allows 15.
export const updateClient = callable<
  [],
  {
    ok: boolean;
    updated: boolean;
    staged?: boolean; // installed, but a reboot activates it (rpm-ostree)
    error?: string;
    detail?: string;
    command?: string; // set with error "manual"
  }
>("update_client");
