import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { CheckCircle2, Clock, Gamepad2, Monitor, Pencil } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useId } from "react";
import { useGetStatus } from "@/api/gen/host/host";
import { useListInvites } from "@/api/gen/invites/invites";
import { ROW, ROW_GAP, staggerProps } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import {
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@/components/ui/dialog";
import { Spinner } from "@/components/ui/spinner";
import { platformName } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { AccessChip, levelLabel, levelOfMask, useNowUnix } from "./access";
import {
	type Ask,
	answerKnock,
	type Guest,
	givenAccess,
	guestSees,
	refusalText,
} from "./invites";
import { usePairedDevices } from "./PairedDevices";
import { sessionOf } from "./pairedRows";

/**
 * What the invite sheet and the request dialog share: a step's frame, the devices that ask to be
 * let in, and the device that was. The views take what they show; `LiveGuest` reads it.
 */

/** One step of a dialog. */
export const Step: FC<{
	title: string;
	body: string;
	footer?: ReactNode;
	children?: ReactNode;
}> = ({ title, body, footer, children }) => (
	<motion.div variants={ROW} className="flex flex-col gap-4">
		<DialogHeader>
			<DialogTitle className="leading-snug">{title}</DialogTitle>
			<DialogDescription>{body}</DialogDescription>
		</DialogHeader>
		{children}
		{footer && <DialogFooter>{footer}</DialogFooter>}
	</motion.div>
);

/** What an invite gives, each fact with its icon: the access, the screen, and how long it is open. */
export const InviteFacts: FC<{
	grants: number;
	sharesScreen: boolean;
	openFor?: string;
	className?: string;
}> = ({ grants, sharesScreen, openFor, className }) => (
	<ul className={cn("flex flex-wrap gap-x-4 gap-y-1.5 text-sm", className)}>
		<Fact icon={<Gamepad2 />}>{levelLabel(levelOfMask(grants))}</Fact>
		<Fact icon={<Monitor />}>
			{sharesScreen ? m.invite_row_mine() : m.invite_row_own()}
		</Fact>
		{openFor && <Fact icon={<Clock />}>{openFor}</Fact>}
	</ul>
);

const Fact: FC<{ icon: ReactNode; children: ReactNode }> = ({
	icon,
	children,
}) => (
	<li className="flex items-center gap-1.5 whitespace-nowrap [&>svg]:size-4 [&>svg]:shrink-0 [&>svg]:text-muted-foreground">
		{icon}
		{children}
	</li>
);

/** Sends the operator's answer to a device that asks; `answering` is the one in flight. */
export function useKnockAnswer() {
	const qc = useQueryClient();
	const answer = useMutation({
		mutationFn: (v: { invite: string; knock: string; approve: boolean }) =>
			answerKnock(qc, v),
		onError: (e) => toast.error(refusalText(e, m.invite_answer_failed())),
	});
	return {
		answering: answer.isPending ? answer.variables.knock : null,
		onAnswer: (ask: Ask, approve: boolean) =>
			answer.mutate({ invite: ask.invite.id, knock: ask.knock.id, approve }),
	};
}

/**
 * The devices that ask to be let in. A name is the device's own claim, so the code is what the
 * operator compares, and it is the largest thing here.
 */
export const RequestView: FC<{
	asks: Ask[];
	/** The id of the device whose answer is in flight. */
	answering: string | null;
	onAnswer: (ask: Ask, approve: boolean) => void;
	onLater: () => void;
}> = ({ asks, answering, onAnswer, onLater }) => (
	<Step
		title={
			asks.length === 1
				? m.invite_ask_title()
				: m.invite_asks_title({ count: asks.length })
		}
		body={
			asks.length === 1 ? m.invite_code_compare() : m.invite_codes_compare()
		}
		footer={
			<Button variant="outline" onClick={onLater}>
				{m.plugin_access_later()}
			</Button>
		}
	>
		<motion.ul {...staggerProps(ROW_GAP)} className="space-y-3">
			{asks.map((ask) => (
				<Request
					key={ask.knock.id}
					ask={ask}
					busy={answering === ask.knock.id}
					onAnswer={(approve) => onAnswer(ask, approve)}
				/>
			))}
		</motion.ul>
	</Step>
);

const Request: FC<{
	ask: Ask;
	busy: boolean;
	onAnswer: (approve: boolean) => void;
}> = ({ ask: { invite, knock }, busy, onAnswer }) => {
	const platform = platformName(knock.platform);
	const id = useId();
	return (
		<motion.li
			variants={ROW}
			aria-labelledby={id}
			className="space-y-3 rounded-lg bg-muted p-4"
		>
			<div className="space-y-1">
				<p id={id} className="flex items-center gap-2 font-medium">
					<bdi className="min-w-0 truncate" title={knock.name}>
						{knock.name}
					</bdi>
					{platform && (
						<span className="shrink-0 text-xs font-normal text-muted-foreground">
							{platform}
						</span>
					)}
				</p>
				<p className="font-mono text-xl font-medium sm:text-2xl">
					{knock.code}
				</p>
			</div>
			<InviteFacts
				grants={invite.grants}
				sharesScreen={invite.shares_screen}
				className="text-xs text-muted-foreground"
			/>
			<div className="flex gap-2 *:flex-1 sm:*:flex-none">
				<Button disabled={busy} onClick={() => onAnswer(true)}>
					{m.pairing_pending_approve()}
				</Button>
				<Button
					variant="outline"
					disabled={busy}
					onClick={() => onAnswer(false)}
				>
					{m.pairing_pending_deny()}
				</Button>
			</div>
		</motion.li>
	);
};

/** The device the operator let in: on its way, then connected with what it sees. */
export const GuestView: FC<{
	name: string;
	/** What the device sees, as a sentence; null until it is connected. */
	sees: string | null;
	/** What the device may do. */
	access?: ReactNode;
	/** Absent until the host pairs the device, which it does as the device connects. */
	onEditAccess?: () => void;
	/** Back to the invite's link; absent once the invite is over. */
	onAnother?: () => void;
	onDone: () => void;
}> = ({ name, sees, access, onEditAccess, onAnother, onDone }) => (
	<Step
		title={sees ? m.invite_connected_title() : m.invite_approved_title()}
		body={sees ?? m.invite_approved()}
		footer={
			<>
				{onAnother && (
					<Button variant="outline" onClick={onAnother}>
						{m.invite_another()}
					</Button>
				)}
				<Button onClick={onDone}>{m.common_done()}</Button>
			</>
		}
	>
		<div className="flex flex-col items-start gap-3 rounded-lg bg-muted p-4">
			<div className="flex max-w-full items-center gap-2.5">
				{sees ? (
					<CheckCircle2
						aria-hidden
						className="size-5 shrink-0 text-[var(--success)]"
					/>
				) : (
					<Spinner aria-hidden className="size-5 shrink-0" />
				)}
				<bdi className="min-w-0 truncate font-medium" title={name}>
					{name}
				</bdi>
			</div>
			{access}
			{onEditAccess && (
				<Button variant="outline" onClick={onEditAccess}>
					<Pencil className="size-4" />
					{m.access_edit_title()}
				</Button>
			)}
		</div>
	</Step>
);

/** `GuestView` with the host's answers, asked for often: the operator watches this one happen. */
export const LiveGuest: FC<{
	guest: Guest;
	onAnother?: () => void;
	onDone: () => void;
}> = ({ guest: { invite, name, device }, onAnother, onDone }) => {
	const live = { query: { refetchInterval: 2_000 } };
	useListInvites(live);
	const sessions = useGetStatus(live).data?.sessions ?? [];
	const paired = usePairedDevices();
	const row = paired.rows.find(
		(r) => r.protocol === "native" && r.fingerprint === device?.fingerprint,
	);
	const nowUnix = useNowUnix();
	const access = row ?? givenAccess(invite, nowUnix);
	return (
		<>
			<GuestView
				key={device?.connected ? "here" : "coming"}
				name={name}
				sees={
					device?.connected
						? guestSees(name, sessionOf(sessions, device.fingerprint))
						: null
				}
				access={
					<AccessChip
						grants={access.grants}
						expiresUnix={access.expiresUnix}
						untilDisconnect={access.untilDisconnect}
						nowUnix={nowUnix}
					/>
				}
				onEditAccess={row && paired.rowProps(row).onEditAccess}
				onAnother={onAnother}
				onDone={onDone}
			/>
			{paired.dialogs}
		</>
	);
};
