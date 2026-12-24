import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { Link2, UserPlus, X } from "lucide-react";
import { AnimatePresence, motion } from "motion/react";
import { type FC, type ReactNode, useState } from "react";
import {
	getListInvitesQueryKey,
	useCloseInvite,
	useListInvites,
} from "@/api/gen/invites/invites";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteKnock } from "@/api/gen/model/inviteKnock";
import { useDialogs } from "@/components/dialogs";
import { ROW, ROW_EXIT, ROW_GAP, staggerProps } from "@/components/stagger";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { apiText } from "@/lib/host-messages";
import { platformName } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { fmtRemaining, levelLabel, levelOfMask, useNowUnix } from "./access";
import { CopyLinkButton, InviteSheet } from "./InviteSheet";
import {
	answerKnock,
	closeInviteAsk,
	hasEnded,
	inviteStatus,
	isOwnServer,
	isUnavailable,
	linkToShare,
	refusalText,
} from "./invites";

/**
 * Friend invites: the header's button, why it is off, one row per open invite, and the sheet that
 * makes one. The `invite.knock` event refreshes the list; the poll covers a server's answer, which
 * raises no event.
 */
export function useInvites() {
	const qc = useQueryClient();
	const { confirm } = useDialogs();
	const nowUnix = useNowUnix();
	const [open, setOpen] = useState(false);
	const query = useListInvites({
		query: {
			refetchInterval: (q) =>
				q.state.data?.invites.some((i) => i.state === "connecting")
					? 2_000
					: 10_000,
		},
	});
	const list = query.data;
	const answer = useMutation({
		mutationFn: (v: { invite: string; knock: string; approve: boolean }) =>
			answerKnock(qc, v),
		onError: (e) => toast.error(refusalText(e, m.invite_answer_failed())),
	});
	const close = useCloseInvite();
	const onClose = async (id: string) => {
		if (!(await confirm(closeInviteAsk()))) return;
		close.mutate(
			{ id },
			{
				onError: (e) => toast.error(refusalText(e, m.invite_close_failed())),
				onSettled: () =>
					qc.invalidateQueries({ queryKey: getListInvitesQueryKey() }),
			},
		);
	};
	const off = list != null && isUnavailable(list);
	return {
		// A host older than invites, or one that keeps none, answers with an error: no button.
		button: (list || !query.error) && (
			<InviteButton disabled={!list || off} onClick={() => setOpen(true)} />
		),
		note: off && list.unavailable && (
			<span id={NOTE_ID}>
				{apiText(
					list.unavailable.code,
					list.unavailable.params,
					list.unavailable.error,
				)}
			</span>
		),
		rows: (list?.invites ?? []).map((invite) => (
			<InviteRow
				key={invite.id}
				invite={invite}
				own={list != null && isOwnServer(list)}
				nowUnix={nowUnix}
				busy={close.isPending && close.variables?.id === invite.id}
				answering={answer.isPending ? answer.variables.knock : null}
				onAnswer={(knock, approve) =>
					answer.mutate({ invite: invite.id, knock, approve })
				}
				onClose={() => onClose(invite.id)}
			/>
		)),
		dialog: <InviteSheet open={open} onOpenChange={setOpen} list={list} />,
	};
}

const NOTE_ID = "invite-unavailable";

export const InviteButton: FC<{ disabled: boolean; onClick: () => void }> = ({
	disabled,
	onClick,
}) => (
	<Button
		variant="outline"
		disabled={disabled}
		aria-describedby={disabled ? NOTE_ID : undefined}
		onClick={onClick}
	>
		<UserPlus className="size-4" />
		{m.invite_title()}
	</Button>
);

