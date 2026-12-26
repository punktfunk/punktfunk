/// <reference types="vite/client" />

import { type QueryClient, useQuery } from "@tanstack/react-query";
import {
	createRootRouteWithContext,
	HeadContent,
	Outlet,
	Scripts,
	useRouterState,
} from "@tanstack/react-router";
import "@fontsource-variable/geist";
import { AnimationProvider } from "@unom/ui/animation";
import { Toaster } from "@unom/ui/toast";
import { MotionConfig } from "motion/react";
import { type CSSProperties, Suspense, useEffect, useState } from "react";
import { uiConfigQuery } from "@/api/uiConfig";
import { AppShell, PersonShell } from "@/components/app-shell";
import { DialogsProvider } from "@/components/dialogs";
import { ANIMATION_THEME } from "@/components/stagger";
import { currentAppearance } from "@/lib/appearanceRequest";
import { consoleCsp } from "@/lib/csp";
import { adoptStoredLocale, useLocale } from "@/lib/i18n";
import { currentPersonMode } from "@/lib/personRequest";
import { currentUiConfig } from "@/lib/uiConfigRequest";
import { InviteFlow } from "@/sections/Devices/InviteFlow";
import { AccessPrompt } from "@/sections/PluginAccess";
import appCss from "@/styles.css?url";

export interface RouterContext {
	queryClient: QueryClient;
}

export const Route = createRootRouteWithContext<RouterContext>()({
	head: () => ({
		meta: [
			{ charSet: "utf-8" },
			{ name: "viewport", content: "width=device-width, initial-scale=1" },
			{ name: "color-scheme", content: "dark light" },
			{ name: "theme-color", content: "#6c5bf3" },
			{ name: "apple-mobile-web-app-capable", content: "yes" },
			{ name: "apple-mobile-web-app-title", content: "Punktfunk" },
			{ title: "Punktfunk" },
		],
		links: [
			{ rel: "stylesheet", href: appCss },
			{ rel: "icon", type: "image/svg+xml", href: "/favicon.svg" },
			{ rel: "apple-touch-icon", href: "/apple-touch-icon.png" },
			// Installable on a phone — this console is used from a couch as often as from a desk,
			// and a home-screen launcher beats retyping a LAN IP. Standalone display, no service
			// worker: an offline shell for a console whose every screen is live host state would
			// only ever show stale numbers convincingly.
			{ rel: "manifest", href: "/manifest.webmanifest" },
		],
	}),
	// Replaces the gate's policy on every rendered page, at any status, with this render's nonce.
	headers: ({ ssr }) => ({ "Content-Security-Policy": consoleCsp(ssr?.nonce) }),
	// The desktop's theme, in the cache before the page renders. Without an answer the page renders in
	// the console's own palette and the browser's poll follows up.
	loader: async ({ context }) => {
		await context.queryClient
			.query({
				...uiConfigQuery,
				queryFn: currentUiConfig,
				retry: false,
				staleTime: "static",
			})
			.catch(() => undefined);
	},
	component: RootComponent,
});

/** Switches to the persisted/browser locale when it mounts; the root places it (see there). */
function AdoptLocale() {
	useEffect(() => {
		adoptStoredLocale();
	}, []);
	return null;
}

