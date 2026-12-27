import type { Meta, StoryObj } from "@storybook/react-vite";
import type { CatalogEntry } from "@/api/gen/model";
import { InstallDialog } from "@/sections/Store/InstallDialogs";

// The confirmation before a catalog install, straight from a fixture entry: what the catalog
// knows about the package, and the warning an entry from an added source carries.

const ENTRY: CatalogEntry = {
	id: "rom-manager",
	pkg: "@punktfunk/plugin-rom-manager",
	title: "ROM Manager",
	description: "Maps your ROM directories to emulators.",
	author: "unom",
	license: "MIT OR Apache-2.0",
	min_host: "0.15.0",
	reviewed_at: "2026-07-20",
	version: "0.3.2",
	source: "unom",
	tier: "verified",
	platforms: ["linux", "windows"],
	categories: ["library"],
	compatible: true,
	update_available: false,
};

const meta = {
	title: "Store/InstallDialog",
	component: InstallDialog,
	args: { isPending: false, onCancel: () => {}, onConfirm: () => {} },
} satisfies Meta<typeof InstallDialog>;

export default meta;
type Story = StoryObj<typeof meta>;

export const Verified: Story = { args: { entry: ENTRY } };

/** An added catalog can't confer a review, and this one names no license. */
export const External: Story = {
	args: {
		entry: {
			...ENTRY,
			tier: "external",
			source: "community",
			license: null,
			reviewed_at: null,
		},
	},
};

/** A catalog that says nothing more shows nothing more. */
export const NoFacts: Story = {
	args: {
		entry: { ...ENTRY, license: null, min_host: null, reviewed_at: null },
	},
};
