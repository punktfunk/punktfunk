import { createFileRoute } from "@tanstack/react-router";
import { SectionStats } from "@/sections/Diagnostics/Performance";

/**
 * `recording` opens that recording's detail, `seat` shows the recordings of that profile's seat:
 * Home's Recent sessions link here with them.
 */
export const Route = createFileRoute("/diagnostics/performance")({
	validateSearch: (
		s: Record<string, unknown>,
	): { recording?: string; seat?: string } => ({
		...(typeof s.recording === "string" && { recording: s.recording }),
		...(typeof s.seat === "string" && { seat: s.seat }),
	}),
	component: SectionStats,
});
