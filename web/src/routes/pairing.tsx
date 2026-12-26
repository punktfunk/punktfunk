import { createFileRoute, redirect } from "@tanstack/react-router";

// A tray that an update left running opens `/pairing` for a waiting device; that page is `/devices`.
export const Route = createFileRoute("/pairing")({
	beforeLoad: () => {
		throw redirect({ to: "/devices", replace: true });
	},
});
