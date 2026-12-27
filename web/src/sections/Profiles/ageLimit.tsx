// A profile's age limit: the strictest rating its library shows. The box's library holds it, so
// every call goes to the box, which passes it to the owner's host when it is a door.
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import type { FC } from "react";
import {
	getGetAgeLimitQueryKey,
	useGetAgeLimit,
	useSetAgeLimit,
} from "@/api/gen/library/library";
import type { ProfileAdmin } from "@/api/gen/model/profileAdmin";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
	Select,
	SelectContent,
	SelectGroup,
	SelectItem,
	SelectLabel,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { AGE_BOARDS } from "@/lib/age-ratings";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";
import { refreshLibrary } from "../Library/helpers";

/** The `<Select>` value for no limit; a rating is never named this. */
const NONE = "none";

/** The limit beside a profile's name on its card. Nothing without one, or while it loads. */
export const AgeLimitChip: FC<{ profile: ProfileAdmin }> = ({ profile }) => {
	const limit = useGetAgeLimit({ as: profile.id }).data?.limit;
	if (!limit) return null;
	return (
		<Badge
			variant="outline"
			title={m.profiles_age_limit_chip({ rating: limit })}
		>
			<span className="sr-only">{m.profiles_age_limit()}</span>
			{limit}
		</Badge>
	);
};

/** **Age limit** in a profile's edit dialog. It saves as it is picked. */
export const AgeLimitPreference: FC<{ profile: ProfileAdmin }> = ({
	profile,
}) => {
	const qc = useQueryClient();
	const as = { as: profile.id };
	const q = useGetAgeLimit(as);
	const save = useSetAgeLimit();
	const onPick = (value: string) =>
		save.mutate(
			{ data: { limit: value === NONE ? null : value }, params: as },
			{
				onSuccess: (next) => {
					qc.setQueryData(getGetAgeLimitQueryKey(as), next);
					void refreshLibrary(qc);
				},
				onError: (e) =>
					toast.error(apiErrorMessage(e) ?? m.profiles_age_limit_failed()),
			},
		);
	return (
		<AgeLimitView
			name={profile.display_name}
			{...(q.data ? { value: q.data.limit ?? null } : {})}
			error={q.error ? (apiErrorMessage(q.error) ?? m.common_error()) : null}
			onRetry={() => void q.refetch()}
			busy={save.isPending}
			onPick={onPick}
		/>
	);
};

export const AgeLimitView: FC<{
	name: string;
	/** The limit, `null` for none; absent while it loads. */
	value?: string | null;
	error: string | null;
	onRetry: () => void;
	busy: boolean;
	onPick: (value: string) => void;
}> = ({ name, value, error, onRetry, busy, onPick }) => (
	<div className="space-y-2">
		<h3 className="text-sm font-medium">{m.profiles_age_limit()}</h3>
		{error ? (
			<div role="alert" className="space-y-2">
				<p className="text-sm text-destructive">{error}</p>
				<Button type="button" variant="outline" size="sm" onClick={onRetry}>
					{m.common_retry()}
				</Button>
			</div>
		) : (
			<Select
				value={value === undefined ? "" : (value ?? NONE)}
				onValueChange={onPick}
				disabled={busy || value === undefined}
			>
				<SelectTrigger aria-label={m.profiles_age_limit()}>
					<SelectValue placeholder={m.common_loading()} />
				</SelectTrigger>
				<SelectContent>
					<SelectItem value={NONE}>{m.profiles_age_limit_none()}</SelectItem>
					{Object.entries(AGE_BOARDS).map(([board, names]) => (
						<SelectGroup key={board}>
							<SelectLabel>{board}</SelectLabel>
							{names.map((rating) => (
								<SelectItem key={rating} value={rating}>
									{rating}
								</SelectItem>
							))}
						</SelectGroup>
					))}
				</SelectContent>
			</Select>
		)}
		<p className="text-xs text-muted-foreground">
			{m.profiles_age_limit_help({ name })} {m.profiles_age_limit_lock()}
		</p>
	</div>
);
