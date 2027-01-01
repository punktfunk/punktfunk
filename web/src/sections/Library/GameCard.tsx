import { Link } from "@tanstack/react-router";
import {
	Eye,
	EyeOff,
	ShieldCheck,
	ShieldX,
	Trash2,
	UserRound,
} from "lucide-react";
import { type FC, memo, useId, useState } from "react";
import type { Download } from "@/api/gen/model/download";
import type { OperatorGameEntry } from "@/api/gen/model/operatorGameEntry";
import { useWhose, type Whose } from "@/api/seat";
import { LauncherIcon } from "@/components/launcher-icon";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { isOperatorOwned } from "./helpers";
import { InstallBadge } from "./Install";
import { streamSummary } from "./overrides";

export interface GameCardProps {
	game: OperatorGameEntry;
	/**
	 * Absent in a profile's view, but on a game only that profile has. Every handler takes the
	 * game, so the grid hands all its cards one function each and a memoised card holds still.
	 */
	onDelete?: (game: OperatorGameEntry) => void;
	deleting: boolean;
	/** Hide this title from every play surface, or bring it back; in a profile's view, for it. */
	onToggleHidden: (game: OperatorGameEntry) => void;
	/** This card's hide/un-hide is in flight — only this one disables. */
	hiding: boolean;
	/** Allow a title past the profile's age limit, or stop; on titles the limit is about. */
	onToggleAllowed?: (game: OperatorGameEntry) => void;
	allowing?: boolean;
	/** A source's display name by id (`useSourceNames`). */
	nameOf?: (id: string) => string | undefined;
	/** The title's download, while it has one. */
	download?: Download;
	/** Selection mode: a click checks or unchecks the title instead of opening its page. */
	selecting?: boolean;
	selected?: boolean;
	onSelect?: (game: OperatorGameEntry) => void;
	/** The profile whose view this is, by name: its hide and its own stream settings are marked. */
	who?: string;
}

/**
 * **Hide for Anna** (to Anna herself, **Hide for me**), or the owner's library's **Hide from your
 * devices**, and the way back.
 */
export const hideLabel = (hidden: boolean, who: Whose | null): string =>
	who
		? hidden
			? who.show
			: who.hide
		: hidden
			? m.library_unhide_action()
			: m.library_hide_action();

/**
 * What the profile's age limit does to a title: **Held back**, or **Allowed**. Nothing for a title
 * within the limit.
 */
export const AgeBadge: FC<{
	game: OperatorGameEntry;
	className?: string;
}> = ({ game, className }) =>
	game.age_limit ? (
		<Badge
			variant="secondary"
			className={className}
			title={game.age_ratings?.join(", ") || m.library_age_none()}
		>
			{game.age_limit === "held"
				? m.library_age_held()
				: m.library_age_allowed()}
		</Badge>
	) : null;

/**
 * The launcher accounts a title belongs to, where not every account has it, and that its own
 * account hides it. The title says whether the profile in view leaves the game out.
 */
export const AccountBadge: FC<{
	game: OperatorGameEntry;
	className?: string;
}> = ({ game, className }) => {
	const names = game.accounts?.join(", ");
	const note =
		names &&
		(game.by_account === "other"
			? m.library_account_left_out({ names })
			: m.library_account_of({ names }));
	return (
		<>
			{note && (
				<Badge
					variant="outline"
					className={cn("max-w-full min-w-0", className)}
					title={note}
				>
					<span className="sr-only">{note}</span>
					<span className="truncate" aria-hidden>
						{names}
					</span>
				</Badge>
			)}
			{game.by_account === "hidden" && (
				<Badge variant="secondary" className={className}>
					{m.library_account_hidden()}
				</Badge>
			)}
		</>
	);
};

/** **Allow for Anna**, and the way back, on a title her age limit is about. */
export const AllowButton: FC<{
	game: OperatorGameEntry;
	who: string | undefined;
	onToggle: ((game: OperatorGameEntry) => void) | undefined;
	busy: boolean | undefined;
	/** The label beside the icon, as the entry page has it. */
	labelled?: boolean;
	variant?: "secondary" | "ghost" | "outline";
	className?: string;
}> = ({ game, who, onToggle, busy, labelled, variant, className }) => {
	if (!game.age_limit || !who || !onToggle) return null;
	const held = game.age_limit === "held";
	const label = held
		? m.library_age_allow({ name: who })
		: m.library_age_disallow({ name: who });
	const Icon = held ? ShieldCheck : ShieldX;
	return (
		<Button
			variant={variant ?? "secondary"}
			size={labelled ? "sm" : "icon"}
			className={className}
			{...(labelled ? {} : { "aria-label": label, title: label })}
			disabled={busy === true}
			onClick={() => onToggle(game)}
		>
			<Icon className={labelled ? "size-4" : "size-3.5"} />
			{labelled && label}
		</Button>
	);
};

