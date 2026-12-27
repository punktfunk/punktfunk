import { toast } from "@unom/ui/toast";
import { m } from "@/paraglide/messages";

/** Ends the operator's session, then opens the sign-in page. */
export async function signOut(): Promise<void> {
	try {
		const res = await fetch("/_auth/logout", { method: "POST" });
		if (!res.ok) throw new Error(`logout failed: ${res.status}`);
		window.location.href = "/login";
	} catch {
		// The session likely survives, and /login would only look signed out: stay, so a retry works.
		toast.error(m.settings_logout_failed());
	}
}
