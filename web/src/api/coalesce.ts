// A burst of one kind of host event is one refetch chain, not one per event. Kept free of React
// and the event stream so it can be tested on its own.

const windows = new WeakMap<object, Map<string, { again: boolean }>>();

/**
 * Run `run` now, then again once at the end of `ms` if it was asked for in between. A call after
 * the window closes starts a new one, even when `run` threw: the window's end is armed first.
 * Windows are per `scope` and `id`, so one cache's burst never holds another's.
 */
export function coalesce(
	scope: object,
	id: string,
	run: () => void,
	ms: number,
): void {
	const open = windows.get(scope) ?? new Map<string, { again: boolean }>();
	windows.set(scope, open);
	const window = open.get(id);
	if (window) {
		window.again = true;
		return;
	}
	const mine = { again: false };
	open.set(id, mine);
	setTimeout(() => {
		open.delete(id);
		if (mine.again) coalesce(scope, id, run, ms);
	}, ms);
	run();
}