/**
 * A value that is a profile's own: the brand colour and a person. `mark` says whose, to a pointer
 * and a screen reader: before a value (**Only for Anna**), or instead of a `short` label that
 * says the same (**Hidden** for **Hidden for Anna**). A long label ends in an ellipsis.
 */
export const OwnBadge: FC<{
	label: string;
	mark?: string;
	short?: boolean;
	className?: string;
}> = ({ label, mark, short, className }) => (
	<Badge className={cn("max-w-full min-w-0 gap-1", className)} title={mark}>
		<UserRound className="size-3 shrink-0" aria-hidden />
		{mark && <span className="sr-only">{mark}</span>}
		<span className="truncate" aria-hidden={(short && !!mark) || undefined}>
			{label}
		</span>
	</Badge>
);

/** The checkbox over a card or row in selection mode; the whole surface takes the click. */
export const SelectCover: FC<{
	title: string;
	selected: boolean;
	onSelect: () => void;
	className?: string;
}> = ({ title, selected, onSelect, className }) => {
	const id = useId();
	return (
		<label
			htmlFor={id}
			className={cn(
				"absolute inset-0 z-20 flex cursor-pointer rounded-[inherit]",
				selected && "ring-2 ring-primary ring-inset",
				className,
			)}
		>
			<Checkbox
				id={id}
				checked={selected}
				onCheckedChange={onSelect}
				aria-label={title}
				className="bg-background"
			/>
		</label>
	);
};

/**
 * A poster that opens the entry's page. The cover prefers the 2:3 portrait; on a load error it
 * falls back to the wide header, then to the icon, else the title. Only what a cover cannot say
 * sits on it: a console's platform, Hidden, the host's stream settings, and the install mark;
 * the source is the entry page's. Hide and delete appear on hover, on a pointer that can hover;
 * a phone manages a title on its page. In selection mode the card is one checkbox. In a
 * profile's view its hide and its own stream settings carry its mark, and a game only it has is
 * marked so and deletes rather than hides. Memoised: a download's poll redraws only the card
 * whose download moved.
 */
