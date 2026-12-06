// The typed `pf.api.*` surface end to end against a mock host: proves the generated client is
// reachable through the facade — base URL, bearer auth, the CA-pinning fetch injection, and
// schema decode all wired. (The event stream is covered by surfaces.test.ts.)
import { describe, expect, test } from "bun:test";
import { connect } from "../src/index.js";

const TOKEN = "test-token";

const mockHost = () =>
	Bun.serve({
		port: 0,
		fetch(req) {
			const url = new URL(req.url);
			if (req.headers.get("authorization") !== `Bearer ${TOKEN}`) {
				return Response.json({ error: "invalid credentials" }, { status: 401 });
			}
			switch (url.pathname) {
				case "/api/v1/host":
					return Response.json({ hostname: "mock" }); // connect() probe (undecoded)
				case "/api/v1/clients":
					return Response.json([
						{ fingerprint: "abc123", subject: "CN=Living Room TV" },
					]);
				case "/api/v1/session":
					// stopSession → 204 No Content (idempotent).
					return new Response(null, { status: 204 });
				default:
					return Response.json({ error: "not found" }, { status: 404 });
			}
		},
	});

describe("typed api surface", () => {
	test("pf.api.* returns decoded, typed results", async () => {
		const server = mockHost();
		try {
			const pf = await connect({
				url: `http://127.0.0.1:${server.port}`,
				token: TOKEN,
			});

			const clients = await pf.api.listPairedClients();
			expect(clients).toHaveLength(1);
			// Typed field access — no cast.
			expect(clients[0]?.fingerprint).toBe("abc123");
			expect(clients[0]?.subject).toBe("CN=Living Room TV");

			// A 204 endpoint resolves to void, not a thrown "empty body".
			await expect(pf.api.stopSession()).resolves.toBeUndefined();

			pf.close();
		} finally {
			server.stop(true);
		}
	});

	test("a failing call rejects", async () => {
		const server = mockHost();
		try {
			const pf = await connect({
				url: `http://127.0.0.1:${server.port}`,
				token: TOKEN,
			});
			// /api/v1/gpus isn't served → 404 → the endpoint's typed error rejects.
			await expect(pf.api.listGpus()).rejects.toThrow();
			pf.close();
		} finally {
			server.stop(true);
		}
	});

	test("a bare error status keeps its status; a JSON one decodes", async () => {
		const server = Bun.serve({
			port: 0,
			fetch(req) {
				const url = new URL(req.url);
				if (url.pathname === "/api/v1/host") return Response.json({ hostname: "mock" });
				if (url.searchParams.get("as") === "gone") {
					return Response.json({ error: "gone", code: "profile_unknown" }, { status: 404 });
				}
				return new Response(null, { status: 404 });
			},
		});
		try {
			const pf = await connect({ url: `http://127.0.0.1:${server.port}`, token: TOKEN });
			// An older host lacks the paged route, and its bare 404 arrives as that status.
			const bare = await pf.api.getLibraryPage().catch((e) => e);
			expect(bare.response?.status).toBe(404);
			// The route's documented 404 still decodes to its typed error.
			const gone = await pf.api.getLibraryPage({ params: { as: "gone" } }).catch((e) => e);
			expect(gone._tag).toBe("GetLibraryPage404");
			expect(gone.cause.code).toBe("profile_unknown");
			pf.close();
		} finally {
			server.stop(true);
		}
	});
});
