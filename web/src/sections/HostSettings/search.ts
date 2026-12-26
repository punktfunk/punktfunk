// The search of Host → Settings: what a row is found by.
import { createContext } from "react";

/** What the search field holds, trimmed and lowercased; empty shows every row. */
export const SettingsSearch = createContext("");

/** Whether the search `q` finds a row by one of the texts it renders. */
export const found = (texts: string[], q: string): boolean =>
	texts.some((s) => s.toLowerCase().includes(q));
