// The Quick Access panel's decisions: which hosts stream on a press and which need access, what a
// row says about itself, when it shows its address and its ▾, which update row shows, what "Check
// for updates" reports, and when the Streaming section is up. Run by `pnpm test`.
import assert from "node:assert/strict";
import type { ScreenRow, UpdateInfo } from "../src/backend.ts";
import { type HostView, needsPair, splitByAccess } from "../src/hosts/model.ts";
import {
  actionSaid,
  endGameSaid,
  rowMenu,
  rowStatus,
  screenPress,
  sharedNames,
  streamIsUp,
  takeOverAsk,
} from "../src/panel/model.ts";
import { checkOutcome, updateBanner } from "../src/update/model.ts";

const host = (o: Partial<HostView>): HostView => ({
  name: "desk",
  addr: "192.168.1.20",
  port: 47989,
  fp: "ab".repeat(32),
  advertisedFp: "",
  advertisedPq: "",
  moved: false,
  paired: true,
  online: true,
  wakeable: false,
  saved: true,
  pairPolicy: "",
  os: "",
  ref: "id-desk",
  preset: null,
  pinnedPresets: [],
  lastUsed: null,
  ...o,
});

// The split: a pinned fingerprint streams, paired or not; no pin opens the trust sheet. List order
// survives inside each group.
const paired = host({ name: "a", ref: "a" });
const trusted = host({ name: "b", ref: "b", paired: false });
const found = host({ name: "c", ref: "c", fp: "", paired: false, saved: false, advertisedFp: "cd".repeat(32) });
const byAddress = host({ name: "d", ref: "d", fp: "", paired: false, online: false });
const views = [paired, found, trusted, byAddress];
const { ready, access } = splitByAccess(views);
assert.deepEqual(ready, [paired, trusted], "ready keeps pinned hosts in order");
assert.deepEqual(access, [found, byAddress], "access keeps pinless hosts in order");
for (const v of views) {
  assert.equal(access.includes(v), needsPair(v), `${v.name}: split agrees with needsPair`);
}
assert.deepEqual(splitByAccess([]), { ready: [], access: [] });

// Status: plain online says nothing extra; offline says whether the launch can wake it.
assert.equal(rowStatus(host({ online: true, wakeable: true })), "online");
assert.equal(rowStatus(host({ online: false, wakeable: true })), "offline-wakes");
assert.equal(rowStatus(host({ online: false, wakeable: false })), "offline");

// The address shows only on rows that share a name, across both groups.
const twins = [host({ name: "desk", ref: "1" }), host({ name: "desk", ref: "2", fp: "" }), host({ name: "tv", ref: "3" })];
assert.deepEqual([...sharedNames(twins)], ["desk"]);
assert.equal(sharedNames([host({ name: "desk" }), host({ name: "Desk" })]).size, 0, "names compare exactly");
assert.equal(sharedNames([]).size, 0);

// The ▾: pinned presets, two profiles and up, a power row, or a Screen row or note.
const none = { profiles: false, presets: false, power: false, screen: false };
assert.equal(rowMenu(0, 0, 0, 0), null);
assert.equal(rowMenu(0, 1, 0, 0), null, "a single profile is no choice");
assert.deepEqual(rowMenu(0, 2, 0, 0), { ...none, profiles: true });
assert.deepEqual(rowMenu(1, 1, 0, 0), { ...none, presets: true });
assert.deepEqual(rowMenu(2, 3, 0, 0), { ...none, profiles: true, presets: true });
assert.deepEqual(rowMenu(0, 1, 1, 0), { ...none, power: true }, "Wake alone opens the ▾");
assert.deepEqual(rowMenu(0, 1, 0, 1), { ...none, screen: true }, "a Screen row or note alone opens the ▾");
assert.deepEqual(rowMenu(1, 2, 3, 4), { profiles: true, presets: true, power: true, screen: true });

// A Screen row: the current one does nothing, a greyed one says why, even when it is current.
const screenRow = (o: Partial<ScreenRow>): ScreenRow => ({
  kind: "role",
  id: "only",
  label: null,
  detail: "",
  header: false,
  checked: false,
  pickable: true,
  in_use_by: null,
  off: false,
  ...o,
});
assert.equal(screenPress(screenRow({})), "pick");
assert.equal(screenPress(screenRow({ checked: true })), "current");
assert.equal(screenPress(screenRow({ kind: "monitor", pickable: false, in_use_by: "Deck" })), "greyed");
assert.equal(screenPress(screenRow({ checked: true, pickable: false })), "greyed", "the host decides");

// A host action is worded by the CLI's outcome id; only a client too old to send one has its own
// sentence shown, and a failure with no cause says it is unavailable.
assert.equal(actionSaid({ ok: true, outcome: "sent" }), "sent");
assert.equal(actionSaid({ ok: true, notice: "desk accepted it." }), "sent");
assert.equal(actionSaid({ ok: false, error: "unreachable", outcome: "failed", reason: "the host refused it (409)" }), "failed");
assert.equal(actionSaid({ ok: false, error: "unreachable", outcome: "failed" }), "unavailable");
assert.equal(actionSaid({ ok: false, error: "unreachable", notice: "Sleep failed — 409" }), "sentence");
assert.equal(actionSaid({ ok: false, error: "client-unavailable" }), "unavailable");
assert.equal(actionSaid(null), "unavailable");