export const GameCard = memo(function GameCard({
	game,
	onDelete,
	deleting,
	onToggleHidden,
	hiding,
	onToggleAllowed,
	allowing,
	download,
	selecting,
	selected = false,
	onSelect,
	who,
}: GameCardProps) {
	const whose = useWhose(who);
	// Every store can be hidden: the titles most worth hiding are the ones the operator cannot
	// edit. The host keys the setting by entry id and never needs to own the entry.
	const hidden = game.hidden === true;
	const held = game.age_limit === "held";
	const dimmed = hidden || held;
	const faded = dimmed || !!game.by_account;
	// Only the operator's own entries delete; the host refuses a provider-synced one (409).
	const isCustom = isOperatorOwned(game);
	const [failed, setFailed] = useState<Record<string, boolean>>({});
	const src = [game.art.portrait, game.art.header].find(
		(u): u is string => !!u && !failed[u],
	);
	const emulated = game.platform && game.platform.toUpperCase() !== "PC";
	const stream = streamSummary(game.overrides);
	const ownStream = who !== undefined && game.profile?.overrides === true;
	const own = who !== undefined && game.own === true;
	const small = "px-1.5 text-[10px] [&>svg]:size-2.5";
	return (
		<Card className="group relative overflow-hidden">
			<Link
				to="/library/$gameId"
				params={{ gameId: game.id }}
				className="block rounded-[inherit] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<div className="relative aspect-[2/3] bg-muted">
					{/* Only the artwork dims: the badges over it say why, at full contrast. */}
					{src ? (
						<img
							src={src}
							alt={game.title}
							loading="lazy"
							decoding="async"
							className={cn("size-full object-cover", faded && "opacity-30")}
							onError={() => setFailed((prev) => ({ ...prev, [src]: true }))}
						/>
					) : game.icon ? (
						<div
							className={cn(
								"flex size-full items-center justify-center p-6 text-muted-foreground",
								faded && "opacity-30",
							)}
						>
							<div className="w-full max-w-16 [&>svg]:size-full">
								<LauncherIcon icon={game.icon} />
							</div>
						</div>
					) : (
						<div
							className={cn(
								"flex size-full items-center justify-center p-3 text-center text-sm font-medium text-muted-foreground",
								faded && "opacity-30",
							)}
						>
							{game.title}
						</div>
					)}
					{/* Inset on both sides, so a long badge ends in its ellipsis inside the card. A held
					    title's two buttons always show: its badges keep clear of them. */}
					<div
						className={cn(
							"absolute top-1.5 right-1.5 left-1.5 flex flex-wrap gap-1",
							held && "right-18",
						)}
					>
						{own && <OwnBadge label={whose?.own ?? ""} className={small} />}
						{emulated && (
							<Badge
								variant="outline"
								className="bg-background/80 px-1.5 text-[10px] backdrop-blur"
							>
								{game.platform}
							</Badge>
						)}
						{hidden &&
							(whose ? (
								<OwnBadge
									label={m.library_hidden_badge()}
									mark={whose.hidden}
									short
									className={small}
								/>
							) : (
								<Badge
									variant="secondary"
									className="bg-background/90 px-1.5 text-[10px] backdrop-blur"
								>
									{m.library_hidden_badge()}
								</Badge>
							))}
						<AgeBadge
							game={game}
							className="bg-background/90 px-1.5 text-[10px] backdrop-blur"
						/>
						<AccountBadge
							game={game}
							className="bg-background/90 px-1.5 text-[10px] backdrop-blur"
						/>
						{stream &&
							(ownStream ? (
								<OwnBadge
									label={stream}
									mark={whose?.own ?? ""}
									className={small}
								/>
							) : (
								<Badge
									variant="secondary"
									className="max-w-full min-w-0 bg-background/90 px-1.5 text-[10px] backdrop-blur"
									title={stream}
								>
									{/* A flex box draws no ellipsis; its text's own box does. */}
									<span className="truncate">{stream}</span>
								</Badge>
							))}
					</div>
					<div className="absolute bottom-1.5 left-1.5">
						<InstallBadge
							{...(game.install ? { install: game.install } : {})}
							{...(download ? { download } : {})}
						/>
					</div>
				</div>
				<div className="px-2.5 py-2">
					<p
						className="line-clamp-2 text-sm leading-snug font-medium"
						title={game.title}
					>
						{game.title}
					</p>
					{game.release_year != null && (
						<p className="text-xs text-muted-foreground">{game.release_year}</p>
					)}
				</div>
			</Link>
			{/* Hidden or held back: the controls stay, since they are the way back. Otherwise they appear on
			    hover or focus, and pointer-events follow opacity so an unseen button takes no click. */}
			<div
				className={cn(
					"absolute top-1.5 right-1.5 z-10 hidden gap-1 transition-opacity sm:flex",
					dimmed
						? "opacity-100"
						: "pointer-events-none opacity-0 group-hover:pointer-events-auto group-hover:opacity-100 focus-within:pointer-events-auto focus-within:opacity-100",
					selecting && "sm:hidden",
				)}
			>
				<AllowButton
					game={game}
					who={who}
					onToggle={onToggleAllowed}
					busy={allowing}
					className="size-7 bg-background/80 backdrop-blur"
				/>
				{!own && (
					<Button
						variant="secondary"
						size="icon"
						className="size-7 bg-background/80 backdrop-blur"
						aria-label={hideLabel(hidden, whose)}
						title={hideLabel(hidden, whose)}
						aria-pressed={hidden}
						disabled={hiding}
						onClick={() => onToggleHidden(game)}
					>
						{hidden ? (
							<Eye className="size-3.5" />
						) : (
							<EyeOff className="size-3.5" />
						)}
					</Button>
				)}
				{isCustom && onDelete && (
					<Button
						variant="secondary"
						size="icon"
						className="size-7 bg-background/80 backdrop-blur"
						aria-label={m.common_delete()}
						title={m.common_delete()}
						disabled={deleting}
						onClick={() => onDelete(game)}
					>
						<Trash2 className="size-3.5 text-destructive" />
					</Button>
				)}
			</div>
			{selecting && onSelect && (
				<SelectCover
					title={game.title}
					selected={selected}
					onSelect={() => onSelect(game)}
					className="items-start justify-end p-2"
				/>
			)}
		</Card>
	);
});
