import { useMutation, useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { Check, Copy } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type ReactNode, useState } from "react";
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
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Segmented } from "@/components/ui/segmented";
import { m } from "@/paraglide/messages";
import { AccessPicker } from "./access";
import {
	chosenServer,
	DAY,
	HOUR,
	INVITE_ACCESS,
	inviteBody,
	isOwnServer,
	linkToShare,
	makeInvite,
	refusalText,
	type ServerPick,
	saveInviteServer,
	WEEK,
} from "./invites";

const PRIVACY_POLICY = "https://punktfunk.unom.io/legal/privacy";

/** Invite a friend: pick an invite server once, choose what the invite gives, send its link. */
export const InviteSheet: FC<{
	open: boolean;
	onOpenChange: (open: boolean) => void;
	list: InviteList | undefined;
}> = ({ open, onOpenChange, list }) => (
	<Dialog open={open} onOpenChange={onOpenChange}>
		<DialogContent className="@container max-w-xl">
			{list && <InviteSteps list={list} onClose={() => onOpenChange(false)} />}
		</DialogContent>
	</Dialog>
);

/** Mounts with the dialog's content, so every opening starts clean. */
const InviteSteps: FC<{ list: InviteList; onClose: () => void }> = ({
	list,
	onClose,
}) => {
	const qc = useQueryClient();
	const refusal = usePasswordFailure();
	const choose = useMutation({
		mutationFn: (server: string) => saveInviteServer(qc, server),
	});
	const create = useMutation({
		mutationFn: (v: { body: CreateInvite; password: string }) =>
			makeInvite(qc, v.body, v.password),
		onMutate: refusal.reset,
		onError: refusal.classify,
	});
	if (create.data)
		return (
			<Step
				key="ready"
				title={m.invite_ready_title()}
				body={m.invite_ready_body()}
			>
				<InviteReady
					invite={create.data}
					own={isOwnServer(list)}
					onDone={onClose}
				/>
			</Step>
		);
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

const Step: FC<{ title: string; body: string; children: ReactNode }> = ({
	title,
	body,
	children,
}) => (
	<motion.div variants={ROW} className="space-y-4">
		<DialogHeader>
			<DialogTitle>{title}</DialogTitle>
			<DialogDescription>{body}</DialogDescription>
		</DialogHeader>
		{children}
	</motion.div>
);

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

/** What the invite gives and how long it is open. Making it takes the console password. */
export const InviteForm: FC<{
	onCreate: (body: CreateInvite, password: string) => void;
	onCancel: () => void;
	isPending: boolean;
	failure: PasswordFailure;
	error: string | null;
}> = ({ onCreate, onCancel, isPending, failure, error }) => {
	const [access, setAccess] = useState(INVITE_ACCESS);
	const [mine, setMine] = useState(true);
	const [lifetime, setLifetime] = useState(DAY);
	const [password, setPassword] = useState("");
	return (
		<div className="space-y-4">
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
							{m.invite_sees_mine_hint()} {m.invite_sees_mine_idle_hint()}{" "}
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

/** The invite's link. An operator with an own server gets the web form as a second link. */
export const InviteReady: FC<{
	invite: InviteInfo;
	own: boolean;
	onDone: () => void;
}> = ({ invite, own, onDone }) => (
	<div className="space-y-4">
		<LinkRow label={m.invite_link()} link={linkToShare(invite, own)} />
		{own && (
			<LinkRow
				label={m.invite_web_link()}
				link={invite.web_link}
				hint={m.invite_web_link_hint()}
			/>
		)}
		<DialogFooter>
			<Button onClick={onDone}>{m.common_done()}</Button>
		</DialogFooter>
	</div>
);

const LinkRow: FC<{ label: string; link: string; hint?: string }> = ({
	label,
	link,
	hint,
}) => (
	<div className="space-y-1">
		<p className="text-xs text-muted-foreground">{label}</p>
		<div className="flex items-center gap-2">
			<code className="min-w-0 flex-1 truncate rounded-md bg-muted px-3 py-2.5 font-mono text-xs">
				{link}
			</code>
			<CopyLinkButton link={link} />
		</div>
		{hint && <p className="text-xs text-muted-foreground">{hint}</p>}
	</div>
);

export const CopyLinkButton: FC<{ link: string }> = ({ link }) => {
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
		<Button size="sm" variant="outline" onClick={copy}>
			{copied ? <Check className="size-4" /> : <Copy className="size-4" />}
			{copied ? m.invite_link_copied() : m.invite_copy_link()}
		</Button>
	);
};