// An end-game answer: each outcome id has its own words; no outcome falls back to the CLI's
// sentence, then to what the exit code says.
for (const outcome of ["ended", "not_running", "unsupported", "expired"] as const) {
  assert.equal(endGameSaid({ ok: outcome === "ended" || outcome === "not_running", outcome }), outcome);
}
assert.equal(endGameSaid({ ok: false, error: "2", outcome: "failed", reason: "the host refused the request (500)" }), "failed");
assert.equal(endGameSaid({ ok: false, error: "2", outcome: "failed" }), "refused", "a failure with no cause");
assert.equal(endGameSaid({ ok: false, error: "3", notice: "This device's access to the host has expired." }), "sentence");
assert.equal(endGameSaid({ ok: true }), "ended");
assert.equal(endGameSaid({ ok: false, error: "unresolved" }), "unresolved");
assert.equal(endGameSaid({ ok: false, error: "2" }), "refused");
assert.equal(endGameSaid(null), "unreachable");

// Streaming is up on either arm: the socket, or our shortcut still waking its host.
assert.equal(streamIsUp(false, false), false);
assert.equal(streamIsUp(true, false), true);
assert.equal(streamIsUp(false, true), true, "a launch still waking its host offers Stop");
assert.equal(streamIsUp(true, true), true);

// The take-over question: only for a profile the CLI's list says to ask about.
const listed = [
  { id: "kid", display_name: "Kid", owner: false, note: "In use by iPad", last_used: "Last used 12 min ago", take_over: "iPad is playing as Kid." },
  { id: "ben", display_name: "Ben", owner: false },
];
assert.equal(takeOverAsk(listed, "kid"), listed[0]);
assert.equal(takeOverAsk(listed, "ben"), null, "no string, no question");
assert.equal(takeOverAsk(listed, null), null, "nothing remembered");
assert.equal(takeOverAsk([], "kid"), null, "a list that has not answered");

const info = (o: Partial<UpdateInfo>): UpdateInfo => ({
  current: "0.30.0",
  latest: "0.31.0",
  artifact: "",
  hash: "",
  channel: "latest",
  update_available: false,
  client_update_available: false,
  client_current: "",
  client_latest: "",
  client_install: "",
  client_applier: "none",
  client_command: "",
  client_opt_in: "",
  client_channel: "",
  ...o,
});

// Every update row.
assert.equal(updateBanner(null), "none");
assert.equal(updateBanner(info({})), "none");
assert.equal(updateBanner(info({ client_update_available: true, client_applier: "none" })), "manual-client");
assert.equal(updateBanner(info({ client_update_available: true, client_applier: "flatpak" })), "client");
assert.equal(updateBanner(info({ client_update_available: true, client_applier: "helper" })), "client");
assert.equal(updateBanner(info({ update_available: true })), "plugin");
assert.equal(
  updateBanner(info({ update_available: true, client_update_available: true, client_applier: "none" })),
  "plugin",
  "a manual-only client never rides the button's promise",
);
assert.equal(
  updateBanner(info({ update_available: true, client_update_available: true, client_applier: "flatpak" })),
  "plugin-and-client",
);

// Every check outcome, and when the client needs a hand install.
const outcomes: [UpdateInfo | null, string, boolean][] = [
  [null, "unreachable", false],
  [info({ error: "fetch-failed" }), "unreachable", false],
  [info({ update_available: true }), "plugin", false],
  [info({ update_available: true, client_update_available: true, client_latest: "0.31.0", client_applier: "flatpak" }), "both", false],
  [info({ update_available: true, client_update_available: true, client_applier: "flatpak" }), "both-unknown", false],
  [info({ update_available: true, client_update_available: true, client_latest: "0.31.0" }), "both", true],
  [info({ client_update_available: true, client_latest: "0.31.0", client_applier: "helper" }), "client", false],
  [info({ client_update_available: true, client_applier: "flatpak" }), "client-unknown", false],
  [info({ client_update_available: true, client_latest: "0.31.0" }), "client", true],
  [info({ client_error: "client-outdated" }), "client-outdated", false],
  [info({ client_error: "fetch-failed" }), "client-check-failed", false],
  [info({ client_error: "no-origin", error: "update-channel-unknown" }), "client-check-failed", false],
  [info({ error: "update-channel-unknown" }), "dev-build", false],
  [info({}), "up-to-date", false],
];
for (const [res, kind, manual] of outcomes) {
  assert.deepEqual(checkOutcome(res), { kind, manual }, JSON.stringify(res));
}
// A failed client check never reads as up to date, whatever else the answer says.
for (const client_error of ["client-outdated", "client-unavailable", "no-origin", "fetch-failed"]) {
  assert.notEqual(checkOutcome(info({ client_error })).kind, "up-to-date", client_error);
}

console.log(`panel: split, rows, update rows and ${outcomes.length} check outcomes pass`);
