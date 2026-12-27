import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { AlertTriangle, Check, Copy, Monitor } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useState } from "react";
import { useGetDisplayState } from "@/api/gen/display/display";
import type { CreateInvite } from "@/api/gen/model/createInvite";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteList } from "@/api/gen/model/inviteList";
import { DocsLink, ExternalLink } from "@/components/docs-link";
import {
	PasswordConfirmField,
	type PasswordFailure,
	usePasswordFailure,
} from "@/components/password-confirm";
import { ROW } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogFooter } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented } from "@/components/ui/segmented";
import { Spinner } from "@/components/ui/spinner";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { AccessPicker, useNowUnix } from "./access";
import {
	InviteFacts,
	LiveGuest,
	RequestView,
	Step,
	useKnockAnswer,
} from "./InviteViews";
import {
	type Approved,
	chosenServer,
	DAY,
	HOUR,
	hasEnded,
	INVITE_ACCESS,
	inviteBody,
	inviteStatus,
	inviteStep,
	isOwnServer,
	linkToShare,
	makeInvite,
	refusalText,
	type ServerPick,
	saveInviteServer,
	seesNow,
	WEEK,
} from "./invites";

const PRIVACY_POLICY = "https://punktfunk.unom.io/legal/privacy";

/**
 * Invite a friend, from the first question to playing: pick an invite server once, make the invite,
 * send its link, let the friend's device in, and see it connect.
 */
export const InviteSheet: FC<{
	open: boolean;
	list: InviteList | undefined;
	/** The invite to go on with; null makes one. */
	invite: InviteInfo | null;
	onInvite: (invite: InviteInfo) => void;
	onClose: () => void;
}> = ({ open, list, invite, onInvite, onClose }) => (
	<Dialog open={open} onOpenChange={(o) => !o && onClose()}>
		{/* A step that goes away leaves the focus on the dialog itself, which needs no ring. */}
		<DialogContent className="@container max-w-xl outline-none">
			{list && (
				<InviteSteps
					list={list}
					invite={invite}
					onInvite={onInvite}
					onClose={onClose}
				/>
			)}
		</DialogContent>
	</Dialog>
);

/** Mounts with the dialog's content, so every opening starts clean. */
const InviteSteps: FC<{
	list: InviteList;
	invite: InviteInfo | null;
	onInvite: (invite: InviteInfo) => void;
	onClose: () => void;
}> = ({ list, invite, onInvite, onClose }) => {
	const qc = useQueryClient();
	const refusal = usePasswordFailure();
	const choose = useMutation({
		mutationFn: (server: string) => saveInviteServer(qc, server),
	});
	const create = useMutation({
		mutationFn: (v: { body: CreateInvite; password: string }) =>
			makeInvite(qc, v.body, v.password),
		onMutate: refusal.reset,
		onSuccess: onInvite,
		onError: refusal.classify,
	});
	if (invite)
		return <AfterInvite list={list} made={invite} onClose={onClose} />;
	if (!list.server)
		return (
			<Step
				key="choice"
				title={m.invite_choice_title()}
				body={m.invite_choice_body()}
			>
				<ServerChoice
					punktfunkServer={list.punktfunk_server}
					onChoose={(server) => choose.mutate(server)}
					onCancel={onClose}
					isPending={choose.isPending}
					error={
						choose.error &&
						refusalText(choose.error, m.invite_server_save_failed())
					}
				/>
			</Step>
		);
	return (
		<Step key="form" title={m.invite_title()} body={m.invite_form_body()}>
			<InviteForm
				onCreate={(body, password) => create.mutate({ body, password })}
				onCancel={onClose}
				isPending={create.isPending}
				failure={refusal.failure}
				error={
					create.error && !refusal.failure
						? refusalText(create.error, m.invite_create_failed())
						: null
				}
			/>
		</Step>
	);
};

