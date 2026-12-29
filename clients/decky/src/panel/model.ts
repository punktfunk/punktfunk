// What the Quick Access panel decides about its rows. Pure, so scripts/test-panel.ts runs it
// under plain node. Each function returns a kind; the sections turn kinds into words, which keeps
// every `t("…")` literal where the l10n test reads it. The host split lives beside `needsPair` in
// hosts/model.ts and the update rows beside the update predicates in update/model.ts.
import type { CliResult, HostProfile, Said, ScreenRow } from "../backend";
import type { HostView } from "../hosts/model";

export type RowStatus = "online" | "offline" | "offline-wakes";

/** Whether a host answers now. An offline host with a MAC is woken by a launch when the client's
 *  auto-wake is on. */
export function rowStatus(v: HostView): RowStatus {
  if (v.online) return "online";
  return v.wakeable ? "offline-wakes" : "offline";
}

/** The names two or more rows share. Those rows show their address; no other row does. */
export function sharedNames(views: HostView[]): Set<string> {
  const seen = new Set<string>();
  const shared = new Set<string>();
  for (const v of views) {
    (seen.has(v.name) ? shared : seen).add(v.name);
  }
  return shared;
}

/**
 * What a host row's ▾ menu lists, or null for a row without one. Profiles count from two: a host
 * with a single profile always streams as it. `power` counts Wake and the host's own actions;
 * `screen` counts the Screen rows and the note why none can be picked.
 */
export function rowMenu(
  presets: number,
  profiles: number,
  power: number,
  screen: number,
): { profiles: boolean; presets: boolean; power: boolean; screen: boolean } | null {
  const menu = { profiles: profiles >= 2, presets: presets > 0, power: power > 0, screen: screen > 0 };
  return menu.profiles || menu.presets || menu.power || menu.screen ? menu : null;
}

/** The profile `id` when a stream as it must ask first: the CLI sends `take_over` only then. */
export function takeOverAsk(profiles: HostProfile[], id: string | null | undefined): HostProfile | null {
  return profiles.find((p) => p.id === id && p.take_over) ?? null;
}

/**
 * What pressing a Screen row does: `pick` it, nothing for the `current` one, or say why it is
 * `greyed`, which wins over current when the host or a preset decides.
 */
export function screenPress(row: ScreenRow): "pick" | "current" | "greyed" {
  if (!row.pickable) return "greyed";
  return row.checked ? "current" : "pick";
}

/**
 * What a host action's answer says: it was `sent`, it `failed` with a cause, a client too old to
 * send an outcome id gave its own `sentence`, or there is nothing to say but `unavailable`.
 */
export function actionSaid(r: (CliResult & Said) | null): "sent" | "failed" | "sentence" | "unavailable" {
  if (r?.ok) return "sent";
  if (r?.outcome === "failed" && r.reason) return "failed";
  return r?.notice ? "sentence" : "unavailable";
}

/**
 * What an end-game answer says: an outcome of the CLI's own, a client too old to send one gave
 * its `sentence`, else the plugin has only that the app was `unreachable`, the game
 * `unresolved`, or the end `refused`. A `failed` outcome with no cause is `refused`.
 */
export type EndGameSaid =
  | "ended"
  | "not_running"
  | "unsupported"
  | "expired"
  | "failed"
  | "sentence"
  | "unreachable"
  | "unresolved"
  | "refused";

export function endGameSaid(r: (CliResult & Said) | null): EndGameSaid {
  if (r === null) return "unreachable";
  switch (r.outcome) {
    case "ended":
    case "not_running":
    case "unsupported":
    case "expired":
      return r.outcome;
    case "failed":
      return r.reason ? "failed" : "refused";
  }
  if (r.notice) return "sentence";
  if (r.ok) return "ended";
  return r.error === "unresolved" ? "unresolved" : "refused";
}

/**
 * Is a stream up? The control socket shows a running client; our running shortcut covers a
 * launch still waking its host or connecting, which has no socket yet and still needs Stop.
 */
export function streamIsUp(socket: boolean, shortcut: boolean): boolean {
  return socket || shortcut;
}
