import Section from "@unom/ui/section";
import { AnimatePresence, motion } from "motion/react";
import type { FC, ReactNode } from "react";
import { QueryState } from "@/components/query-state";
import {
	ROW,
	ROW_EXIT,
	ROW_GAP,
	Stagger,
	staggerProps,
} from "@/components/stagger";
import { Card, CardContent } from "@/components/ui/card";
import { m } from "@/paraglide/messages";
import type { PairedListView } from "./pairedRows";

/**
 * The Devices LAYOUT — one list: what is waiting first, then the open invites, then what is
 * paired. Pairing and inviting open a sheet from the header. The live page (`index.tsx`) and the stories fill the same slots.
 */
export const DevicesView: FC<{
	/** Pair a device, Invite a friend, and the ⋯ that unpairs everything. */
	actions: ReactNode;
	/** Under the actions: why one of them is off. */
	actionsNote?: ReactNode;
	/** Knocks, an armed PIN, a Moonlight client waiting for its PIN. */
	waiting: ReactNode[];
	/** The open friend invites, each with the devices that ask to join through it. */
	invites?: ReactNode[];
	paired: ReactNode[];
	pairedState: Omit<PairedListView, "rows"> & { refetch?: () => void };
}> = ({ actions, actionsNote, waiting, invites = [], paired, pairedState }) => (
	<Section maxWidth={false}>
		<div className="flex flex-col gap-card">
			<motion.div
				variants={ROW}
				className="flex flex-wrap items-center justify-between gap-3"
			>
				<h1 className="text-2xl font-semibold">{m.pairing_title()}</h1>
				<div className="flex flex-wrap items-center gap-1">{actions}</div>
				{actionsNote && (
					<p className="basis-full text-sm text-muted-foreground sm:text-right">
						{actionsNote}
					</p>
				)}
			</motion.div>
			<Card>
				<CardContent className="space-y-5">
					<AnimatePresence>
						{waiting.length > 0 && (
							<motion.div key="waiting" variants={ROW} exit={ROW_EXIT}>
								<Group label={m.pairing_pending_title()}>
									<motion.ul {...staggerProps(ROW_GAP)} className="divide-y">
										<AnimatePresence>{waiting}</AnimatePresence>
									</motion.ul>
								</Group>
							</motion.div>
						)}
					</AnimatePresence>
					<AnimatePresence>
						{invites.length > 0 && (
							<motion.div key="invites" variants={ROW} exit={ROW_EXIT}>
								<Group label={m.invite_open_title()}>
									<motion.ul {...staggerProps(ROW_GAP)} className="divide-y">
										<AnimatePresence>{invites}</AnimatePresence>
									</motion.ul>
								</Group>
							</motion.div>
						)}
					</AnimatePresence>
					<Group label={m.pairing_native_devices()}>
						<QueryState isLoading={pairedState.loading} error={null}>
							<ListError
								error={pairedState.nativeError}
								refetch={pairedState.refetch}
							/>
							{/* Keyed branches, so the last device unpaired leaves before the empty line comes. */}
							<AnimatePresence mode="wait">
								{pairedState.empty ? (
									<motion.p
										key="empty"
										variants={ROW}
										exit={ROW_EXIT}
										className="py-2 text-sm text-muted-foreground"
									>
										{m.pairing_native_empty()}
									</motion.p>
								) : (
									paired.length > 0 && (
										<Stagger key="list" gap={ROW_GAP} exit={ROW_EXIT}>
											<motion.div
												variants={ROW}
												className="mt-3 hidden gap-x-4 border-b pb-2 text-xs font-medium text-muted-foreground md:grid md:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)_minmax(0,1.3fr)_minmax(0,0.6fr)_auto]"
											>
												<span>{m.devices_col_device()}</span>
												<span>{m.devices_col_access()}</span>
												<span>{m.devices_col_display()}</span>
												<span />
												<span className="w-9" />
											</motion.div>
											<motion.ul
												{...staggerProps(ROW_GAP)}
												className="divide-y"
											>
												<AnimatePresence>{paired}</AnimatePresence>
											</motion.ul>
										</Stagger>
									)
								)}
							</AnimatePresence>
							<ListError
								error={pairedState.moonlightError}
								refetch={pairedState.refetch}
							/>
						</QueryState>
					</Group>
				</CardContent>
			</Card>
		</div>
	</Section>
);

/** A failing list's error and Retry, where its rows would sit. */
const ListError: FC<{ error: unknown; refetch?: () => void }> = ({
	error,
	refetch,
}) =>
	error ? (
		<motion.div variants={ROW} className="mt-3">
			<QueryState isLoading={false} error={error} refetch={refetch}>
				{null}
			</QueryState>
		</motion.div>
	) : null;

const Group: FC<{ label: string; children: ReactNode }> = ({
	label,
	children,
}) => (
	<section>
		<h2 className="text-xs font-medium text-muted-foreground">{label}</h2>
		{children}
	</section>
);
