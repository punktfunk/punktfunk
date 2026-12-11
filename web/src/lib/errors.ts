import { ApiError } from "@/api/fetcher";
import { apiText } from "@/lib/host-messages";
import { m } from "@/paraglide/messages";

/** The body of a failed host call: the `ApiError` envelope, or the BFF's own thrown refusal. */
type Body = {
	error?: unknown;
	code?: unknown;
	params?: Record<string, string> | null;
	statusMessage?: string;
	/** A refusal the BFF threw carries its own `code` here. */
	data?: { code?: unknown } | null;
};

/** The host's `code` of a failed call: what the console tests, never the sentence. */
export function apiErrorCode(err: unknown): string | undefined {
	if (!(err instanceof ApiError)) return undefined;
	const code = (err.data as Body | undefined)?.code;
	return typeof code === "string" ? code : undefined;
}

/** The console's words for each `data.code` its own server throws. */
const REFUSALS: Record<string, () => string> = {
	host_unreachable: m.refusal_host_unreachable,
	host_token_missing: m.refusal_host_token_missing,
	host_token_rejected: m.refusal_host_token_rejected,
	auth_not_configured: m.refusal_auth_not_configured,
};

/**
 * The server's message from a thrown `ApiError`, for inline display. The host's `code` and
 * `params` come first, worded as `apierr_<code>` in the console's language. A refusal the BFF
 * throws through h3 (whose body carries `error: true`) is worded from its `data.code`
 * (`REFUSALS`), else its `statusMessage`. Last come the HTTP status text and whatever was thrown.
 */
export function apiErrorMessage(err: unknown): string | undefined {
	if (err instanceof ApiError) {
		const data = err.data as Body | undefined;
		if (typeof data?.error === "string") {
			return apiText(apiErrorCode(err), data.params, data.error);
		}
		const code = data?.data?.code;
		const worded =
			typeof code === "string" && Object.hasOwn(REFUSALS, code)
				? REFUSALS[code]?.()
				: undefined;
		return worded || data?.statusMessage || err.message;
	}
	return err ? String(err) : undefined;
}
