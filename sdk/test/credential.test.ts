// The device credential, end to end against a stub host — and the one thing that must never
// drift: the bytes a signature covers, which the real host verifies with
// `punktfunk_core::quic::auth_signed_message`.

import { describe, expect, it } from "bun:test";
import {
	DEVICE_AUTH_CONTEXT,
	DeviceRefused,
	deviceKey,
	type Signer,
	signedMessage,
	staticBearer,
} from "../src/credential.js";
import { derToRaw, fromBase64, rawToDer, wireSignature } from "../src/ecdsa.js";
import { httpRequest } from "../src/http.js";
import { connection, type Fetch } from "../src/connection.js";

/** A signer that records what it was asked to sign and returns a recognisable raw signature. */
const recordingSigner = (): Signer & { signed: Uint8Array[] } => {
	const signed: Uint8Array[] = [];
	return {
		signed,
		spki: () => Promise.resolve("c3BraQ=="), // "spki"
		sign: (m) => {
			signed.push(m);
			return Promise.resolve(new Uint8Array(64).fill(0x11));
		},
	};
};

/**
 * A host that hands out nonces, accepts exactly one exchange per nonce, and can be told to
 * start refusing tokens — which is what a restart looks like from the outside.
 */
const stubHost = () => {
	const nonces = new Set<string>();
	let issued = 0;
	let live = new Set<string>();
	let calls: string[] = [];
	const fetchImpl: Fetch = async (input, init) => {
		const url = String(input);
		const method = init?.method ?? "GET";
		calls.push(`${method} ${new URL(url).pathname}`);
		if (url.endsWith("/auth/device/challenge")) {
			const nonce = (issued++).toString(16).padStart(64, "0");
			nonces.add(nonce);
			return Response.json({ nonce, expires_in: 60 });
		}
		if (url.endsWith("/auth/device/token")) {
			const body = JSON.parse(String(init?.body)) as {
				nonce: string;
				signature: string;
				device_key: string;
			};
			if (!nonces.delete(body.nonce)) return Response.json({ error: "no" }, { status: 401 });
			// The host takes DER; a raw signature must have been converted on the way here.
			expect(() => derToRaw(fromBase64(body.signature))).not.toThrow();
			const token = `tok-${issued}`;
			live.add(token);
			return Response.json({ token, expires_at: Math.floor(Date.now() / 1000) + 3600, fingerprint: "fp" });
		}
		const auth = (init?.headers as Record<string, string>)?.authorization ?? "";
		const token = auth.replace(/^Bearer /, "");
		if (!live.has(token)) return Response.json({ error: "unauthorized" }, { status: 401 });
		return Response.json({ ok: true, path: new URL(url).pathname });
	};
	return {
		fetch: fetchImpl,
		/** Forget every token, as a restarted host does. */
		restart: () => {
			live = new Set();
		},
		calls: () => calls,
		reset: () => {
			calls = [];
		},
	};
};

describe("signedMessage", () => {
	it("is context, then the 32-byte binding, then the 32-byte nonce", () => {
		const m = signedMessage("aa".repeat(32), "bb".repeat(32));
		const ctx = new TextEncoder().encode(DEVICE_AUTH_CONTEXT);
		expect(m.length).toBe(ctx.length + 64);
		expect(Array.from(m.subarray(0, ctx.length))).toEqual(Array.from(ctx));
		expect(m[ctx.length]).toBe(0xaa);
		expect(m[ctx.length + 32]).toBe(0xbb);
		// Pinned against the host: `punktfunk_core::quic::AUTH_SIG_CONTEXT` is exactly this.
		expect(DEVICE_AUTH_CONTEXT).toBe("punktfunk-device-auth-v1:");
	});

	it("refuses anything that is not two 32-byte values", () => {
		expect(() => signedMessage("aa", "bb".repeat(32))).toThrow();
		expect(() => signedMessage("aa".repeat(32), "")).toThrow();
	});
});

