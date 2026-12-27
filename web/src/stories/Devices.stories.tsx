import type { Meta, StoryObj } from "@storybook/react-vite";
import { KeyRound } from "lucide-react";
import type { ReactNode } from "react";
import { getGetDisplayStateQueryKey } from "@/api/gen/display/display";
import type {
	DisplayStateResponse,
	InviteInfo,
	InviteKnock,
	InviteList,
	SharedScreen,
} from "@/api/gen/model";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent } from "@/components/ui/dialog";
import { m } from "@/paraglide/messages";
import { AccessChip, PRESET_CONTROLLER } from "@/sections/Devices/access";
import { RequestDialog } from "@/sections/Devices/InviteFlow";
import { InviteForm, InviteSheet } from "@/sections/Devices/InviteSheet";
import { GuestView, Step } from "@/sections/Devices/InviteViews";
import { MoonlightPairing } from "@/sections/Devices/MoonlightPairingCard";
import { InviteButton, InviteRow } from "@/sections/Devices/OpenInvites";
import {
	type PairedRow,
	PairedRowView,
} from "@/sections/Devices/PairedDevices";
import { type NativePairing, PairSheet } from "@/sections/Devices/PairSheet";
import { PendingRow, WaitingRow } from "@/sections/Devices/PendingDevices";
import { pairedRows } from "@/sections/Devices/pairedRows";
import { DevicesView } from "@/sections/Devices/view";
import {
	accessNowUnix,
	inviteList,
	nativeClients,
	nativePairArmed,
	pairedClients,
	pairingIdle,
	pendingDevices,
	pendingWithProfile,
} from "./lib/fixtures";
import { Seeded } from "./lib/seeded";

const noop = () => {};
const idle = { isLoading: false, error: null, refetch: noop };
const listed = { loading: false, empty: false, refetch: noop };

/** The fixture clients as rows, mapped the way the container maps them. */
const nativeRows: PairedRow[] = pairedRows(nativeClients, undefined);
const moonlightRows: PairedRow[] = pairedRows(undefined, pairedClients);

const pairedRow = (r: PairedRow, i: number) => (
	<PairedRowView
		key={`${r.protocol}:${r.fingerprint}`}
		row={r}
		nowUnix={accessNowUnix}
		display={
			r.protocol === "native"
				? i === 0
					? "Takes over · Kept 10 s"
					: "Follows host"
				: undefined
		}
		streaming={i === 0}
		busy={false}
		onEditAccess={r.protocol === "native" ? noop : undefined}
		onDisplaySettings={r.protocol === "native" ? noop : undefined}
		onRename={r.protocol === "moonlight" ? noop : undefined}
		onUnpair={noop}
	/>
);

const pairing = (pin: string | null): NativePairing => ({
	status: {
		data: pin ? nativePairArmed : { ...nativePairArmed, armed: false },
		...idle,
	} as NativePairing["status"],
	pin,
	onArm: noop,
	onDisarm: noop,
	isArming: false,
	failure: null,
	isDisarming: false,
});

const meta = {
	title: "Pages/Devices",
	component: DevicesView,
	args: {
		actions: <Button>Pair a device</Button>,
		waiting: [
			<WaitingRow
				key="armed"
				lead={<KeyRound className="size-4" />}
				title="PIN 4827 · expires in 1:38"
				actions={
					<Button size="sm" variant="outline">
						Cancel
					</Button>
				}
			/>,
			...[...pendingDevices, pendingWithProfile].map((p) => (
				<PendingRow
					key={p.id}
					device={p}
					onApprove={noop}
					onArmFor={noop}
					onDeny={noop}
					busy={false}
				/>
			)),
		],
		paired: [...nativeRows, ...moonlightRows].map(pairedRow),
		pairedState: listed,
	},
} satisfies Meta<typeof DevicesView>;

export default meta;
type Story = StoryObj<typeof meta>;

/** Knocks first, an armed PIN, then every paired device on both planes. */
export const Armed: Story = {};

