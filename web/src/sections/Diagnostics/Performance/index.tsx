import { QueryClientProvider, useQueryClient } from "@tanstack/react-query";
import { getRouteApi } from "@tanstack/react-router";
import { type FC, type ReactNode, useEffect, useRef, useState } from "react";
import { useGetHostInfo } from "@/api/gen/host/host";
import { useListProfiles } from "@/api/gen/profiles/profiles";
import { otherSeats, seatClient } from "@/api/seat";
import { QueryState } from "@/components/query-state";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { CaptureControlSection } from "./CaptureControl";
import { DetailSection } from "./Detail";
import { LiveSection } from "./LiveCard";
import { RecordingsSection } from "./Recordings";
import { StatsView } from "./view";

// Performance = four independent, self-contained cards (control · live · recordings · detail), each
// owning its own queries + mutations in its own file. This container holds only the shared UI state
// — whose host is shown, and which recording is selected in both the table and the detail. The layout
// lives in StatsView so the live page and the Storybook story arrange the cards identically.
const route = getRouteApi("/diagnostics/performance");

/** The pick of the host the console's own calls reach. A profile id has no `-`. */
const OWN = "-own-";

/**
 * The page of the host whose recordings it shows: the console's own, or with `?seat` that seat's,
 * whose calls all go to the seat's host. A seat that doesn't run shows the console's own.
 */
export const SectionStats: FC = () => {
	useLocale();
	const root = useQueryClient();
	const navigate = route.useNavigate();
	const { recording, seat } = route.useSearch();
	const profiles = useListProfiles({ query: { retry: false } });
	const host = useGetHostInfo();
	const door = host.data?.door === true;
	const seats = otherSeats(profiles.data, host.data?.os, door);
	const on = seats.find((s) => s.id === seat);
	// Behind a door the console's own calls reach the owner's seat.
	const owner = door ? profiles.data?.find((p) => p.owner) : undefined;
	const pick = seats.length > 0 && (
		<Select
			value={on?.id ?? OWN}
			onValueChange={(v) =>
				navigate({ search: v === OWN ? {} : { seat: v }, replace: true })
			}
		>
			<SelectTrigger aria-label={m.logs_sources_label()} className="w-auto">
				<SelectValue />
			</SelectTrigger>
			<SelectContent>
				<SelectItem value={OWN}>
					{owner
						? m.logs_source_seat({ name: owner.display_name })
						: m.logs_source_host()}
				</SelectItem>
				{seats.map((s) => (
					<SelectItem key={s.id} value={s.id}>
						{m.logs_source_seat({ name: s.name })}
					</SelectItem>
				))}
			</SelectContent>
		</Select>
	);
	return (
		<QueryState
			isLoading={!!seat && (profiles.isPending || host.isPending)}
			error={null}
		>
			<QueryClientProvider
				key={on?.id ?? OWN}
				client={on ? seatClient(on.id, root) : root}
			>
				<HostStats
					pick={pick}
					recording={on || !seat ? recording : undefined}
				/>
			</QueryClientProvider>
		</QueryState>
	);
};

/** The page's cards. `recording` (a link from a session on Home) opens that one. */
const HostStats: FC<{ pick: ReactNode; recording?: string }> = ({
	pick,
	recording,
}) => {
	const [selectedId, setSelectedId] = useState<string | null>(
		recording ?? null,
	);
	useEffect(() => {
		if (recording) setSelectedId(recording);
	}, [recording]);
	// The detail card renders under the list: bring it into view, or a phone never sees it open.
	const detailRef = useRef<HTMLDivElement>(null);
	useEffect(() => {
		if (!selectedId) return;
		const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
		detailRef.current?.scrollIntoView({
			behavior: still ? "auto" : "smooth",
			block: "start",
		});
	}, [selectedId]);

	return (
		<StatsView
			pick={pick}
			control={<CaptureControlSection />}
			live={<LiveSection />}
			recordings={
				<RecordingsSection selectedId={selectedId} onSelect={setSelectedId} />
			}
			detail={
				selectedId ? (
					<div ref={detailRef} className="scroll-mt-20">
						<DetailSection
							id={selectedId}
							onClose={() => setSelectedId(null)}
						/>
					</div>
				) : null
			}
		/>
	);
};
