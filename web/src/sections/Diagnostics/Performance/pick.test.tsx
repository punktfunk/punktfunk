// Whose recordings the page shows: `?seat` sends every call to that seat's host, and a seat that
// doesn't run leaves the page on the console's own.
import { expect, test } from "bun:test";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
	createMemoryHistory,
	createRootRoute,
	createRoute,
	createRouter,
	RouterProvider,
} from "@tanstack/react-router";
import { renderToReadableStream } from "react-dom/server";
import { getGetHostInfoQueryKey } from "@/api/gen/host/host";
import { getListProfilesQueryKey } from "@/api/gen/profiles/profiles";
import { getStatsRecordingsListQueryKey } from "@/api/gen/stats/stats";
import { seatClient } from "@/api/seat";
import { DialogsProvider } from "@/components/dialogs";
import { baseLocale, overwriteGetLocale } from "@/paraglide/runtime";
import { SectionStats } from "./index";

overwriteGetLocale(() => baseLocale);

const recording = (id: string, codec: string) => ({
	id,
	client: "417075f54a8b",
	started_unix_ms: 1,
	duration_ms: 1000,
	kind: "native",
	width: 1280,
	height: 800,
	fps: 60,
	codec,
	sample_count: 1,
});

const page = async (search: string, state: string) => {
	const root = new QueryClient();
	root.setQueryData(getGetHostInfoQueryKey(), { os: "linux", door: true });
	root.setQueryData(getListProfilesQueryKey(), [
		{ id: "own", display_name: "Anna", owner: true, seat: { state: "ready" } },
		{
			id: `kid-${state}`,
			display_name: "Kid",
			seat: { state, kind: "desktop" },
		},
	]);
	const list = getStatsRecordingsListQueryKey();
	root.setQueryData(list, [recording("box", "box-codec")]);
	seatClient(`kid-${state}`, root).setQueryData(list, [
		recording("kid", "kid-codec"),
	]);
	const rootRoute = createRootRoute();
	const router = createRouter({
		routeTree: rootRoute.addChildren([
			createRoute({
				getParentRoute: () => rootRoute,
				path: "/diagnostics/performance",
				validateSearch: (s: Record<string, unknown>) => s as { seat?: string },
				component: () => (
					<DialogsProvider>
						<SectionStats />
					</DialogsProvider>
				),
			}),
		]),
		history: createMemoryHistory({
			initialEntries: [`/diagnostics/performance${search}`],
		}),
	});
	await router.load();
	const stream = await renderToReadableStream(
		<QueryClientProvider client={root}>
			{/* biome-ignore lint/suspicious/noExplicitAny: the app registers its own route tree. */}
			<RouterProvider router={router as any} />
		</QueryClientProvider>,
	);
	await stream.allReady;
	return new Response(stream).text();
};

test("the page shows the recordings of the seat its address names, while that seat runs", async () => {
	const own = await page("", "ready");
	expect(own).toContain("box-codec");
	expect(own).not.toContain("kid-codec");
	expect(own).toContain('aria-label="Sources"');
	const kid = await page("?seat=kid-ready", "ready");
	expect(kid).toContain("kid-codec");
	expect(kid).not.toContain("box-codec");
	const down = await page("?seat=kid-stopped", "stopped");
	expect(down).toContain("box-codec");
	expect(down).not.toContain('aria-label="Sources"');
});