/** Nothing waiting, nothing paired: one line. */
export const Empty: Story = {
	args: { waiting: [], paired: [], pairedState: { ...listed, empty: true } },
};

/** Two invites: one with a friend in it and a device that asks to join, one whose server is silent. */
export const Invites: Story = {
	args: {
		actions: (
			<>
				<Button>Pair a device</Button>
				<InviteButton disabled={false} onClick={noop} />
			</>
		),
		waiting: [],
		invites: inviteList.invites.map((invite) => (
			<InviteRow
				key={invite.id}
				invite={invite}
				own={false}
				nowUnix={accessNowUnix}
				busy={false}
				answering={null}
				onAnswer={noop}
				onClose={noop}
			/>
		)),
	},
};

const [asked] = inviteList.invites as [InviteInfo];
/** Open until 2100: the sheet reads the real clock, and shows an ended invite without its link. */
const waiting: InviteInfo = {
	...asked,
	expires_unix: 4_102_444_800,
	knocks: [],
	devices: [],
};
const [knock] = asked.knocks as [InviteKnock];
const second: InviteKnock = {
	...knock,
	id: "1f22a0b7",
	name: "Mia's iPad",
	platform: "ios",
	code: "90D1 77E2 C5A8 13FF",
};

/** The invite sheet over `invite`, or on its form, with what a friend would see now. */
const inviteSheet = (
	invite: InviteInfo | null,
	list: Partial<InviteList> = {},
	shared: SharedScreen = { kind: "monitor", label: "Dell U2723QE" },
) => (
	<Seeded
		data={[
			[
				getGetDisplayStateQueryKey(),
				{ displays: [], shared_screen: shared } satisfies DisplayStateResponse,
			],
		]}
	>
		<InviteSheet
			open
			list={{ ...inviteList, invites: invite ? [invite] : [], ...list }}
			invite={invite}
			onInvite={noop}
			onClose={noop}
		/>
	</Seeded>
);

const inDialog = (children: ReactNode) => (
	<Dialog open>
		<DialogContent className="max-w-xl">{children}</DialogContent>
	</Dialog>
);

/** The first invite asks which server to use, with neither option picked. */
export const InviteChoice: Story = {
	render: () => inviteSheet(null, { server: null }),
};

/** With a server chosen: the defaults on one line, and the console password. */
export const InviteCreate: Story = { render: () => inviteSheet(null) };

/** **Change** opens the controls in the line's place. */
export const InviteCreateChanged: Story = {
	render: () =>
		inDialog(
			<Step title={m.invite_title()} body={m.invite_form_body()}>
				<InviteForm
					onCreate={noop}
					onCancel={noop}
					isPending={false}
					failure={null}
					error={null}
					changing
				/>
			</Step>,
		),
};

/** The link, what the friend would see, and the wait for a device. */
export const InviteSend: Story = { render: () => inviteSheet(waiting) };

/** Nothing streams and no monitor is on. */
export const InviteSendNew: Story = {
	render: () => inviteSheet(waiting, {}, { kind: "new" }),
};

/** An operator's own server gives two links, and this one doesn't answer. */
export const InviteSendOwnServer: Story = {
	render: () =>
		inviteSheet(
			{ ...waiting, state: "no_answer" },
			{ server: "invite.example.org" },
			{ kind: "stream", label: "Living room TV" },
		),
};

/** The invite ran out, or was closed elsewhere, while its link was on screen. */
export const InviteOver: Story = {
	render: () => inviteSheet(waiting, { invites: [] }),
};

/** A device asks: the sheet moves on to it by itself. */
export const InviteApprove: Story = {
	render: () => inviteSheet({ ...waiting, knocks: [knock] }),
};

/** Two devices ask at once. */
export const InviteApproveTwo: Story = {
	render: () => inviteSheet({ ...waiting, knocks: [knock, second] }),
};

