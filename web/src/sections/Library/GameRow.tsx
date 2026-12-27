import { Link } from "@tanstack/react-router";
import { Eye, EyeOff, Trash2 } from "lucide-react";
import { motion } from "motion/react";
import { memo, useState } from "react";
import { useWhose } from "@/api/seat";
import { LauncherIcon } from "@/components/launcher-icon";
import { ROW } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";
import {
	AccountBadge,
	AgeBadge,
	AllowButton,
	type GameCardProps,
	hideLabel,
	OwnBadge,
	SelectCover,
} from "./GameCard";
import { isOperatorOwned, sourceLabel } from "./helpers";
import { InstallBadge } from "./Install";
import { streamSummary } from "./overrides";

/**
 * One title as a line: a small cover, its name, where it comes from, the host's stream settings,
 * and the same two controls a card has. Many more fit a screen than posters do, which is the
 * point of the row view. In selection mode the row is one checkbox. In a profile's view its hide
 * and its own stream settings carry its mark, and a game only it has is marked so in place of
 * its source and deletes rather than hides. Memoised like the card.
 */
export const GameRow = memo(function GameRow({
	game,
	onDelete,
	deleting,
	onToggleHidden,
	hiding,
	onToggleAllowed,
	allowing,
	nameOf,
	download,
	selecting,
	selected = false,
	onSelect,
	who,
}: GameCardProps) {
	const whose = useWhose(who);
	const hidden = game.hidden === true;
	const isCustom = isOperatorOwned(game);
	const stream = streamSummary(game.overrides);
	const ownStream = who !== undefined && game.profile?.overrides === true;
	const own = who !== undefined && game.own === true;
	const [failed, setFailed] = useState<Record<string, boolean>>({});
	const src = [game.art.portrait, game.art.header].find(
		(u): u is string => !!u && !failed[u],
	);
	return (
		<motion.li
			variants={ROW}
			className="relative flex items-center gap-3 px-card py-2"
		>
			<Link
				to="/library/$gameId"
				params={{ gameId: game.id }}
				className="flex min-w-0 flex-1 items-center gap-3 rounded-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<div
					className={`flex h-14 w-10 shrink-0 items-center justify-center overflow-hidden rounded bg-muted text-muted-foreground${
						hidden || game.age_limit === "held" || game.by_account
							? " opacity-30"
							: ""
					}`}
				>
					{src ? (
						<img
							src={src}
							alt=""
							loading="lazy"
							decoding="async"
							className="size-full object-cover"
							onError={() => setFailed((prev) => ({ ...prev, [src]: true }))}
						/>
					) : game.icon ? (
						<div className="w-6 [&>svg]:size-full">
							<LauncherIcon icon={game.icon} />
						</div>
					) : null}
				</div>
				<div className="min-w-0 flex-1">
					<p className="truncate text-sm font-medium" title={game.title}>
						{game.title}
						{game.release_year != null && (
							<span className="ml-1.5 font-normal text-muted-foreground">
								{game.release_year}
							</span>
						)}
					</p>
					<div className="mt-1 flex flex-wrap gap-1">
						{own ? (
							<OwnBadge label={whose?.own ?? ""} />
						) : (
							<Badge variant={isCustom ? "secondary" : "outline"}>
								{sourceLabel(game, nameOf)}
							</Badge>
						)}
						{game.platform && game.platform.toUpperCase() !== "PC" && (
							<Badge variant="outline">{game.platform}</Badge>
						)}
						{hidden &&
							(whose ? (
								<OwnBadge label={whose.hidden} />
							) : (
								<Badge variant="secondary">{m.library_hidden_badge()}</Badge>
							))}
						<AgeBadge game={game} />
						<AccountBadge game={game} />
						{stream &&
							(ownStream ? (
								<OwnBadge label={stream} mark={whose?.own ?? ""} />
							) : (
								<Badge
									variant="secondary"
									className="max-w-full min-w-0"
									title={stream}
								>
									<span className="truncate">{stream}</span>
								</Badge>
							))}
						<InstallBadge
							{...(game.install ? { install: game.install } : {})}
							{...(download ? { download } : {})}
						/>
					</div>
				</div>
			</Link>
			<div className={`flex shrink-0 gap-1${selecting ? " invisible" : ""}`}>
				<AllowButton
					game={game}
					who={who}
					onToggle={onToggleAllowed}
					busy={allowing}
					variant="ghost"
					className="size-8"
				/>
				{!own && (
					<Button
						variant="ghost"
						size="icon"
						className="size-8"
						aria-label={hideLabel(hidden, whose)}
						title={hideLabel(hidden, whose)}
						aria-pressed={hidden}
						disabled={hiding}
						onClick={() => onToggleHidden(game)}
					>
						{hidden ? (
							<Eye className="size-4" />
						) : (
							<EyeOff className="size-4" />
						)}
					</Button>
				)}
				{isCustom && onDelete && (
					<Button
						variant="ghost"
						size="icon"
						className="size-8"
						aria-label={m.common_delete()}
						disabled={deleting}
						onClick={() => onDelete(game)}
					>
						<Trash2 className="size-4 text-destructive" />
					</Button>
				)}
			</div>
			{selecting && onSelect && (
				<SelectCover
					title={game.title}
					selected={selected}
					onSelect={() => onSelect(game)}
					className="items-center justify-end px-card"
				/>
			)}
		</motion.li>
	);
});
