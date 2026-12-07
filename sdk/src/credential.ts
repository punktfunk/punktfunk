// What goes in `Authorization`, and how to get it back when the host says 401.
//
// Two kinds of caller reach the management API and they hold different things. A plugin, the
// runner or the console holds a bearer token the host wrote to a file — that is `staticBearer`.
// A browser holds no token and no client certificate; it holds a non-extractable key it paired
// with (ECDSA P-256 or P-384, or ML-DSA-87), and proves that the same way it does on the
// streaming control stream: the host issues a nonce, the key signs it bound to the host's own
// identity, and the exchange returns a short-lived token. That is `deviceKey`.
//
// The seam is deliberately small — a header, and "drop it" — so the HTTP paths on both surfaces
// stay indifferent to which kind they were given. A refresh is the credential's own business.
//
// Platform-neutral. The signing itself is never here: a `Signer` is handed in by whoever owns
// the key, which in a browser is the wasm glue and nowhere else.

import type { Fetch } from "./connection.js";
import { hexToBytes, toBase64, wireSignature } from "./ecdsa.js";

/**
 * Something that can prove a paired device without giving up its key.
 *
 * `spki` is the public half as base64 DER — the bytes the host stored the SHA-256 of at pairing.
 * `sign` returns what WebCrypto returns: raw `r || s` for ECDSA, which the credential converts
 * to the DER the host verifies, or an ML-DSA signature, which goes as it is.
 */
export interface Signer {
	readonly spki: () => Promise<string>;
	readonly sign: (message: Uint8Array) => Promise<Uint8Array>;
}

export interface Credential {
	/** Which kind, for display and for deciding whether a 401 is worth a retry. */
	readonly kind: "bearer" | "device" | "none";
	/** The full `Authorization` value for the next request. May perform an exchange. */
	readonly header: () => Promise<string>;
	/**
	 * The host refused what `header` produced. Forget it; the next `header` re-earns one. A
	 * no-op for a static token, which cannot be re-earned — that is what `kind` tells a retry
	 * loop.
	 */
	readonly invalidate: () => void;
}

/** A token the caller already holds. */
export const staticBearer = (token: string): Credential => ({
	kind: "bearer",
	header: () => Promise.resolve(`Bearer ${token}`),
	invalidate: () => {},
});

/** No token at all: a plugin on its own pipe, where the connection is the credential. */
export const noCredential = (): Credential => ({
	kind: "none",
	header: () => Promise.resolve(""),
	invalidate: () => {},
});

export interface DeviceKeyOptions {
	/** Management API origin, no trailing slash. */
	readonly url: string;
	/**
	 * SHA-256 of the host's long-lived certificate, lowercase hex: what a signature is bound to,
	 * and what pairing stored. Binding to it means a signature made for one host is useless at
	 * another.
	 */
	readonly hostFingerprint: string;
	readonly signer: Signer;
	/**
	 * A P-384 or ML-DSA-87 key to move this device to. Each exchange offers it until the host
	 * keeps it as the device's next key. Every later exchange signs with it, and its first one
	 * makes it the device's key: `signer` stops working at this host.
	 */
	readonly next?: Signer;
	/** The host kept `next`. Sign with it anywhere else this device meets the host. */
	readonly onNextKey?: () => void;
	/** Defaults to `globalThis.fetch`. A CA-pinning fetch goes here where one exists. */
	readonly fetch?: Fetch;
	/** Seconds before expiry at which the token is treated as gone. Default 60. */
	readonly renewMarginSeconds?: number;
}

/** Domain separation for the device signature: `punktfunk_core::quic::AUTH_SIG_CONTEXT`. */
export const DEVICE_AUTH_CONTEXT = "punktfunk-device-auth-v1:";

/**
 * The exact bytes a device signature covers: context, the channel, then the nonce.
 *
 * The same construction as `punktfunk_core::quic::auth_signed_message`, which is what the host
 * verifies against. Both halves have to agree byte for byte, so this is the one place the SDK
 * writes it and `credential.test.ts` pins its layout and context.
 */
export const signedMessage = (
	hostFingerprintHex: string,
	nonceHex: string,
): Uint8Array => {
	const ctx = new TextEncoder().encode(DEVICE_AUTH_CONTEXT);
	const binding = hexToBytes(hostFingerprintHex);
	const nonce = hexToBytes(nonceHex);
	if (binding.length !== 32 || nonce.length !== 32) {
		throw new Error("the binding and the nonce are 32 bytes each");
	}
	const out = new Uint8Array(ctx.length + 64);
	out.set(ctx, 0);
	out.set(binding, ctx.length);
	out.set(nonce, ctx.length + 32);
	return out;
};