/** One invite: how long it is open, whether its link works, who joined, and who asks to. */
export const InviteRow: FC<{
	invite: InviteInfo;
	/** The operator runs the invite server. */
	own: boolean;
	nowUnix: number;
	busy: boolean;
	/** The id of the waiting device whose answer is in flight. */
	answering: string | null;
	onAnswer: (knock: string, approve: boolean) => void;
	onClose: () => void;
}> = ({ invite, own, nowUnix, busy, answering, onAnswer, onClose }) => {
	const status = inviteStatus(invite, own, nowUnix);
	const ended = hasEnded(invite, nowUnix);
	return (
		<motion.li variants={ROW} exit={ROW_EXIT} className="space-y-3 py-3">
			<div className="flex flex-wrap items-center gap-3">
				<div className="flex size-6 shrink-0 items-center justify-center text-muted-foreground">
					<Link2 className="size-4" aria-hidden />
				</div>
				<div className="min-w-0 flex-1 basis-48">
					<div className="flex flex-wrap items-center gap-2 font-medium">
						{ended
							? m.invite_ended()
							: fmtRemaining(invite.expires_unix - nowUnix)}
						<Badge variant="secondary" className="whitespace-nowrap">
							{levelLabel(levelOfMask(invite.grants))}
						</Badge>
						<Badge variant="secondary" className="whitespace-nowrap">
							{invite.shares_screen ? m.invite_row_mine() : m.invite_row_own()}
						</Badge>
					</div>
					<Detail warn={status.warn}>{status.text}</Detail>
					{invite.devices.length > 0 && (
						<Detail>
							{m.invite_joined({
								names: invite.devices.map((d) => d.name).join(", "),
							})}
						</Detail>
					)}
				</div>
				<div className="flex shrink-0 items-center gap-1">
					{!ended && <CopyLinkButton link={linkToShare(invite, own)} />}
					<Button size="sm" variant="ghost" disabled={busy} onClick={onClose}>
						{m.common_close()}
					</Button>
				</div>
			</div>
			<AnimatePresence>
				{invite.knocks.length > 0 && (
					<motion.ul
						key="knocks"
						{...staggerProps(ROW_GAP)}
						exit={ROW_EXIT}
						className="space-y-2 sm:pl-9"
					>
						<AnimatePresence>
							{invite.knocks.map((k) => (
								<KnockRow
									key={k.code}
									knock={k}
									busy={answering === k.id}
									onAnswer={(approve) => onAnswer(k.id, approve)}
								/>
							))}
						</AnimatePresence>
					</motion.ul>
				)}
			</AnimatePresence>
		</motion.li>
	);
};

const Detail: FC<{ warn?: boolean; children: ReactNode }> = ({
	warn,
	children,
}) => (
	<p
		className={cn(
			"break-words text-xs",
			warn ? "text-amber-600 dark:text-amber-500" : "text-muted-foreground",
		)}
	>
		{children}
	</p>
);

/**
 * A device that opened the invite's link. Its name is its own claim, so the code is what the
 * operator compares. Deny also takes an approval back, until the device connects.
 */
export const KnockRow: FC<{
	knock: InviteKnock;
	busy: boolean;
	onAnswer: (approve: boolean) => void;
}> = ({ knock, busy, onAnswer }) => {
	const platform = platformName(knock.platform);
	const waiting = knock.state === "waiting";
	return (
		<motion.li
			variants={ROW}
			exit={ROW_EXIT}
			className="flex flex-wrap items-center gap-3 rounded-lg bg-muted px-3 py-2"
		>
			<div className="min-w-0 flex-1 basis-56">
				<p className="flex items-center gap-2 font-medium">
					{waiting && (
						<span className="size-2 shrink-0 rounded-full bg-amber-500" />
					)}
					<bdi className="min-w-0 truncate" title={knock.name}>
						{knock.name}
					</bdi>
					{platform && (
						<span className="shrink-0 text-xs font-normal text-muted-foreground">
							{platform}
						</span>
					)}
				</p>
				<p className="text-xs text-muted-foreground">
					{waiting ? m.invite_code_compare() : m.invite_approved()}
				</p>
				<p className="font-mono text-lg">{knock.code}</p>
			</div>
			<div className="flex shrink-0 items-center gap-1">
				{waiting && (
					<Button size="sm" disabled={busy} onClick={() => onAnswer(true)}>
						{m.pairing_pending_approve()}
					</Button>
				)}
				<Button
					size="sm"
					variant="ghost"
					disabled={busy}
					onClick={() => onAnswer(false)}
				>
					<X className="size-4" />
					{m.pairing_pending_deny()}
				</Button>
			</div>
		</motion.li>
	);
};
