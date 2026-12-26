import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { AGE_BOARDS } from "./age-ratings";

test("the boards list every rating the host knows, in its order", () => {
	const raw = readFileSync(
		join(import.meta.dir, "../../../clients/shared/age-rating-vectors.json"),
		"utf8",
	);
	const known = (JSON.parse(raw).ratings as { name: string }[]).map(
		(r) => r.name,
	);
	expect(Object.values(AGE_BOARDS).flat()).toEqual(known);
	for (const [board, names] of Object.entries(AGE_BOARDS))
		expect(names.every((n) => n.startsWith(`${board} `))).toBe(true);
});
