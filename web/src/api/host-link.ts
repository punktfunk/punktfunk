// Whether the console reaches the host, told by the event stream: `events.ts` reports what the
// stream does here, and the shell and every card read it.
import { useSyncExternalStore } from "react";

/**
 * - `waiting`: the stream is not open yet, or it is and the cards still fetch what the outage broke.
 *   A page load and a quick restart pass through here, so nothing says the host is gone.
 * - `down`: the stream has been shut for `DOWN_AFTER_MS`.
 * - `up`: everything else, which includes a page that opens no stream: a person's own console.
 */
export type HostLink = "up" | "waiting" | "down";

/** Longer than a page load, and than the 3 s Chrome waits before it retries a dropped stream. */
export const DOWN_AFTER_MS = 4_000;

let link: HostLink = "up";
/** Runs while the stream is shut and the link is not `down` yet. */
let downTimer: ReturnType<typeof setTimeout> | null = null;
const listeners = new Set<() => void>();

function set(next: HostLink): void {
	if (next === link) return;
	link = next;
	for (const l of listeners) l();
}

function stopTimer(): void {
	if (downTimer) clearTimeout(downTimer);
	downTimer = null;
}

/** The stream is opening, or it dropped. Each failed attempt says so again and changes nothing. */
export function linkShut(): void {
	if (downTimer || link === "down") return;
	set("waiting");
	downTimer = setTimeout(() => {
		downTimer = null;
		set("down");
	}, DOWN_AFTER_MS);
}

/** The stream is open. The cards still show what failed while it was not. */
export function linkOpen(): void {
	stopTimer();
	set("waiting");
}

/** The cards are fetched again. Ignored when the stream shut in the meantime. */
export function linkSettled(): void {
	if (link === "waiting" && !downTimer) set("up");
}

/** No page listens to the stream any more. */
export function linkUnused(): void {
	stopTimer();
	set("up");
}

export const hostLink = (): HostLink => link;

export function useHostLink(): HostLink {
	return useSyncExternalStore(
		(cb) => {
			listeners.add(cb);
			return () => listeners.delete(cb);
		},
		hostLink,
		() => "up",
	);
}
