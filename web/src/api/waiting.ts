// The devices that wait for the operator's answer. Home names them and the tab's title counts them.
import { useEffect } from "react";
import { useListInvites } from "@/api/gen/invites/invites";
import type { InviteInfo } from "@/api/gen/model/inviteInfo";
import type { PendingDevice } from "@/api/gen/model/pendingDevice";
import { useListPendingDevices } from "@/api/gen/native/native";

/** Every waiting device's name: those asking to pair, then a friend's asking through an invite. */
export const waitingNames = (
	pending: Pick<PendingDevice, "name">[] = [],
	invites: Pick<InviteInfo, "knocks">[] = [],
): string[] =>
	[
		...pending,
		...invites.flatMap((i) => i.knocks.filter((k) => k.state === "waiting")),
	].map((d) => d.name);

export function useWaiting(): string[] {
	const pending = useListPendingDevices({ query: { refetchInterval: 10_000 } });
	// `InviteFlow` fetches this list on every operator page. This only reads it.
	const invites = useListInvites({ query: { enabled: false } });
	return waitingNames(pending.data, invites.data?.invites);
}

/** `title` led by the count in brackets, which replaces the one it has. None at 0. */
export const countedTitle = (title: string, count: number): string => {
	const plain = title.replace(/^\(\d+\) /, "");
	return count > 0 ? `(${count}) ${plain}` : plain;
};

/** Counts the waiting devices in the tab's title, so a tab in the background shows them. */
export function useWaitingTitle(): void {
	const count = useWaiting().length;
	useEffect(() => {
		document.title = countedTitle(document.title, count);
		return () => {
			document.title = countedTitle(document.title, 0);
		};
	}, [count]);
}
