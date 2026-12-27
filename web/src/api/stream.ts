// A host event stream that comes back. Kept free of React so it can be tested on its own.

/** How long to wait before opening a stream again: 1 s, doubling with each failure in a row, to 30 s. */
export const reopenDelay = (failures: number): number =>
	Math.min(1_000 * 2 ** failures, 30_000);

/**
 * Opens `url` as an `EventSource` and keeps it open until the returned function is called.
 *
 * The browser reconnects a dropped stream by itself and resumes it at its cursor, but closes it for
 * good on any answer other than 200. The console's server answers 502 while the host is down, so a
 * closed stream is replaced by a new one, which has no cursor: the host replays its whole ring.
 *
 * `wire` adds the caller's listeners to each `EventSource`.
 */
export function openStream(
	url: string,
	wire: (source: EventSource) => void,
): () => void {
	let failures = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;
	let source: EventSource;
	const open = () => {
		const es = new EventSource(url);
		source = es;
		es.addEventListener("open", () => {
			failures = 0;
		});
		es.addEventListener("error", () => {
			// CONNECTING: the browser is already retrying.
			if (es.readyState !== EventSource.CLOSED) return;
			es.close();
			timer = setTimeout(open, reopenDelay(failures));
			failures += 1;
		});
		wire(es);
	};
	open();
	return () => {
		clearTimeout(timer);
		source.close();
	};
}
