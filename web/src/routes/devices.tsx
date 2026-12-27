import { createFileRoute } from "@tanstack/react-router";
import { SectionDevices } from "@/sections/Devices";

/**
 * `pair` opens the Pair sheet: Home's idle card and the command palette link here with it.
 * `invite` opens the invite sheet: the tray opens `/devices?invite`, whose bare flag reads as "".
 */
export const Route = createFileRoute("/devices")({
	validateSearch: (
		s: Record<string, unknown>,
	): { pair?: true; invite?: true } => ({
		...(s.pair === true && { pair: true }),
		...((s.invite === true || s.invite === "") && { invite: true }),
	}),
	component: SectionDevices,
});
