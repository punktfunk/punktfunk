import type { Meta, StoryObj } from "@storybook/react-vite";
import type { RuntimeView } from "@/api/gen/model";
import { getGetPluginRuntimeQueryKey } from "@/api/gen/store/store";
import { RunnerBanner, RunnerCard } from "@/sections/Store/Runner";
import { Seeded } from "./lib/seeded";

// The plugin runner's card below the installed list, and the banner at the top of Browse and
// Installed. The banner reads the runtime query, which each story seeds.

const meta = {
	title: "Store/Runner",
	parameters: { layout: "padded" },
} satisfies Meta;

export default meta;
type Story = StoryObj<typeof meta>;

const RUNNING: RuntimeView = {
	installed: true,
	enabled: true,
	running: true,
	unit: "punktfunk-scripting.service",
	principal: "punktfunk",
};

/** Running: the switch and help line, with the service details folded under Details. */
export const CardFolded: Story = {
	render: () => (
		<div className="max-w-3xl">
			<RunnerCard status={RUNNING} busy={false} onToggle={() => {}} />
		</div>
	),
};

const banner = (status: RuntimeView): Story => ({
	render: () => (
		<Seeded data={[[getGetPluginRuntimeQueryKey(), status]]}>
			<RunnerBanner />
		</Seeded>
	),
});

/** Installed but switched off: the banner offers Enable runner. */
export const BannerOff = banner({
	...RUNNING,
	enabled: false,
	running: false,
});

/** Not installed: the banner says so, with no button to press. */
export const BannerMissing = banner({
	installed: false,
	enabled: false,
	running: false,
	unit: "punktfunk-scripting.service",
});
