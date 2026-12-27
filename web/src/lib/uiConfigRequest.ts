// The deployment facts of `/_auth/ui-config`, read on either side of the render. Its own module for
// the reason appearanceRequest.ts gives: Storybook has no server entry to import.
import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeaders } from "@tanstack/react-start/server";
import { fetchUiConfig, type UiConfig } from "@/api/uiConfig";

/**
 * The longest a page waits for its theme: the host's own limit on its desktop's answer (`BUDGET`,
 * mgmt/theme.rs), plus the way there. Past it the page renders without one.
 */
const SEED_BUDGET_MS = 500;

/** Nitro's in-process fetch. `vite dev` runs no Nitro and has none. */
type InProcess = {
	$fetch?: (path: string, init: { headers: Headers }) => Promise<UiConfig>;
};

/**
 * Asks the route itself, in process, with the page request's own headers. The gate then runs for
 * the same visitor, so a person's console gets no theme here either.
 */
export async function seedUiConfig(headers: Headers): Promise<UiConfig> {
	const { $fetch } = globalThis as InProcess;
	if (!$fetch) throw new Error("no in-process server");
	let timer: ReturnType<typeof setTimeout> | undefined;
	const late = new Promise<never>((_, reject) => {
		timer = setTimeout(
			() => reject(new Error("ui-config took too long")),
			SEED_BUDGET_MS,
		);
	});
	return Promise.race([$fetch("/_auth/ui-config", { headers }), late]).finally(
		() => clearTimeout(timer),
	);
}

export const currentUiConfig = createIsomorphicFn()
	.server(() => seedUiConfig(getRequestHeaders()))
	.client(fetchUiConfig);
