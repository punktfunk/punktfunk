// The host's event stream, wired to React Query's cache.
//
// The host publishes every lifecycle transition on `GET /api/v1/events` as SSE — client
// connect/disconnect, session and stream start/end, pairing decisions, display create/release,
// library/store/plugin changes, update availability, host start/stop.
//
// This subscribes once for the whole app and invalidates exactly the queries an event affects.
// It does NOT carry data into the cache: the REST snapshots stay the source of truth, and an event
// only says "this is stale now". That keeps the wire format additive-only (a kind we don't know
// costs us nothing) and means a missed event degrades to whatever polling a page has.
//
// Transport notes:
//   - Same-origin, so the sealed session cookie rides along and the BFF injects the mgmt bearer;
//     no auth work here. `EventSource` reconnects on its own and replays with `Last-Event-ID`,
//     which h3's proxy forwards, so a dropped connection resumes from the host's ring. While the
//     host is down the BFF answers 502, and `openStream` opens a new connection once it is back.
//   - The host sends a keep-alive comment every 15 s; the Bun entry's idle timeout is set above
//     that (nitro-entry/bun-https.mjs) so we don't sever our own stream.
//   - An `event: dropped` frame means we fell off the ring and must resync — invalidate everything.
//   - A connection with no cursor replays the host's whole ring (that is what fills the activity
//     feed on a page load), then `event: live`. Only a knock after that marker toasts: a replayed
//     one is history the pending list already shows, or a device paired an hour ago.
import { type QueryClient, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { useEffect, useSyncExternalStore } from "react";
import { getListPairedClientsQueryKey } from "@/api/gen/clients/clients";
import { getGetDiagnosticsQueryKey } from "@/api/gen/diagnostics/diagnostics";
import { getGetDisplayStateQueryKey } from "@/api/gen/display/display";
import { getGetEmulatorsQueryKey } from "@/api/gen/emulators/emulators";
import {
	getGetHostSettingsQueryKey,
	getGetStatusQueryKey,
} from "@/api/gen/host/host";
import { getListInvitesQueryKey } from "@/api/gen/invites/invites";
import {
	getGetDownloadsQueryKey,
	getGetLibraryPageQueryKey,
	getGetLibraryQueryKey,
	getListLibraryScannersQueryKey,
} from "@/api/gen/library/library";
import {
	getListNativeClientsQueryKey,
	getListPendingDevicesQueryKey,
} from "@/api/gen/native/native";
import { getGetPairingStatusQueryKey } from "@/api/gen/pairing/pairing";
import { getGetPluginAccessQueryKey } from "@/api/gen/plugin-access/plugin-access";
import { getListPluginsQueryKey } from "@/api/gen/plugins/plugins";
import { getGetRecentSessionsQueryKey } from "@/api/gen/session/session";
import {
	getGetPluginCatalogQueryKey,
	getGetPluginRuntimeQueryKey,
	getListInstalledPluginsQueryKey,
} from "@/api/gen/store/store";
import { getGetUpdateStatusQueryKey } from "@/api/gen/update/update";
import { boostPluginPolling } from "@/api/plugins";
import { seatClientIfAny } from "@/api/seat";
import { HOST_EVENT_KINDS, type HostEventKind } from "@/lib/event-kinds";
import { m } from "@/paraglide/messages";
import { type ActivityEntry, mergeActivity } from "./activity-ring";
import { coalesce } from "./coalesce";
import { linkOpen, linkSettled, linkShut, linkUnused } from "./host-link";
import { openStream } from "./stream";

export type { ActivityEntry } from "./activity-ring";

const STATUS = [getGetStatusQueryKey()];
const PACKAGES = [
	getListPluginsQueryKey(),
	getGetPluginCatalogQueryKey(),
	getListInstalledPluginsQueryKey(),
	getGetPluginRuntimeQueryKey(),
];

/**
 * Snapshots each kind invalidates, keyed by the generated union so a kind the host adds fails the
 * typecheck until it is listed here. `host.started` names none: `resyncAll` covers it.
 */
const INVALIDATES = {
	// Anything that changes what the host is doing right now moves the dashboard's status.
	"client.connected": STATUS,
	"client.disconnected": STATUS,
	"session.started": STATUS,
	// Plus the summary card: a session that just ended is the one it exists to show.
	"session.ended": [...STATUS, getGetRecentSessionsQueryKey()],
	"stream.started": STATUS,
	"stream.stopped": STATUS,
	"game.launching": STATUS,
	"game.running": STATUS,
	"game.window": [],
	"game.exited": STATUS,
	// A knock (and a denial clearing one) changes the pending list the operator waits on.
	"pairing.pending": [
		...STATUS,
		getGetPairingStatusQueryKey(),
		getListPendingDevicesQueryKey(),
	],
	"pairing.denied": [
		...STATUS,
		getGetPairingStatusQueryKey(),
		getListPendingDevicesQueryKey(),
	],
	// A completed pairing also adds a device to whichever plane's list is on screen, and to the
	// friend invite it came through.
	"pairing.completed": [
		...STATUS,
		getGetPairingStatusQueryKey(),
		getListPairedClientsQueryKey(),
		getListNativeClientsQueryKey(),
		getListInvitesQueryKey(),
	],
	"access.granted": [getListNativeClientsQueryKey()],
	"access.changed": [getListNativeClientsQueryKey()],
	"access.expired": [getListNativeClientsQueryKey()],
	"access.refused": [],
	"invite.knock": [getListInvitesQueryKey()],
	// The live list, and the policy card's "in effect" values derived from the same state.
	"display.created": [...STATUS, getGetDisplayStateQueryKey()],
	"display.released": [...STATUS, getGetDisplayStateQueryKey()],
	// Each bare key prefixes its parameterised queries; the pages have a key of their own.
	// The source list counts entries per provider, so it moves with the library.
	"library.changed": [
		getGetLibraryQueryKey(),
		getGetLibraryPageQueryKey(),
		getListLibraryScannersQueryKey(),
	],
	"emulators.changed": [getGetEmulatorsQueryKey()],
	// A download that starts, stops or ends moves the list and the title's install state.
	"downloads.changed": [
		getGetDownloadsQueryKey(),
		getGetLibraryQueryKey(),
		getGetLibraryPageQueryKey(),
	],
	"update.available": [getGetUpdateStatusQueryKey()],
	"update.applied": [getGetUpdateStatusQueryKey()],
	// Registration and folder-access changes move plugin views; a new pending request can add a
	// source line, so the source list moves too.
	"plugins.changed": [
		...PACKAGES,
		getGetPluginAccessQueryKey(),
		getListLibraryScannersQueryKey(),
	],
	"store.changed": PACKAGES,
	// A restart-class change also moves the restart-pending check on Home. A new invite server
	// ends the open invites.
	"settings.changed": [
		getGetHostSettingsQueryKey(),
		getGetDiagnosticsQueryKey(),
		getListInvitesQueryKey(),
	],
	"action.invoked": [],
	"host.started": [],
	"host.stopping": [],
	"host.sleeping": [],
} satisfies Record<HostEventKind, readonly (readonly unknown[])[]>;

/** How long a burst of events for one key folds into a single trailing refetch. */
const COALESCE_MS = 250;

/**
 * Mark one key's data wrong and refetch it.
 *
 * `refetchType: "all"` rather than the default `"active"`: an event says the HOST changed, so every
 * cached copy is wrong, whether or not a mounted component happens to be observing it right now.
 * The default only refetches queries with a live observer and leaves the rest marked stale but
 * unfetched.
 *
 * The first event refetches at once. Others for the same key inside `COALESCE_MS` (a plugin's
 * sync raises several in a row) fold into one more refetch when the window ends, since each
 * invalidation restarts a library page chain.
 */
function invalidate(qc: QueryClient, queryKey: readonly unknown[]): void {
	coalesce(
		qc,
		JSON.stringify(queryKey),
		() => void qc.invalidateQueries({ queryKey, refetchType: "all" }),
		COALESCE_MS,
	);
}

/**
 * Invalidate every query — used on `dropped` (we fell off the ring) and on `host.started`.
 * Resolves once every refetch ended, well or not.
 */
function resyncAll(qc: QueryClient): Promise<void> {
	return qc.invalidateQueries({ refetchType: "all" });
}

// ---------------------------------------------------------------------------------------------
// The activity log.
//
// The same frames that drive invalidation are also, in themselves, the answer to "what has this
// host been doing?" Nothing else records this: the REST snapshots describe the present, and the
// host's own log is a developer artifact, not a narrative. So keep a small in-memory ring
// alongside the cache work.
//
// Deliberately NOT persisted and deliberately bounded: it is a live tail for someone watching, not
// an audit trail, and a page load starts fresh from whatever the ring replays.
// ---------------------------------------------------------------------------------------------

let activity: ActivityEntry[] = [];
const activityListeners = new Set<() => void>();

/**
 * True once this page load's replay has been applied, or its deadline passed. Before that the
 * feed is not empty, it is unknown — so a card rendered from it waits instead of mounting empty
 * and filling a moment later. Mounted together with its rows, the card animates the same way on
 * every path (reload, navigation, a slow status query).
 */
let activityReady = false;

/** Fold frames into the ring and notify once — or not at all when none of them was new. */
function commitActivity(batch: ActivityEntry[]): void {
	const next = mergeActivity(activity, batch);
	if (next === activity) return;
	activity = next;
	for (const l of activityListeners) l();
}

/** The activity tail, newest first. Re-renders as frames arrive. */
export function useActivity(): ActivityEntry[] {
	return useSyncExternalStore(
		(cb) => {
			activityListeners.add(cb);
			return () => activityListeners.delete(cb);
		},
		() => activity,
		// The server has no stream, so SSR renders an empty feed and hydrates into the live one.
		() => EMPTY_ACTIVITY,
	);
}

const EMPTY_ACTIVITY: ActivityEntry[] = [];

/** Whether the feed holds what it is going to hold yet — see `activityReady`. */
export function useActivityReady(): boolean {
	return useSyncExternalStore(
		(cb) => {
			activityListeners.add(cb);
			return () => activityListeners.delete(cb);
		},
		() => activityReady,
		() => false,
	);
}

// ---------------------------------------------------------------------------------------------
// The connection is a module-level singleton, refcounted, NOT a per-component resource.
//
// The subscription is app-lifetime, but the component that asks for it is not: its effect can be
// cleaned up and run again (StrictMode does so in development). Tied to that effect, each cycle
// would reconnect and replay the ring.
//
// So: `useHostEvents` takes a reference and only the LAST `release` closes the socket, after a
// short grace period, so a remount inside that window re-attaches to the live stream instead of
// reconnecting.
// ---------------------------------------------------------------------------------------------
/** Ends the open stream; null while there is none. */
let detach: (() => void) | null = null;
let refs = 0;
let closeTimer: ReturnType<typeof setTimeout> | null = null;
/** The client to invalidate against — one per page load, re-pointed if React hands us a new one. */
let client: QueryClient | null = null;

/** How long the stream survives with no subscribers, so a hydration blip doesn't reconnect. */
const CLOSE_GRACE_MS = 10_000;

/** False until the host's `live` marker: frames before it are ring replay, not news. */
let live = false;

// A connection replays the host's whole ring before `live`. Handled frame by frame, each one would
// render the feed and invalidate its queries, so a reload would refetch /library once per
// `library.changed` in the ring. The replay is held instead and applied ONCE: one render, each
// query invalidated once.
let replayed: ActivityEntry[] = [];
const replayedKeys = new Map<string, readonly unknown[]>();
let replayedResync = false;
let replayedBoost = false;
/** Seats whose events were replayed: their caches are as stale as the box's. */
const replayedSeats = new Set<string>();
let replayTimer: ReturnType<typeof setTimeout> | null = null;

/** An older host sends no `live` marker: past this, apply what arrived rather than hold it. */
const REPLAY_DEADLINE_MS = 3_000;

function startReplay(): void {
	linkOpen();
	live = false;
	replayed = [];
	replayedKeys.clear();
	replayedSeats.clear();
	replayedResync = false;
	replayedBoost = false;
	if (replayTimer) clearTimeout(replayTimer);
	replayTimer = setTimeout(finishReplay, REPLAY_DEADLINE_MS);
}

/** On a door, the seat whose host raised the frame's event; the box's own frames name none. */
function seatOf(ev: Event): string | null {
	try {
		const seat = (JSON.parse((ev as MessageEvent).data) as { seat?: unknown })
			.seat;
		return typeof seat === "string" ? seat : null;
	} catch {
		return null;
	}
}

/** Note what a replayed frame WOULD have done, deduplicated, instead of doing it now. */
function holdReplayed(
	kind: HostEventKind,
	entry: ActivityEntry | null,
	seat: string | null,
): void {
	if (entry) replayed.push(entry);
	if (seat) replayedSeats.add(seat);
	for (const key of INVALIDATES[kind])
		replayedKeys.set(JSON.stringify(key), key);
	if (kind === "plugins.changed" || kind === "store.changed")
		replayedBoost = true;
	if (kind === "host.started") replayedResync = true;
}

/** Apply the held replay in one pass and go live. Safe to call twice: the second has nothing. */
function finishReplay(): void {
	if (replayTimer) {
		clearTimeout(replayTimer);
		replayTimer = null;
	}
	live = true;
	commitActivity(replayed);
	replayed = [];
	if (!activityReady) {
		activityReady = true;
		for (const l of activityListeners) l();
	}
	let resync: Promise<void> | undefined;
	if (client) {
		// A restart in the replay makes every snapshot stale; the individual keys are a subset.
		if (replayedResync) resync = resyncAll(client);
		else for (const key of replayedKeys.values()) invalidate(client, key);
		if (replayedBoost) boostPluginPolling();
	}
	// A seat's cache is a few pages' worth: one refetch of all of it is the cheap answer.
	for (const seat of replayedSeats) seatClientIfAny(seat)?.invalidateQueries();
	// Not before: until its refetch lands, a card holds the error it got while the host was down.
	void Promise.resolve(resync).then(linkSettled);
	replayedKeys.clear();
	replayedSeats.clear();
	replayedResync = false;
	replayedBoost = false;
}

function attach(): void {
	if (detach) return;
	linkShut();
	// A stream that never opens still settles the feed, so the card is not held back forever.
	if (!replayTimer) replayTimer = setTimeout(finishReplay, REPLAY_DEADLINE_MS);
	detach = openStream("/api/v1/events", listen);
}

function listen(source: EventSource): void {
	// Every (re)connect replays first; `open` fires before any frame, on auto-reconnect too. A new
	// connection replays entries the feed already holds, which `mergeActivity` drops by `seq`.
	source.addEventListener("open", startReplay);
	source.addEventListener("error", linkShut);
	source.addEventListener("live", finishReplay);
	// Every kind the generated union names, so the feed records each one the host publishes.
	for (const kind of HOST_EVENT_KINDS) {
		source.addEventListener(kind, (ev) => {
			const entry = parseEntry(kind, ev);
			const seat = seatOf(ev);
			if (!live) {
				holdReplayed(kind, entry, seat);
				return;
			}
			// Record it first: the feed should show an event even for a kind we invalidate nothing for.
			if (entry) commitActivity([entry]);
			// A device that waits needs someone to act on it, whatever page they are on. Replayed
			// knocks never reach here: they are history the Devices page already shows. A friend's
			// device needs no toast: the list this event refetches opens the request dialog.
			if (kind === "pairing.pending") announceKnock(entry);
			if (!client) return;
			// The installed set changed — but the runner is probably still restarting, so keep
			// checking for a while rather than trusting this one refetch (see boostPluginPolling).
			if (kind === "plugins.changed" || kind === "store.changed")
				boostPluginPolling();
			for (const key of INVALIDATES[kind]) invalidate(client, key);
			// A seat's event moved that seat's pages too, wherever the console reached them.
			const seatClient = seat ? seatClientIfAny(seat) : undefined;
			if (seatClient)
				for (const key of INVALIDATES[kind]) invalidate(seatClient, key);
			// `host.started` names no keys — the host is NEW, so everything we hold predates it.
			if (kind === "host.started") resyncAll(client);
		});
	}
	// We fell off the host's ring — every snapshot we hold may be wrong.
	source.addEventListener("dropped", () => {
		if (client) resyncAll(client);
	});
}

/**
 * Parse one SSE frame into an activity entry, or null for a malformed one — dropped, never thrown.
 * Parsing and recording are separate because a replayed frame is held, not recorded, until `live`.
 */
function parseEntry(kind: string, ev: Event): ActivityEntry | null {
	const raw = (ev as MessageEvent<string>).data;
	if (typeof raw !== "string") return null;
	try {
		const data = JSON.parse(raw) as Record<string, unknown>;
		const seq = typeof data.seq === "number" ? data.seq : Number.NaN;
		const ts = typeof data.ts_ms === "number" ? data.ts_ms : Number.NaN;
		if (!Number.isFinite(seq) || !Number.isFinite(ts)) return null;
		return { seq, ts_ms: ts, kind, data };
	} catch {
		// A frame we cannot parse is not worth breaking the stream over.
		return null;
	}
}

/**
 * Tell the operator a device is knocking, wherever they are in the console.
 *
 * Only Home and the Devices page show a waiting request, so without this nothing says one has
 * arrived on any other page.
 *
 * The action is a plain navigation rather than a router push: this module is not a component and
 * has no router to reach. It costs a page load, on a button someone pressed on purpose.
 */
function announceKnock(entry: ActivityEntry | null): void {
	const device = entry?.data.device as { name?: unknown } | undefined;
	const name = typeof device?.name === "string" ? device.name : null;
	toast.info(m.pairing_knock_title(), {
		description: name ? m.pairing_knock_desc({ name }) : undefined,
		action: {
			label: m.pairing_knock_action(),
			onClick: () => window.location.assign("/devices"),
		},
	});
}

function release(): void {
	refs -= 1;
	if (refs > 0) return;
	if (closeTimer) clearTimeout(closeTimer);
	closeTimer = setTimeout(() => {
		closeTimer = null;
		if (refs > 0) return; // someone re-subscribed inside the grace window
		detach?.();
		detach = null;
		linkUnused();
	}, CLOSE_GRACE_MS);
}

/**
 * Subscribe to the host's event stream. Safe to call from more than one component and safe on the
 * server (`EventSource` is browser-only, so this is a no-op during SSR).
 */
export function useHostEvents(): void {
	const qc = useQueryClient();
	useEffect(() => {
		if (typeof window === "undefined" || typeof EventSource === "undefined")
			return;
		client = qc;
		refs += 1;
		if (closeTimer) {
			clearTimeout(closeTimer);
			closeTimer = null;
		}
		attach();
		return release;
	}, [qc]);
}
