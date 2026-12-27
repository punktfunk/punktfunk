import type { Meta, StoryObj } from "@storybook/react-vite";
import { useState } from "react";
import { userEvent, within } from "storybook/test";
import { getListActionsQueryKey } from "@/api/gen/actions/actions";
import { getGetDisplayStateQueryKey } from "@/api/gen/display/display";
import { getGetStatusQueryKey } from "@/api/gen/host/host";
import { getStatsCaptureStatusQueryKey } from "@/api/gen/stats/stats";
import { getGetUpdateStatusQueryKey } from "@/api/gen/update/update";
import { CommandPalette } from "@/components/command-palette";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages";
import { statsStatusIdle, statusActive } from "./lib/fixtures";
import { Routed } from "./lib/routed";
import { Seeded } from "./lib/seeded";

function Harness() {
	const [open, setOpen] = useState(true);
	return (
		<>
			<Button onClick={() => setOpen(true)}>{m.palette_search()}</Button>
			<CommandPalette open={open} onOpenChange={setOpen} />
		</>
	);
}

/** ⌘K while a device streams, a screen is kept and Punktfunk can restart itself. */
const meta = {
	title: "Shell/Command palette",
	component: Harness,
	parameters: { layout: "fullscreen" },
	render: () => (
		<Routed>
			<Seeded
				data={[
					[getGetStatusQueryKey(), statusActive],
					[getStatsCaptureStatusQueryKey(), statsStatusIdle],
					[
						getGetDisplayStateQueryKey(),
						{ displays: [{ state: "lingering", slot: 1 }] },
					],
					[
						getGetUpdateStatusQueryKey(),
						{ check_disabled: false, available: false },
					],
					[
						getListActionsQueryKey(),
						{
							actions: [
								{
									id: "host.restart",
									title: "Restart Punktfunk",
									group: "host",
									danger: true,
									available: true,
									permitted: true,
								},
							],
						},
					],
				]}
			>
				<Harness />
			</Seeded>
		</Routed>
	),
} satisfies Meta<typeof Harness>;

export default meta;
type Story = StoryObj<typeof meta>;

export const Default: Story = {};

/** The actions, as far down as the list scrolls for them. */
export const Actions: Story = {
	play: async () => {
		const row = await within(document.body).findByText(m.action_logout());
		row.scrollIntoView({ block: "end" });
	},
};

/** The restart's password dialog, over a palette that has closed. */
export const Restart: Story = {
	play: async () => {
		await userEvent.click(
			await within(document.body).findByText(m.host_power_restart_service()),
		);
	},
};
