import type { Meta, StoryObj } from "@storybook/react-vite";
import type { PendingDevice } from "@/api/gen/model/pendingDevice";
import type { RuntimeStatus } from "@/api/gen/model/runtimeStatus";
import { Button } from "@/components/ui/button";
import { ApproveDialog } from "@/sections/Devices/ApproveDialog";
import { PendingRow } from "@/sections/Devices/PendingDevices";
import { DevicesView } from "@/sections/Devices/view";
import { RecentSessionsCard } from "@/sections/Home";
import { SessionRowView } from "@/sections/Home/NowRows";
import { HomeView } from "@/sections/Home/view";
import { lastSession, pendingDevices, statusActive } from "./lib/fixtures";
import { InShell } from "./lib/shell";

/**
 * The scenes the docs site shows. `bun run screenshots:docs` shoots each one in light and dark
 * into `docs-site/public/img/`, named after the story: `Devices` is `console-devices.png`.
 * One household across all of them, and only what the page beside the picture talks about.
 */
const meta: Meta = {
	title: "Docs/Console",
	parameters: { layout: "fullscreen" },
};

export default meta;
type Story = StoryObj;

const noop = () => {};

/** The device that asks to pair in every scene. */
const steamDeck: PendingDevice = {
	...(pendingDevices[0] as PendingDevice),
	name: "Steam Deck",
};

const devices = (
	<DevicesView
		actions={<Button>Pair a device</Button>}
		waiting={[
			<PendingRow
				key={steamDeck.id}
				device={steamDeck}
				onApprove={noop}
				onArmFor={noop}
				onDeny={noop}
				busy={false}
			/>,
		]}
		paired={[]}
		pairedState={{ loading: false, empty: true, refetch: noop }}
	/>
);

/** A first device asked to pair: it waits with Approve beside it, and nothing is paired yet. */
export const Devices: Story = {
	render: () => <InShell path="/devices">{devices}</InShell>,
};

/** Approve, clicked: name, access, expiry and the console password. */
export const ApproveDevice: Story = {
	render: () => (
		<ApproveDialog
			device={steamDeck}
			onCancel={noop}
			onApprove={noop}
			isPending={false}
			failure={null}
		/>
	),
};

/** One device streaming a game. */
const streaming: RuntimeStatus = {
	...statusActive,
	active_sessions: 1,
	sessions: statusActive.sessions.slice(0, 1).map((s) => ({
		...s,
		client_name: "Living Room TV",
		profile: undefined,
		mode: "3840x2160@120",
		pads: [0],
	})),
	session: { width: 3840, height: 2160, fps: 120 },
	stream: statusActive.stream && {
		...statusActive.stream,
		width: 3840,
		height: 2160,
		fps: 120,
		bitrate_kbps: 60_000,
	},
	games: statusActive.games.map((g) => ({ ...g, client: "Living Room TV" })),
};

/** Home while a device streams: the game, the stream's mode, and the last stream below. */
export const Home: Story = {
	render: () => (
		<InShell path="/">
			<HomeView
				status={{ data: streaming, isLoading: false, error: null }}
				live
				now={streaming.sessions.map((row) => (
					<SessionRowView
						key={row.id}
						row={row}
						game={streaming.games.find((g) => g.session_id === row.id)}
						stream={streaming.stream}
						info={streaming.session}
						sharedWith={[]}
						onStop={noop}
						onMute={noop}
						onAccess={noop}
						onPlayer={noop}
						busy={false}
					/>
				))}
				sessions={
					<RecentSessionsCard
						past={[
							{ sessions: [{ ...lastSession, client_name: "MacBook Air" }] },
						]}
					/>
				}
			/>
		</InShell>
	),
};