/** The invite is made: its link until a device asks, the request, then the device let in. */
const AfterInvite: FC<{
	list: InviteList;
	made: InviteInfo;
	onClose: () => void;
}> = ({ list, made, onClose }) => {
	const [approved, setApproved] = useState<Approved | null>(null);
	const { answering, onAnswer } = useKnockAnswer();
	const nowUnix = useNowUnix();
	const invite = list.invites.find((i) => i.id === made.id);
	const step = inviteStep(invite ? [invite] : [], approved);
	const over = !invite || hasEnded(invite, nowUnix);
	const own = isOwnServer(list);
	const screen = useGetDisplayState({
		query: {
			enabled: !step && !over && made.shares_screen,
			refetchInterval: 5_000,
		},
	}).data?.shared_screen;
	if (!step && over)
		return (
			<Step
				key="over"
				title={m.invite_over_title()}
				body={m.invite_over_body()}
				footer={<Button onClick={onClose}>{m.common_done()}</Button>}
			/>
		);
	return (
		// Said as it changes: the request comes by itself, while the operator does something else.
		<div aria-live="polite" className="space-y-5">
			<Progress at={step?.at ?? "send"} />
			{step?.at === "approve" ? (
				<RequestView
					key="approve"
					asks={step.asks}
					answering={answering}
					onAnswer={(ask, approve) => {
						if (approve)
							setApproved({ invite: ask.invite.id, code: ask.knock.code });
						onAnswer(ask, approve);
					}}
					onLater={onClose}
				/>
			) : step ? (
				<LiveGuest
					key="connected"
					guest={step.guest}
					onAnother={over ? undefined : () => setApproved(null)}
					onDone={onClose}
				/>
			) : (
				<SendView
					key="send"
					invite={invite ?? made}
					own={own}
					status={inviteStatus(invite ?? made, own, nowUnix)}
					sees={screen ? seesNow(screen) : null}
					onDone={onClose}
				/>
			)}
		</div>
	);
};

const STEPS = ["send", "approve", "connected"] as const;

/** Where the invite stands on its way to playing, as three bars that fill. */
const Progress: FC<{ at: (typeof STEPS)[number] }> = ({ at }) => {
	const label = {
		send: m.invite_step_send(),
		approve: m.invite_step_approve(),
		connected: m.invite_step_play(),
	};
	return (
		<ol className="grid grid-cols-3 gap-2 text-xs">
			{STEPS.map((step, i) => {
				const reached = i <= STEPS.indexOf(at);
				return (
					<li
						key={step}
						aria-current={step === at ? "step" : undefined}
						className={cn(
							"flex flex-col gap-1.5 text-center transition-colors sm:text-left",
							step === at ? "font-medium" : "text-muted-foreground",
						)}
					>
						<div
							className={cn(
								"h-1 rounded-full transition-colors",
								reached ? "bg-primary" : "bg-primary/15",
							)}
						/>
						<span>{label[step]}</span>
					</li>
				);
			})}
		</ol>
	);
};

/**
 * Which server introduces a friend's device to this host. Neither option starts picked, and the
 * page asks no server anything: Punktfunk's address comes from the host's own answer.
 */
export const ServerChoice: FC<{
	punktfunkServer: string;
	onChoose: (server: string) => void;
	onCancel: () => void;
	isPending: boolean;
	error: string | null;
}> = ({ punktfunkServer, onChoose, onCancel, isPending, error }) => {
	const [pick, setPick] = useState<ServerPick>(null);
	const [address, setAddress] = useState("");
	const server = chosenServer(pick, address, punktfunkServer);
	return (
		<form
			className="space-y-4"
			onSubmit={(e) => {
				e.preventDefault();
				if (server && !isPending) onChoose(server);
			}}
		>
			<fieldset className="space-y-3">
				<legend className="sr-only">{m.invite_choice_title()}</legend>
				<Option
					id="punktfunk"
					label={m.invite_choice_punktfunk()}
					picked={pick === "punktfunk"}
					onPick={() => setPick("punktfunk")}
				>
					<p className="text-xs text-muted-foreground">
						{m.invite_choice_punktfunk_disclosure()}{" "}
						<ExternalLink href={PRIVACY_POLICY}>
							{m.invite_privacy_policy()}
						</ExternalLink>
					</p>
				</Option>
				<Option
					id="own"
					label={m.invite_choice_own()}
					picked={pick === "own"}
					onPick={() => setPick("own")}
				>
					<p className="text-xs text-muted-foreground">
						<DocsLink path="run-an-invite-server">
							{m.invite_choice_own_docs()}
						</DocsLink>
					</p>
					{pick === "own" && (
						<motion.div variants={ROW} className="space-y-2 pt-1">
							<Label htmlFor="invite-server-address">
								{m.invite_server_address()}
							</Label>
							<Input
								id="invite-server-address"
								autoComplete="off"
								autoCapitalize="none"
								spellCheck={false}
								maxLength={260}
								aria-describedby="invite-server-address-hint"
								value={address}
								onChange={(e) => setAddress(e.target.value)}
							/>
							<p
								id="invite-server-address-hint"
								className="text-xs text-muted-foreground"
							>
								{m.invite_server_address_hint()}
							</p>
						</motion.div>
					)}
				</Option>
			</fieldset>
			{error && (
				<p role="alert" className="text-sm text-destructive">
					{error}
				</p>
			)}
			<DialogFooter>
				<Button
					type="button"
					variant="outline"
					onClick={onCancel}
					disabled={isPending}
				>
					{m.common_cancel()}
				</Button>
				<Button type="submit" disabled={!server || isPending}>
					{m.common_next()}
				</Button>
			</DialogFooter>
		</form>
	);
};

