import { AnimatePresence } from "motion/react";
import type { FC } from "react";
import { useGetHostInfo, useListCompositors } from "@/api/gen/host/host";
import { QueryState } from "@/components/query-state";
import { Stagger } from "@/components/stagger";
import { useLocale } from "@/lib/i18n";
import { HostSettings } from "@/sections/HostSettings";
import { AudioWiringSection } from "./AudioWiring";
import { ConflictsCard } from "./ConflictsCard";
import { HostStrip } from "./Strip";
import { UpdateCard, updateNeedsCard, useUpdate } from "./UpdateCard";

/**
 * Host (design/web-console-structure-2026-10.md §5.6): one page — a strip that says who this host
 * is, then the settings groups. A competing server is the amber line on top; the update card
 * unfolds only when the strip's line is not enough (`updateNeedsCard`).
 */
export const SectionHost: FC = () => {
	useLocale();
	const host = useGetHostInfo();
	const compositors = useListCompositors();
	const update = useUpdate();
	return (
		<HostSettings
			top={
				<>
					<ConflictsCard />
					<QueryState
						isLoading={host.isLoading}
						error={host.error}
						refetch={host.refetch}
					>
						{/* Mounts once the host answers, after the page animated: it brings its own. */}
						{host.data && (
							<Stagger>
								<HostStrip
									host={host.data}
									compositors={compositors.data}
									update={update}
									audio={<AudioWiringSection />}
								/>
							</Stagger>
						)}
					</QueryState>
					<AnimatePresence>
						{updateNeedsCard(update) && <UpdateCard key="update" {...update} />}
					</AnimatePresence>
				</>
			}
		/>
	);
};
