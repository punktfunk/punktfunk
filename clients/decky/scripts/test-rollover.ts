// Replays the `match` and `rollover` cases of clients/shared/advert-vectors.json through
// advertMatchesSaved: when a saved host and an advert are one machine, before and after the host's
// pin moves to ML-DSA-87. Run by `pnpm test`.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import type { DiscoveredHost, SavedHost } from "../src/backend.ts";
import { advertMatchesSaved } from "../src/hosts/model.ts";

interface Side {
  fp: string;
  pq?: string; // the `match` cases predate the field
  addr: string;
  port: number;
}
interface Case {
  name: string;
  saved: Side;
  advert: Side;
  same: boolean;
}

const file = new URL("../../shared/advert-vectors.json", import.meta.url);
const vectors = JSON.parse(readFileSync(file, "utf8")) as { match: Case[]; rollover: Case[] };
assert.ok(vectors.match.length > 0 && vectors.rollover.length > 0, "empty vector lists");

// No `saved_id` and no record id: the CLI's own match is absent, so the fingerprints decide.
const saved = (s: Side): SavedHost => ({
  id: null,
  name: "Desk",
  addr: s.addr,
  port: s.port,
  fp_hex: s.fp,
  pq_pin: s.pq ?? "",
  paired: false,
  mac: [],
  os: "",
  last_used: null,
  clipboard_sync: false,
  online: null,
});
const advert = (a: Side): DiscoveredHost => ({
  name: "Desk",
  addr: a.addr,
  port: a.port,
  fp: a.fp,
  pq: a.pq ?? "",
  pair: "",
  id: "",
  mgmt: 0,
  os: "",
  saved: false,
  paired: false,
});

for (const c of [...vectors.match, ...vectors.rollover]) {
  assert.equal(advertMatchesSaved(advert(c.advert), saved(c.saved)), c.same, c.name);
}

// An older CLI sends neither field: the rule reads them as empty.
const bare = (s: Side): [DiscoveredHost, SavedHost] => {
  const [a, h] = [advert(s), saved(s)];
  delete a.pq;
  delete h.pq_pin;
  return [a, h];
};
assert.ok(advertMatchesSaved(...bare({ fp: "ab12", addr: "10.0.0.2", port: 9777 })));

// The CLI's own match still decides first, whatever the pins say.
const rolled = vectors.rollover[0]!;
const named = { ...advert(rolled.advert), saved_id: "other" };
assert.equal(advertMatchesSaved(named, { ...saved(rolled.saved), id: "mine" }), false);
assert.equal(advertMatchesSaved({ ...named, saved_id: "mine" }, { ...saved(rolled.saved), id: "mine" }), true);

// A host only ever joined through an invite is met by no advert, its own pin included.
const joined = { ...saved({ fp: "pq:e1", pq: "e1", addr: "", port: 9777 }) };
assert.equal(advertMatchesSaved(advert({ fp: "ab12", pq: "e1", addr: "10.0.0.2", port: 9777 }), joined), false);

console.log(`test-rollover: ok (${vectors.match.length + vectors.rollover.length} vector cases)`);
