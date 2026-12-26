import { expect, test } from "bun:test";
import type { InviteKnock } from "@/api/gen/model/inviteKnock";
import { countedTitle, waitingNames } from "./waiting";

const knock = (name: string, state: string) => ({ name, state }) as InviteKnock;

test("a pairing device and a friend's waiting device both count, an answered one does not", () => {
	expect(
		waitingNames(
			[{ name: "Steam Deck" }],
			[
				{ knocks: [knock("Anna's iPad", "waiting"), knock("Old", "approved")] },
				{ knocks: [] },
			],
		),
	).toEqual(["Steam Deck", "Anna's iPad"]);
	expect(waitingNames(undefined, undefined)).toEqual([]);
});

test("the title carries one count and is plain again at 0", () => {
	expect(countedTitle("Punktfunk", 2)).toBe("(2) Punktfunk");
	expect(countedTitle("(2) Punktfunk", 3)).toBe("(3) Punktfunk");
	expect(countedTitle("(3) Punktfunk", 0)).toBe("Punktfunk");
	expect(countedTitle("Punktfunk", 0)).toBe("Punktfunk");
});