/** Approved, and on its way. */
export const InviteApproved: Story = {
	render: () =>
		inDialog(
			<GuestView
				name="toms-deck"
				sees={null}
				access={
					<AccessChip
						grants={PRESET_CONTROLLER}
						expiresUnix={accessNowUnix + 23 * 3600}
						nowUnix={accessNowUnix}
					/>
				}
				onAnother={noop}
				onDone={noop}
			/>,
		),
};

/** Connected, with what the device sees and its access. */
export const InviteConnected: Story = {
	render: () =>
		inDialog(
			<GuestView
				name="toms-deck"
				sees={m.invite_connected_monitor({ device: "toms-deck" })}
				access={
					<AccessChip
						grants={PRESET_CONTROLLER}
						expiresUnix={accessNowUnix + 23 * 3600}
						nowUnix={accessNowUnix}
					/>
				}
				onEditAccess={noop}
				onAnother={noop}
				onDone={noop}
			/>,
		),
};

/** The invite sheet is closed: the same request opens over whatever page is on screen. */
export const InviteRequestDialog: Story = {
	args: { waiting: [] },
	render: (args) => (
		<>
			<DevicesView {...args} />
			<RequestDialog
				hidden={false}
				invites={[{ ...waiting, knocks: [knock] }]}
				later={[]}
				onLater={noop}
				onInvite={noop}
			/>
		</>
	),
};

const moonlight = (
	<MoonlightPairing
		pairing={{ data: pairingIdle, ...idle }}
		pin=""
		onPinChange={noop}
		label=""
		onLabelChange={noop}
		password=""
		onPasswordChange={noop}
		failure={null}
		target=""
		onTargetChange={noop}
		onSubmit={noop}
		isSubmitting={false}
		isSuccess={false}
		isError={false}
	/>
);

/** The Pair sheet: access for the next device, the console password, and the Moonlight step. */
export const PairSheetArm: Story = {
	render: () => (
		<PairSheet
			open
			onOpenChange={noop}
			pairing={pairing(null)}
			boundTo={null}
			onClearBound={noop}
			moonlight={moonlight}
			step="app"
			onStep={noop}
		/>
	),
};

/** The PIN the device enters, counting down. */
export const PairSheetPin: Story = {
	render: () => (
		<PairSheet
			open
			onOpenChange={noop}
			pairing={pairing(nativePairArmed.pin ?? "4827")}
			boundTo={null}
			onClearBound={noop}
			step="app"
			onStep={noop}
		/>
	),
};

/** GameStream on: the sheet's second step takes a Moonlight client's PIN. */
export const PairSheetMoonlight: Story = {
	render: () => (
		<PairSheet
			open
			onOpenChange={noop}
			pairing={pairing(null)}
			boundTo={null}
			onClearBound={noop}
			moonlight={moonlight}
			step="moonlight"
			onStep={noop}
		/>
	),
};

/** Every Access state at once: full/permanent, a live countdown, a custom mask, an Expired row
 * (kept listed), a host OLDER than the access fields ("—"), and Moonlight's "Always full control". */
export const AccessColumn: Story = {
	args: {
		waiting: [],
		paired: [
			...nativeRows,
			{
				protocol: "native" as const,
				fingerprint:
					"c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00",
				name: "media-remote",
				accessLevel: "custom",
				grants: 0x09, // controller + clipboard
				expiresUnix: accessNowUnix + 26 * 3600,
			},
			{
				protocol: "native" as const,
				fingerprint:
					"0011223344556677889900aabbccddeeff102030405060708090a0b0c0d0e0f0",
				name: "leons-deck",
				accessLevel: "controller",
				grants: 0x01,
				expiresUnix: accessNowUnix - 2 * 3600,
			},
			{
				protocol: "native" as const,
				fingerprint:
					"9f8e7d6c5b4a39281706f5e4d3c2b1a0998877665544332211ffeeddccbbaa00",
				name: "old-host-row",
			},
			...moonlightRows,
		].map(pairedRow),
	},
};
