import type { FC } from "react";
import { Label } from "@/components/ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { AGE_BOARDS } from "@/lib/age-ratings";
import { m } from "@/paraglide/messages";
import { useSourceNames } from "../../Sources";
import { Group, ReadRow, TextField } from "../fields";
import type { FormState } from "../model";
import type { TabProps } from "./types";

const META: (keyof FormState)[] = [
	"description",
	"developer",
	"publisher",
	"releaseYear",
	"players",
	"platform",
	"region",
	"genres",
	"tags",
];

/** The `GameMeta` field a form key edits, as `filled` names it. */
const metaField = (key: keyof FormState): string =>
	key === "releaseYear"
		? "release_year"
		: key === "ageRatings"
			? "age_ratings"
			: key;

/** A board's `<Select>` value for no rating; a rating is never named this. */
const UNRATED = "none";

/** One rating a board, each picked from the board's own. */
const AgeRatings: FC<{
	ratings: string[];
	onChange: (ratings: string[]) => void;
	help?: string;
}> = ({ ratings, onChange, help }) => (
	<div className="space-y-2">
		<Label>{m.lib_age_rating()}</Label>
		<div className="grid gap-4 @lg:grid-cols-3">
			{Object.entries(AGE_BOARDS).map(([board, names]) => (
				<Select
					key={board}
					value={ratings.find((r) => names.includes(r)) ?? UNRATED}
					onValueChange={(v) =>
						onChange([
							...ratings.filter((r) => !names.includes(r)),
							...(v === UNRATED ? [] : [v]),
						])
					}
				>
					<SelectTrigger aria-label={`${m.lib_age_rating()}: ${board}`}>
						<SelectValue />
					</SelectTrigger>
					<SelectContent>
						<SelectItem value={UNRATED}>
							{board} – {m.library_age_none()}
						</SelectItem>
						{names.map((rating) => (
							<SelectItem key={rating} value={rating}>
								{rating}
							</SelectItem>
						))}
					</SelectContent>
				</Select>
			))}
		</div>
		{help && <p className="text-xs text-muted-foreground">{help}</p>}
	</div>
);

/** Title and the `GameMeta` fields. A value an Art & Metadata source filled says where it came
 * from; on the operator's own entry it shows as a placeholder until they type their own. */
export const InformationTab: FC<TabProps> = ({
	draft,
	set,
	readOnly,
	entry,
}) => {
	const nameOf = useSourceNames();
	const borrowed = (key: keyof FormState) => {
		const source = entry?.filled?.[metaField(key)];
		if (source === undefined) return undefined;
		const raw = (entry as Record<string, unknown> | null)?.[metaField(key)];
		const value = Array.isArray(raw) ? raw.join(", ") : String(raw ?? "");
		return { source: nameOf(source) ?? source, value };
	};
	const field = (key: keyof FormState, label: string, help?: string) => {
		const from = borrowed(key);
		return {
			id: key,
			value: draft[key] as string,
			onChange: (v: string) => set(key, v),
			readOnly,
			label:
				readOnly && from
					? `${label} · ${m.library_field_from({ source: from.source })}`
					: label,
			help:
				!readOnly && from
					? m.library_field_from_editable({ source: from.source })
					: help,
			placeholder: !readOnly && from ? from.value : undefined,
		};
	};
	const ages = borrowed("ageRatings");
	if (
		readOnly &&
		META.every((k) => draft[k] === "") &&
		draft.ageRatings.length === 0
	) {
		return (
			<Group>
				<p className="text-sm text-muted-foreground">
					{m.library_entry_no_details()}
				</p>
			</Group>
		);
	}
	return (
		<Group>
			{!readOnly && (
				<TextField {...field("title", m.library_field_title())} required />
			)}
			<TextField
				{...field("description", m.library_field_description())}
				multiline
			/>
			{/* Read, the facts sit four across; typed, two fields share a line. */}
			<div
				className={
					readOnly
						? "grid gap-4 @md:grid-cols-2 @3xl:grid-cols-4"
						: "grid gap-4 @lg:grid-cols-2"
				}
			>
				<TextField {...field("developer", m.library_field_developer())} />
				<TextField {...field("publisher", m.library_field_publisher())} />
				{/* `type="number"` over a string: both are optional, and empty means unset. */}
				<TextField
					{...field("releaseYear", m.library_field_release_year())}
					type="number"
				/>
				<TextField
					{...field("players", m.library_field_players())}
					type="number"
				/>
				<TextField
					{...field(
						"platform",
						m.library_field_platform(),
						m.library_field_platform_help(),
					)}
				/>
				<TextField
					{...field(
						"region",
						m.library_field_region(),
						m.library_field_region_help(),
					)}
				/>
				<TextField
					{...field(
						"genres",
						m.library_field_genres(),
						m.library_field_genres_help(),
					)}
				/>
				<TextField
					{...field(
						"tags",
						m.library_field_tags(),
						m.library_field_tags_help(),
					)}
				/>
				{readOnly && (
					<ReadRow
						label={
							ages
								? `${m.lib_age_rating()} · ${m.library_field_from({ source: ages.source })}`
								: m.lib_age_rating()
						}
						value={draft.ageRatings.join(", ")}
					/>
				)}
			</div>
			{!readOnly && (
				<AgeRatings
					ratings={draft.ageRatings}
					onChange={(v) => set("ageRatings", v)}
					{...(ages
						? {
								help: `${ages.value} · ${m.library_field_from_editable({ source: ages.source })}`,
							}
						: {})}
				/>
			)}
		</Group>
	);
};
