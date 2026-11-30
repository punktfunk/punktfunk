import { Download } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useState } from "react";
import type { CatalogEntry } from "@/api/gen/model";
import { ROW } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
	Card,
	CardContent,
	CardDescription,
	CardHeader,
	CardTitle,
} from "@/components/ui/card";
import { m } from "@/paraglide/messages";
import { InstallDialog } from "@/sections/Store/InstallDialogs";

/**
 * Catalogued plugins a source section can add, as buttons. Installing confirms through the
 * Store's own dialog: one installer, one trust decision, the same warning for an entry from an
 * operator-added catalog. The catalog answers after its card is up: the rail fades in as one.
 */
export const AddSourceRail: FC<{
	entries: CatalogEntry[];
	busy: boolean;
	onInstall: (entry: CatalogEntry) => void;
}> = ({ entries, busy, onInstall }) => {
	const [confirming, setConfirming] = useState<CatalogEntry | null>(null);
	if (entries.length === 0) return null;
	return (
		<motion.div
			variants={ROW}
			className="space-y-2 border-t pt-4 first:border-t-0 first:pt-0"
		>
			<p className="text-sm font-medium">{m.library_add_source()}</p>
			<div className="flex flex-wrap gap-2">
				{entries.map((entry) => (
					<Button
						key={entry.pkg}
						size="sm"
						variant="outline"
						disabled={busy}
						title={entry.description}
						onClick={() => setConfirming(entry)}
					>
						<Download className="size-4" />
						{entry.title}
						{/* Tri-state: no probe for this platform is "unknown", never "not installed". */}
						{entry.detected === true && (
							<Badge variant="secondary">{m.library_source_detected()}</Badge>
						)}
					</Button>
				))}
			</div>
			<InstallDialog
				entry={confirming}
				onCancel={() => setConfirming(null)}
				isPending={busy}
				onConfirm={(entry) => {
					setConfirming(null);
					onInstall(entry);
				}}
			/>
		</motion.div>
	);
};

/**
 * One row of a Sources section: an optional leading control, the name over up to two muted
 * lines, then the row's actions. Each line truncates, so a long name or path never widens the
 * row. `children` is what the row opens below itself.
 */
export const SourceItem: FC<{
	lead?: ReactNode;
	title: ReactNode;
	meta?: ReactNode;
	detail?: ReactNode;
	/** The full text of a truncated line, on hover. */
	hint?: string;
	actions?: ReactNode;
	children?: ReactNode;
}> = ({ lead, title, meta, detail, hint, actions, children }) => (
	<motion.div variants={ROW} className="py-3">
		<div className="flex items-center gap-3">
			{lead}
			<div className="min-w-0 flex-1" title={hint}>
				<div className="truncate font-medium">{title}</div>
				{meta && (
					<div className="truncate text-xs text-muted-foreground">{meta}</div>
				)}
				{detail && (
					<div className="truncate text-xs text-muted-foreground">{detail}</div>
				)}
			</div>
			{actions && (
				<div className="flex shrink-0 items-center gap-1">{actions}</div>
			)}
		</div>
		{children}
	</motion.div>
);

/** One card of the Sources tab: its title, what it is for, then its rows. */
export const SourceGroup: FC<{
	icon: ReactNode;
	title: string;
	description?: string;
	children: ReactNode;
}> = ({ icon, title, description, children }) => (
	<Card>
		<CardHeader className="pb-3">
			<CardTitle className="flex items-center gap-2">
				{icon}
				{title}
			</CardTitle>
			{description && (
				<CardDescription className="max-w-prose">{description}</CardDescription>
			)}
		</CardHeader>
		<CardContent>{children}</CardContent>
	</Card>
);
