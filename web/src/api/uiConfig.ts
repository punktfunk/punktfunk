// Where plugin UIs live, from the server that knows.
//
// Plugin UIs are served from a DIFFERENT ORIGIN than the console: same scheme and host, its own
// port. The console has to build iframe and new-tab URLs against that origin, and the port has to
// come from the server — only it knows whether the listener bound.
import { queryOptions, useQuery } from "@tanstack/react-query";
import { useHydrated } from "@tanstack/react-router";
import type { UiConfig } from "../../server/routes/_auth/ui-config.get";

export type { UiConfig };

export async function fetchUiConfig(): Promise<UiConfig> {
	const r = await fetch("/_auth/ui-config", { credentials: "same-origin" });
	if (!r.ok) throw new Error(`ui-config ${r.status}`);
	return (await r.json()) as UiConfig;
}

/**
 * Deployment facts the console cannot infer. The root route's loader fills this query during the
 * server render, so the desktop's theme is in the first paint.
 *
 * Polled: the ports cannot change without a server restart (which reloads the page), but the
 * THEME on the same payload follows the desktop, e.g. whenever the user runs `omarchy-theme-set`.
 * Polling and not pushing because the console's SSE stream is a proxy of the HOST's, and the
 * host's event kinds (`HOST_EVENT_KINDS`) include no theme change.
 *
 * The interval does not run while the tab is in the background (TanStack's default), and the
 * refetch on window focus means switching theme and looking at the console is already enough. A
 * tick costs the server one small file read and, with no Omarchy theme, one request to the host.
 */
export const uiConfigQuery = queryOptions({
	queryKey: ["ui-config"],
	queryFn: fetchUiConfig,
	refetchInterval: 2_000,
	retry: 2,
});

/**
 * The same facts for a page. `data` is `undefined` in the server render and through hydration:
 * pages join these facts with `window.location`, which the server does not have.
 */
export const useUiConfig = () => {
	const { data } = useQuery(uiConfigQuery);
	return { data: useHydrated() ? data : undefined };
};

/**
 * The origin serving plugin UIs, or `null` when there is none and the console must say so rather
 * than render a frame.
 *
 * Built from the CURRENT location's scheme and hostname, so it follows whatever address the
 * operator actually browsed to — an IP, an mDNS name, a hostname — and only the port differs. That
 * is the name the operator's certificate exception and the listener's `frame-ancestors` match.
 */
export function pluginOriginFrom(
	config: UiConfig | undefined,
): string | null | undefined {
	if (!config) return undefined; // still loading — render neither frame nor error
	if (config.pluginUi === "same-origin") return ""; // vite dev: relative URLs, one origin
	if (config.pluginUi === "origin" && config.pluginPort) {
		return `${window.location.protocol}//${window.location.hostname}:${config.pluginPort}`;
	}
	return null; // unavailable — the listener did not bind
}
