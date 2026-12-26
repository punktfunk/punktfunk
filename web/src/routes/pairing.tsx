import { createFileRoute, redirect } from "@tanstack/react-router";

// The host's tray opens `/pairing` when a device waits for approval; that page is `/devices`.
export const Route = createFileRoute("/pairing")({
	beforeLoad: () => {
		throw redirect({ to: "/devices", replace: true });
	},
});
