import type { Meta, StoryObj } from "@storybook/react-vite";
import { useEffect } from "react";
import { ApiError } from "@/api/fetcher";
import { linkShut } from "@/api/host-link";
import { AppShell } from "@/components/app-shell";
import { QueryState } from "@/components/query-state";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { InShell } from "./lib/shell";

const unreachable = new ApiError(502, { data: { code: "host_unreachable" } });

const PAGE = (
	<div className="flex flex-col gap-card">
		<h1 className="text-2xl font-semibold">Host</h1>
		{["About", "Encoders"].map((title) => (
			<Card key={title}>
				<CardHeader>
					<CardTitle>{title}</CardTitle>
				</CardHeader>
				<CardContent>
					<QueryState isLoading={false} error={unreachable} refetch={() => {}}>
						{null}
					</QueryState>
				</CardContent>
			</Card>
		))}
	</div>
);

function DownShell() {
	useEffect(linkShut, []);
	return <InShell path="/host">{PAGE}</InShell>;
}

const meta = {
	title: "Shell/HostLink",
	component: AppShell,
	parameters: { layout: "fullscreen" },
	args: { children: null },
} satisfies Meta<typeof AppShell>;

export default meta;
type Story = StoryObj<typeof meta>;

/** The line shows after `DOWN_AFTER_MS`, so capture this one with SETTLE=5000. */
export const Down: Story = {
	render: () => <DownShell />,
};