function RootComponent() {
	// `lang` must track the locale the page is actually rendered in — it is what tells a screen
	// reader which pronunciation to use. `adoptStoredLocale` also sets it on the live document;
	// this keeps SSR honest.
	const locale = useLocale();
	// The login screen and a person's closed page render bare (no sidebar); everything else gets
	// a shell: the person's in their own console, else the operator's. Read once per page load,
	// so signing out keeps the person's frame until the closed page replaces it.
	const isBare = useRouterState({
		select: (s) =>
			s.location.pathname === "/login" || s.location.pathname === "/closed",
	});
	const [person] = useState(currentPersonMode);
	// Follow the desktop's own theme, and let the operator override it
	// (design/web-console-overhaul.md §7).
	//
	// Two attributes, because two kinds of source exist: `data-accent` re-tints the brand from
	// one colour, `data-omarchy` additionally repaints every surface out of the theme's own
	// background/foreground pair. A desktop that publishes only an accent — GNOME over the XDG
	// portal, Windows' DWM — switches on the first and leaves the console's surfaces alone.
	//
	// The expansion lives in CSS rather than here on purpose: `color-mix()` does it natively, in
	// one place, for both modes at once — and it is the only way `.dark`'s own values get
	// overridden without this component knowing which of them each mode uses.
	const { data: uiConfig } = useQuery(uiConfigQuery);
	const theme = uiConfig?.theme ?? null;
	// The operator's own pick outranks the desktop. Read isomorphically, so the server render
	// already carries it and there is no flash to correct after hydration.
	const appearance = currentAppearance();
	const accent =
		appearance.accent !== "system"
			? appearance.accent
			: (theme?.accent ?? null);
	const mode =
		appearance.mode !== "system" ? appearance.mode : (theme?.mode ?? "dark");
	// Surfaces need the full pair; a theme carrying only an accent must not switch them on.
	//
	// And they are dropped outright when the operator overrides the MODE: Omarchy publishes one
	// palette, for its own light or dark theme, so painting a dark theme's surfaces under a
	// forced light mode would leave the page dark while the semantic colours go light. Following
	// the desktop is all-or-nothing; the accent still carries over.
	const modeOverridden =
		appearance.mode !== "system" && appearance.mode !== theme?.mode;
	// An accent the operator CHOSE outranks the desktop's whole palette, not just its own
	// accent: picking a colour and watching the page stay the desktop's is the thing this
	// setting is for. A followed accent leaves the desktop's surfaces alone.
	const accentChosen = appearance.accent !== "system";
	const surfaces =
		!modeOverridden && theme?.background && theme.foreground ? theme : null;
	const vars: Record<string, string> = {};
	if (accent) vars["--pf-accent"] = accent;
	if (surfaces) {
		vars["--pf-bg"] = surfaces.background as string;
		vars["--pf-fg"] = surfaces.foreground as string;
	}
	return (
		<html
			lang={locale}
			className={mode === "light" ? undefined : "dark"}
			data-accent={accent ? (accentChosen ? "custom" : "") : undefined}
			data-omarchy={surfaces ? "" : undefined}
			style={Object.keys(vars).length > 0 ? (vars as CSSProperties) : undefined}
		>
			<head>
				<HeadContent />
			</head>
			<body className="min-h-screen">
				{/* Motion defaults to `reducedMotion: "never"`, so every card, nav item and button
				    animates at full strength even for someone whose OS asks for less. "user" honours
				    the OS setting. */}
				<MotionConfig reducedMotion="user">
					{/* Every page's Section staggers cards that arrive with late data (stagger.tsx). */}
					<AnimationProvider theme={ANIMATION_THEME}>
						{/* The console's own confirm/prompt, in place of the browser's grey boxes. Mounted
						    at the root because the navigation guard on a library entry's page asks for one
						    while LEAVING that page — see components/dialogs.tsx. */}
						<DialogsProvider>
							{isBare ? (
								<Outlet />
							) : person ? (
								<PersonShell>
									<Outlet />
									<AccessPrompt />
								</PersonShell>
							) : (
								<AppShell>
									<InviteFlow>
										<Outlet />
									</InviteFlow>
									<AccessPrompt />
								</AppShell>
							)}
						</DialogsProvider>
						{/* The page hydrates in its own boundary after the shell; switching before it does
						    rebuilds it, as its text no longer matches the server's. Boundaries hydrate in
						    order, so this one's effect runs once the page has (lib/i18n.ts). */}
						<Suspense fallback={null}>
							<AdoptLocale />
						</Suspense>
					</AnimationProvider>
				</MotionConfig>
				{/* Sonner toaster (lazy client-side) — success feedback for auto-saved settings. */}
				<Toaster />
				<Scripts />
			</body>
		</html>
	);
}
