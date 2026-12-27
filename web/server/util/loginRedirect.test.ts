// The gate sends a signed-out visitor to the login page and keeps the address they asked for.
import { expect, test } from "bun:test";
import { safeNextPath } from "./paths";
import { asDoor, console_, local } from "./person.harness";

asDoor();
const handle = await console_();

test("the login redirect keeps the query, and the target still passes the check", async () => {
	for (const [asked, target] of [
		["/devices?invite", "/devices?invite"],
		["/host?tab=power&x=a%26b", "/host?tab=power&x=a%26b"],
		["/devices", "/devices"],
		// The server folds the slashes, which leaves a path on this console.
		["//evil.example/x?next=1", "/evil.example/x?next=1"],
	] as const) {
		const res = await handle(local(asked, { redirect: "manual" }));
		expect(res.status, asked).toBe(302);
		const to = new URL(res.headers.get("location") ?? "", "http://console");
		expect(to.pathname).toBe("/login");
		expect(safeNextPath(to.searchParams.get("next") ?? undefined)).toBe(target);
	}
});