describe("ecdsa", () => {
	it("raw and DER round-trip, including the sign-padding cases", () => {
		for (const size of [32, 48]) {
			for (const raw of [
				new Uint8Array(2 * size).fill(0x11),
				new Uint8Array(2 * size).fill(0xff), // both halves need a pad
				new Uint8Array(2 * size), // zero
				Uint8Array.from({ length: 2 * size }, (_, i) => i), // r starts 0x00, s does not
			]) {
				const der = rawToDer(raw);
				expect(der[0]).toBe(0x30);
				expect(der[1]).toBe(der.length - 2);
				expect(Array.from(derToRaw(der, size))).toEqual(Array.from(raw));
			}
		}
		// A P-384 integer does not fit a P-256 signature.
		expect(() => derToRaw(rawToDer(new Uint8Array(96).fill(0x11)))).toThrow();
		expect(() => rawToDer(new Uint8Array(65))).toThrow();
	});

	it("sends ECDSA as DER and an ML-DSA signature as it is", () => {
		expect(wireSignature(new Uint8Array(96).fill(0x11))[0]).toBe(0x30);
		const mldsa = new Uint8Array(4627).fill(0x11);
		expect(wireSignature(mldsa)).toBe(mldsa);
	});
});

describe("deviceKey", () => {
	it("exchanges once, then reuses the token", async () => {
		const host = stubHost();
		const signer = recordingSigner();
		const cred = deviceKey({ url: "https://h", hostFingerprint: "cd".repeat(32), signer, fetch: host.fetch });

		const a = await cred.header();
		const b = await cred.header();
		expect(a).toBe(b);
		expect(a.startsWith("Bearer tok-")).toBe(true);
		expect(host.calls()).toEqual(["POST /api/v1/auth/device/challenge", "POST /api/v1/auth/device/token"]);
		// What it signed is the host's message over the binding it was given.
		expect(Array.from(signer.signed[0]!)).toEqual(Array.from(signedMessage("cd".repeat(32), "0".repeat(64))));
	});

	it("runs one exchange for a burst of callers", async () => {
		const host = stubHost();
		const cred = deviceKey({ url: "https://h", hostFingerprint: "cd".repeat(32), signer: recordingSigner(), fetch: host.fetch });
		const headers = await Promise.all([cred.header(), cred.header(), cred.header()]);
		expect(new Set(headers).size).toBe(1);
		expect(host.calls().filter((c) => c.endsWith("/token"))).toHaveLength(1);
	});

	it("offers the next key signed over the same message, and says when the host kept it", async () => {
		const sent: Record<string, unknown>[] = [];
		const signer = recordingSigner();
		const next: Signer = {
			spki: () => Promise.resolve("bmV4dA=="), // "next"
			sign: () => Promise.resolve(new Uint8Array(96).fill(0x22)),
		};
		let kept = 0;
		const cred = deviceKey({
			url: "https://h",
			hostFingerprint: "cd".repeat(32),
			signer,
			next,
			onNextKey: () => kept++,
			fetch: async (i, init) => {
				if (String(i).endsWith("/challenge")) return Response.json({ nonce: "ab".repeat(32) });
				sent.push(JSON.parse(String(init?.body)));
				return Response.json({ token: "t", expires_at: 0, fingerprint: "fp", next_key: true });
			},
		});
		await cred.header();
		const offer = sent[0]?.next_key as { device_key: string; signature: string };
		expect(offer.device_key).toBe("bmV4dA==");
		expect(Array.from(derToRaw(fromBase64(offer.signature), 48))).toEqual(Array(96).fill(0x22));
		expect(Array.from(signer.signed[0]!)).toEqual(Array.from(signedMessage("cd".repeat(32), "ab".repeat(32))));
		expect(kept).toBe(1);

		// The next exchange signs with the kept key alone.
		cred.invalidate();
		await cred.header();
		expect(sent[1]?.device_key).toBe("bmV4dA==");
		expect(sent[1]?.next_key).toBeUndefined();
		expect(signer.signed).toHaveLength(1);
		expect(kept).toBe(1);
	});

	it("signs with the offered key once the host says the device moved to it", async () => {
		const sent: Record<string, unknown>[] = [];
		const next: Signer = {
			spki: () => Promise.resolve("bmV4dA=="), // "next"
			sign: () => Promise.resolve(new Uint8Array(96).fill(0x22)),
		};
		let kept = 0;
		const cred = deviceKey({
			url: "https://h",
			hostFingerprint: "cd".repeat(32),
			signer: recordingSigner(),
			next,
			onNextKey: () => kept++,
			fetch: async (i, init) => {
				if (String(i).endsWith("/challenge")) return Response.json({ nonce: "ab".repeat(32) });
				const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
				sent.push(body);
				if (body.device_key !== "bmV4dA==") {
					return Response.json({ error: "moved", code: "device_key_moved" }, { status: 401 });
				}
				return Response.json({ token: "t", expires_at: 0, fingerprint: "fp" });
			},
		});
		expect(await cred.header()).toBe("Bearer t");
		expect(sent.map((s) => s.device_key)).toEqual(["c3BraQ==", "bmV4dA=="]);
		expect(sent[1]?.next_key).toBeUndefined();
		expect(kept).toBe(1);
	});

	it("keeps the moved answer when the offered key is refused without a code", async () => {
		const next: Signer = {
			spki: () => Promise.resolve("bmV4dA=="),
			sign: () => Promise.resolve(new Uint8Array(96).fill(0x22)),
		};
		const cred = deviceKey({
			url: "https://h",
			hostFingerprint: "cd".repeat(32),
			signer: recordingSigner(),
			next,
			fetch: async (i, init) => {
				if (String(i).endsWith("/challenge")) return Response.json({ nonce: "ab".repeat(32) });
				const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
				if (body.device_key !== "bmV4dA==") {
					return Response.json({ error: "moved", code: "device_key_moved" }, { status: 401 });
				}
				return Response.json({ error: "unknown" }, { status: 401 });
			},
		});
		const refused = await cred.header().catch((e: unknown) => e);
		expect((refused as DeviceRefused).code).toBe("device_key_moved");
	});

	it("says why a key that signed correctly is refused, and asks no second time", async () => {
		let tokens = 0;
		const cred = deviceKey({
			url: "https://h",
			hostFingerprint: "cd".repeat(32),
			signer: recordingSigner(),
			fetch: async (i) => {
				if (String(i).endsWith("/challenge")) return Response.json({ nonce: "ab".repeat(32) });
				tokens++;
				return Response.json({ error: "ended", code: "device_access_expired" }, { status: 401 });
			},
		});
		const refused = await cred.header().catch((e: unknown) => e);
		expect(refused).toBeInstanceOf(DeviceRefused);
		expect((refused as DeviceRefused).code).toBe("device_access_expired");
		expect(tokens).toBe(1);
	});

	it("asks once more when the host lost the nonce", async () => {
		const host = stubHost();
		let challenges = 0;
		const cred = deviceKey({ url: "https://h", hostFingerprint: "cd".repeat(32), signer: recordingSigner(), fetch: async (i, init) => {
			// The first nonce is one the host never issued, as after its restart.
			if (String(i).endsWith("/challenge") && challenges++ === 0) return Response.json({ nonce: "ff".repeat(32) });
			return host.fetch(i, init);
		} });
		expect(await cred.header()).toMatch(/^Bearer tok-/);
		expect(challenges).toBe(2);
	});

	it("surfaces a refusal as DeviceRefused with the host's message", async () => {
		const host = stubHost();
		const signer = recordingSigner();
		// A signer whose nonce the host will not recognise: replay an old one.
		const cred = deviceKey({ url: "https://h", hostFingerprint: "cd".repeat(32), signer, fetch: async (i, init) => {
			if (String(i).endsWith("/challenge")) return Response.json({ nonce: "ff".repeat(32), expires_in: 60 });
			return host.fetch(i, init);
		} });
		await expect(cred.header()).rejects.toBeInstanceOf(DeviceRefused);
		await expect(cred.header()).rejects.toThrow(/pair again/);
	});
});

