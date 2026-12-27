import {
	createMemoryHistory,
	createRootRoute,
	createRoute,
	createRouter,
	RouterProvider,
} from "@tanstack/react-router";
import { type ReactNode, useMemo } from "react";
import { AppShell } from "@/components/app-shell";

// Storybook has no host. Without `EventSource` the shell opens no stream, so no story says it is away.
Object.assign(window, { EventSource: undefined });

/**
 * The real shell around `children`, on a throwaway router opened at `path`: the sidebar's links
 * resolve and the entry for `path` is the active one. Memoised like `Routed`, so a re-render
 * does not remount the page under it.
 */
export function InShell({
	path,
	children,
}: {
	path: string;
	children: ReactNode;
}) {
	const router = useMemo(() => {
		const root = createRootRoute({
			component: () => <AppShell>{children}</AppShell>,
		});
		// A splat, so every sidebar link resolves whatever it points at.
		const splat = createRoute({
			getParentRoute: () => root,
			path: "$",
			component: () => null,
		});
		return createRouter({
			routeTree: root.addChildren([splat]),
			history: createMemoryHistory({ initialEntries: [path] }),
		});
	}, [path, children]);
	// biome-ignore lint/suspicious/noExplicitAny: a throwaway router, not the app's typed tree
	return <RouterProvider router={router as any} />;
}