const Option: FC<{
	id: string;
	label: string;
	picked: boolean;
	onPick: () => void;
	children: ReactNode;
}> = ({ id, label, picked, onPick, children }) => (
	<div className="rounded-lg border p-3 transition-colors has-[input[type=radio]:checked]:border-primary">
		<label className="flex cursor-pointer items-center gap-2 text-sm font-medium">
			<input
				type="radio"
				name="invite-server"
				value={id}
				className="size-4 shrink-0 accent-primary"
				checked={picked}
				onChange={onPick}
			/>
			{label}
		</label>
		<div className="space-y-2 pt-1 pl-6">{children}</div>
	</div>
);

/**
 * What the invite gives and how long it is open: one line with the defaults, and the controls in
 * its place once the operator wants others. Making the invite takes the console password.
 */
export const InviteForm: FC<{
	onCreate: (body: CreateInvite, password: string) => void;
	onCancel: () => void;
	isPending: boolean;
	failure: PasswordFailure;
	error: string | null;
	/** Opens on the controls, for a story. */
	changing?: boolean;
}> = ({ onCreate, onCancel, isPending, failure, error, changing = false }) => {
	const [change, setChange] = useState(changing);
	const [access, setAccess] = useState(INVITE_ACCESS);
	const [mine, setMine] = useState(true);
	const [lifetime, setLifetime] = useState(DAY);
	const [password, setPassword] = useState("");
	return (
		<div className="space-y-4">
			{change ? (
				<motion.div variants={ROW} className="space-y-4">
					<AccessPicker
						value={access}
						onChange={setAccess}
						idPrefix="invite"
						allowInviteExpiry
					/>
					<div className="space-y-2">
						<p className="text-sm font-medium">{m.invite_sees()}</p>
						<Segmented
							label={m.invite_sees()}
							value={mine}
							onPick={setMine}
							options={[
								[true, m.invite_sees_mine()],
								[false, m.invite_sees_own()],
							]}
						/>
						<p className="text-xs text-muted-foreground">
							{mine ? (
								<>
									{m.invite_sees_mine_hint()} {m.invite_sees_mine_desk_hint()}{" "}
									<DocsLink path="friends-over-the-internet#what-your-friend-sees">
										{m.invite_sees_mine_docs()}
									</DocsLink>
								</>
							) : (
								m.invite_sees_own_hint()
							)}
						</p>
					</div>
					<div className="space-y-2">
						<p className="text-sm font-medium">{m.invite_lifetime()}</p>
						<Segmented
							label={m.invite_lifetime()}
							value={lifetime}
							onPick={setLifetime}
							options={[
								[HOUR, m.invite_lifetime_hour()],
								[DAY, m.invite_lifetime_day()],
								[WEEK, m.invite_lifetime_week()],
							]}
						/>
					</div>
				</motion.div>
			) : (
				<div className="flex items-center justify-between gap-3 rounded-lg bg-muted py-2 pr-2 pl-4">
					<InviteFacts
						grants={access.grants}
						sharesScreen={mine}
						openFor={m.invite_lifetime_day()}
					/>
					<Button size="sm" variant="ghost" onClick={() => setChange(true)}>
						{m.common_change()}
					</Button>
				</div>
			)}
			<form
				className="space-y-4"
				onSubmit={(e) => {
					e.preventDefault();
					if (!isPending && password.length > 0)
						onCreate(inviteBody(access, mine, lifetime), password);
				}}
			>
				<PasswordConfirmField
					id="invite-password"
					value={password}
					onChange={setPassword}
					failure={failure}
					help={m.invite_password_help()}
					autoFocus
				/>
				{error && (
					<p role="alert" className="text-sm text-destructive">
						{error}
					</p>
				)}
				<DialogFooter>
					<Button
						type="button"
						variant="outline"
						onClick={onCancel}
						disabled={isPending}
					>
						{m.common_cancel()}
					</Button>
					<Button type="submit" disabled={isPending || password.length === 0}>
						{m.invite_create()}
					</Button>
				</DialogFooter>
			</form>
		</div>
	);
};