/**
 * Thrown by `deviceKey` when the host will not exchange. For an unknown device, a stale nonce
 * or a bad signature the host deliberately does not say which, and `code` is undefined. A key
 * that signed correctly hears why: `device_key_moved` (the device moved to a newer key),
 * `device_access_expired` (its access ended) or `device_key_retired` (the host no longer accepts
 * this kind of key). Only the last and an uncoded refusal mean pairing again.
 */
export class DeviceRefused extends Error {
	constructor(
		readonly status: number,
		readonly code?: string,
	) {
		super(
			code === "device_access_expired"
				? "this device's access to the host ended"
				: code === "device_key_moved"
					? "this device moved to a newer key that is not loaded here"
					: status === 401
						? "this host no longer accepts this device — pair again"
						: `the device token exchange failed (${status})`,
		);
		this.name = "DeviceRefused";
	}
}

/** The `code` of a refused exchange's `ApiError` body, when the host sent one. */
const refusalCode = async (res: Response): Promise<string | undefined> => {
	const body = (await res.json().catch(() => undefined)) as
		| { code?: unknown }
		| undefined;
	return typeof body?.code === "string" ? body.code : undefined;
};

/**
 * A paired device key, exchanged for a short-lived token and renewed when the host stops
 * accepting one.
 *
 * The token is held here and nowhere else: it is authority, and one place to drop it is the
 * point. A burst of calls shares one exchange instead of running one each. With `next`, both
 * keys sign the same message in one exchange, so the host learns the next key from a device it
 * already trusts.
 */
export const deviceKey = (opts: DeviceKeyOptions): Credential => {
	const doFetch: Fetch = opts.fetch ?? ((i, init) => globalThis.fetch(i, init));
	const margin = opts.renewMarginSeconds ?? 60;
	let token: string | null = null;
	let expiresAt = 0;
	let pending: Promise<string> | null = null;
	let signer = opts.signer;
	let offered = opts.next;

	/** One exchange: `by` signs a fresh nonce, and `next` rides along as the next key. */
	const attempt = async (by: Signer, next: Signer | undefined) => {
		const challenge = await doFetch(`${opts.url}/api/v1/auth/device/challenge`, {
			method: "POST",
			cache: "no-store",
		});
		if (!challenge.ok) throw new DeviceRefused(challenge.status);
		const { nonce } = (await challenge.json()) as { nonce: string };

		const message = signedMessage(opts.hostFingerprint, nonce);
		const proof = async (signer: Signer) => ({
			device_key: await signer.spki(),
			signature: toBase64(wireSignature(await signer.sign(message))),
		});
		const res = await doFetch(`${opts.url}/api/v1/auth/device/token`, {
			method: "POST",
			cache: "no-store",
			headers: { "content-type": "application/json" },
			body: JSON.stringify({
				...(await proof(by)),
				nonce,
				next_key: next ? await proof(next) : undefined,
			}),
		});
		if (!res.ok) throw new DeviceRefused(res.status, await refusalCode(res));
		return (await res.json()) as {
			token: string;
			expires_at: number;
			next_key?: boolean;
		};
	};

	const exchange = async (): Promise<string> => {
		const next = offered;
		let moved = false;
		const grant = await attempt(signer, next).catch((e: unknown) => {
			if (!(e instanceof DeviceRefused) || e.status !== 401) throw e;
			// Another tab already moved this device to the offered key: sign with it. A
			// refusal with no code may be a nonce the host lost in a restart: ask once more.
			moved = e.code === "device_key_moved" && next !== undefined;
			if (e.code !== undefined && !moved) throw e;
			if (!moved || !next) return attempt(signer, next);
			// An uncoded refusal of the next key says less than the host's first answer did.
			return attempt(next, undefined).catch((again: unknown) => {
				const uncoded = again instanceof DeviceRefused && again.status === 401 && !again.code;
				throw uncoded ? e : again;
			});
		});
		token = grant.token;
		expiresAt = grant.expires_at;
		if (next && (moved || grant.next_key)) {
			signer = next;
			offered = undefined;
			opts.onNextKey?.();
		}
		return grant.token;
	};

	const current = (): Promise<string> => {
		if (token && Date.now() / 1000 < expiresAt - margin) {
			return Promise.resolve(token);
		}
		pending ??= exchange().finally(() => {
			pending = null;
		});
		return pending;
	};

	return {
		kind: "device",
		header: async () => `Bearer ${await current()}`,
		invalidate: () => {
			token = null;
			expiresAt = 0;
		},
	};
};
