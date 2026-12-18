import type { Meta, StoryObj } from "@storybook/react-vite";
import { AppShell } from "@/components/app-shell";
import { InShell } from "./lib/shell";

// The shell's chrome on its own, for designing it offline: no loaders, no data.
function ShellHarness({ initialPath }: { initialPath: string }) {
	return (
		<InShell path={initialPath}>
			<div className="space-y-3">
				<h1 className="text-2xl font-semibold">Dashboard</h1>
				<p className="text-muted-foreground">
					Placeholder content — swap routes from the sidebar to preview the
					active state.
				</p>
			</div>
		</InShell>
	);
}

const meta = {
	title: "Shell/AppShell",
	component: AppShell,
	parameters: { layout: "fullscreen" },
	// AppShell requires `children`; the harness supplies the real content, so this
	// placeholder just satisfies the arg type.
	args: { children: null },
} satisfies Meta<typeof AppShell>;

export default meta;
type Story = StoryObj<typeof meta>;

export const Dashboard: Story = {
	render: () => <ShellHarness initialPath="/" />,
};

export const HostActive: Story = {
	render: () => <ShellHarness initialPath="/host" />,
};
