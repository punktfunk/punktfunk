import {
	createContext,
	type FC,
	type ReactNode,
	useContext,
	useRef,
	useState,
} from "react";
import { useListInvites } from "@/api/gen/invites/invites";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { InviteList } from "@/api/gen/model/inviteList";
import { Dialog, DialogContent } from "@/components/ui/dialog";
import { isStringArray, useLocalPref } from "@/lib/prefs";
import { InviteSheet } from "./InviteSheet";
import { LiveGuest, RequestView, useKnockAnswer } from "./InviteViews";
import {
	type Approved,
	hasEnded,
	type InviteStep,
	inviteStep,
	isUnavailable,
	putOff,
} from "./invites";

interface Invites {
	/** The open invites and the server they go through; undefined until the host answered. */
	list: InviteList | undefined;
	/** The host can make no invite: it is too old, keeps none, or says why in `unavailable`. */
	off: boolean;
	/** Opens the invite sheet. */
	open: () => void;
}

const Context = createContext<Invites>({
	list: undefined,
	off: true,
	open: () => {},
});

/** The friend invites every page shares. */
export const useInviteFlow = () => useContext(Context);

/**
 * Friend invites on every page of the operator's console: the one invite sheet, opened by any
 * page, and the request dialog, which opens by itself.
 *
 * The `invite.knock` event refreshes the list. The poll covers what raises no event: the invite
 * server's answer, and an event stream that is down.
 */
export const InviteFlow: FC<{ children: ReactNode }> = ({ children }) => {
	const query = useListInvites({
		query: {
			retry: false,
			refetchInterval: (q) => {
				const invites = q.state.data?.invites ?? [];
				if (invites.some((i) => i.state === "connecting")) return 2_000;
				return invites.length > 0 && 10_000;
			},
		},
	});
	const list = query.data;
	const invites = list?.invites ?? [];
	const [sheet, setSheet] = useState(false);
	const [invite, setInvite] = useState<InviteInfo | null>(null);
	const [later, setLater] = useLocalPref(
		"pf-invite-later",
		NONE,
		isStringArray,
		"sessionStorage",
	);
	const show = (at: InviteInfo | null) => {
		setInvite(at);
		setSheet(true);
	};
	/** Closing the sheet over a request puts the request off, else the dialog would ask at once. */
	const closeSheet = () => {
		setSheet(false);
		const step = inviteStep(
			invites.filter((i) => i.id === invite?.id),
			null,
		);
		if (step?.at === "approve") setLater(putOff(invites, later, step.asks));
	};
	return (
		<Context
			value={{
				list,
				off: list ? isUnavailable(list) : query.isError,
				open: () => show(null),
			}}
		>
			{children}
			<InviteSheet
				open={sheet}
				list={list}
				invite={invite}
				onInvite={setInvite}
				onClose={closeSheet}
			/>
			<RequestDialog
				sheetInvite={sheet ? invite?.id : undefined}
				invites={invites}
				later={later}
				onLater={setLater}
				onInvite={show}
			/>
		</Context>
	);
};

const NONE: string[] = [];

/**
 * A friend's device asks to join: the request on whatever page the operator is on, then the device
 * it let in. Later leaves a request to the Devices page and hides it in this tab.
 */
export const RequestDialog: FC<{
	/** The invite whose requests the open invite sheet shows itself. */
	sheetInvite?: string;
	invites: InviteInfo[];
	later: string[];
	onLater: (later: string[]) => void;
	/** Opens the invite sheet at this invite's link. */
	onInvite: (invite: InviteInfo) => void;
}> = ({ sheetInvite, invites, later, onLater, onInvite }) => {
	const [approved, setApproved] = useState<Approved | null>(null);
	const { answering, onAnswer } = useKnockAnswer();
	const step = inviteStep(
		invites.filter((i) => i.id !== sheetInvite),
		approved,
		later,
	);
	// The dialog fades out after its step is over, and shows that step until it is gone.
	const last = useRef<InviteStep | null>(null);
	if (step) last.current = step;
	const shown = step ?? last.current;
	const close = () => {
		if (step?.at === "approve") onLater(putOff(invites, later, step.asks));
		else setApproved(null);
	};
	return (
		<Dialog open={step !== null} onOpenChange={(open) => !open && close()}>
			<DialogContent
				className="max-w-xl outline-none"
				// It opens by itself. Focus on Approve would let a key meant for the page let a device in,
				// and a click meant for the page would put the request off.
				onOpenAutoFocus={(e) => {
					e.preventDefault();
					(e.currentTarget as HTMLElement).focus();
				}}
				onInteractOutside={(e) => e.preventDefault()}
			>
				{shown?.at === "approve" && (
					<RequestView
						key="approve"
						asks={shown.asks}
						answering={answering}
						onAnswer={(ask, approve) => {
							if (approve)
								setApproved({ invite: ask.invite.id, code: ask.knock.code });
							onAnswer(ask, approve);
						}}
						onLater={close}
					/>
				)}
				{shown?.at === "connected" && (
					<LiveGuest
						key="connected"
						guest={shown.guest}
						onAnother={
							hasEnded(shown.guest.invite, Date.now() / 1000)
								? undefined
								: () => {
										setApproved(null);
										onInvite(shown.guest.invite);
									}
						}
						onDone={close}
					/>
				)}
			</DialogContent>
		</Dialog>
	);
};
