// Drives onThisDevice and queryShortcutAlive against fake overviews: a shortcut of this device,
// one Steam lists from the account's other device, and one on both. Steam itself is not here:
// which rows Steam really gives a shortcut is only seen on two handhelds. Run by `pnpm test`.
import assert from "node:assert/strict";
import type { SteamAppOverviewLike } from "../src/steam/client.ts";
import { onThisDevice, queryShortcutAlive } from "../src/steam/readiness.ts";

const HERE = "deck";

/** An overview with one row per client id, whose locality test reads `this` as Steam's does. */
function overview(appid: number, clients?: string[]): SteamAppOverviewLike {
  return {
    appid,
    per_client_data: clients?.map((clientid) => ({ clientid })),
    local: HERE,
    BIsPerClientDataLocal(this: { local: string }, client: { clientid: string }) {
      return client.clientid === this.local;
    },
  } as SteamAppOverviewLike;
}

const cases: [string, SteamAppOverviewLike, boolean][] = [
  ["no client rows", overview(1), true],
  ["empty client rows", overview(2, []), true],
  ["this device only", overview(3, [HERE]), true],
  ["another device only", overview(4, ["air"]), false],
  ["both devices", overview(5, ["air", HERE]), true],
  ["rows Steam cannot tell apart", { appid: 6, per_client_data: [{ clientid: "air" }] }, true],
];

const apps = new Map(cases.map(([, app]) => [app.appid as number, app]));
Object.assign(globalThis, {
  appStore: { GetAppOverviewByAppID: (appId: number) => apps.get(appId) ?? null },
});

for (const [name, app, here] of cases) {
  assert.equal(onThisDevice(app), here, name);
  assert.equal(queryShortcutAlive(app.appid as number), here, `alive: ${name}`);
}
assert.equal(queryShortcutAlive(99), false, "an absent shortcut");

console.log(`readiness: ${cases.length} overviews ok`);
