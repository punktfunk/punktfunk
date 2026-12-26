import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { AgeRating } from "../src/wire.js";

test("the kit names every rating the host knows", () => {
	const raw = readFileSync(
		join(import.meta.dir, "../../clients/shared/age-rating-vectors.json"),
		"utf8",
	);
	const known = (JSON.parse(raw).ratings as { name: string }[]).map(
		(r) => r.name,
	);
	expect(AgeRating.literals as readonly string[]).toEqual(known);
});