/**
 * The invite's link, what the friend would see, and whether the link works. An operator with an own
 * server gets the web form as a second link.
 */
export const SendView: FC<{
	invite: InviteInfo;
	own: boolean;
	status: { text: string; warn: boolean };
	/** What the friend would get right now; null while that is unknown or not theirs to share. */
	sees: string | null;
	onDone: () => void;
}> = ({ invite, own, status, sees, onDone }) => (
	<Step
		title={m.invite_ready_title()}
		body={m.invite_send_body()}
		footer={
			<Button variant="outline" onClick={onDone}>
				{m.common_done()}
			</Button>
		}
	>
		<LinkRow
			label={m.invite_link()}
			link={linkToShare(invite, own)}
			variant="default"
		/>
		{own && (
			<LinkRow
				label={m.invite_web_link()}
				link={invite.web_link}
				hint={m.invite_web_link_hint()}
			/>
		)}
		<ul className="space-y-3 rounded-lg bg-muted p-4 text-sm">
			{sees && (
				<Line icon={<Monitor className="size-5 text-muted-foreground" />}>
					{sees}
				</Line>
			)}
			<Line
				icon={
					status.warn ? (
						<AlertTriangle className="size-5 text-[var(--warning)]" />
					) : (
						<Spinner aria-hidden className="size-5" />
					)
				}
			>
				{status.text}
			</Line>
		</ul>
	</Step>
);

const Line: FC<{ icon: ReactNode; children: ReactNode }> = ({
	icon,
	children,
}) => (
	<li className="flex items-start gap-3">
		<span className="flex size-5 shrink-0">{icon}</span>
		<span className="min-w-0">{children}</span>
	</li>
);

const LinkRow: FC<{
	label: string;
	link: string;
	hint?: string;
	variant?: "default" | "outline";
}> = ({ label, link, hint, variant }) => (
	<div className="space-y-1.5">
		<p className="text-xs text-muted-foreground">{label}</p>
		<div className="flex items-center gap-2">
			<code className="min-w-0 flex-1 truncate rounded-md bg-muted px-3 py-2.5 font-mono text-xs">
				{link}
			</code>
			<CopyLinkButton link={link} variant={variant} />
		</div>
		{hint && <p className="text-xs text-muted-foreground">{hint}</p>}
	</div>
);

export const CopyLinkButton: FC<{
	link: string;
	variant?: "default" | "outline";
}> = ({ link, variant = "outline" }) => {
	const [copied, setCopied] = useState(false);
	const copy = async () => {
		try {
			await navigator.clipboard.writeText(link);
			setCopied(true);
			setTimeout(() => setCopied(false), 1500);
		} catch {
			toast.error(m.link_copy_failed());
		}
	};
	return (
		<Button size="sm" variant={variant} onClick={copy}>
			{copied ? <Check className="size-4" /> : <Copy className="size-4" />}
			{copied ? m.invite_link_copied() : m.invite_copy_link()}
		</Button>
	);
};