describe("httpRequest over a credential", () => {
	it("re-earns a device token once when the host has forgotten it", async () => {
		const host = stubHost();
		const conn = connection({
			url: "https://h",
			credential: deviceKey({ url: "https://h", hostFingerprint: "cd".repeat(32), signer: recordingSigner(), fetch: host.fetch }),
			fetch: host.fetch,
		});
		expect(await httpRequest(conn, "GET", "/library")).toEqual({ ok: true, path: "/api/v1/library" });

		host.restart();
		host.reset();
		expect(await httpRequest(conn, "GET", "/status")).toEqual({ ok: true, path: "/api/v1/status" });
		// The 401, a fresh exchange, then the retry — and nothing more.
		expect(host.calls()).toEqual([
			"GET /api/v1/status",
			"POST /api/v1/auth/device/challenge",
			"POST /api/v1/auth/device/token",
			"GET /api/v1/status",
		]);
	});

	it("does not retry a static bearer, which cannot be re-earned", async () => {
		const host = stubHost();
		const conn = connection({ url: "https://h", credential: staticBearer("nope"), fetch: host.fetch });
		host.reset();
		await expect(httpRequest(conn, "GET", "/library")).rejects.toThrow();
		expect(host.calls()).toEqual(["GET /api/v1/library"]);
	});
});
