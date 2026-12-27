// The launcher accounts a profile plays as. The box's library holds the choice, like the age limit.
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { type FC, useId } from "react";
import {
	getGetLibraryAccountsQueryKey,
	useChooseLibraryAccounts,
	useGetLibraryAccounts,
} from "@/api/gen/library/library";
import type { ProfileAdmin } from "@/api/gen/model/profileAdmin";
import type { SourceAccounts } from "@/api/gen/model/sourceAccounts";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";
import { refreshLibrary } from "../Library/helpers";

/**
 * **Launcher accounts** in a profile's edit dialog. It saves as it is picked. The host answers
 * with no source for a profile whose own desktop has sign-ins of its own.
 */
export const AccountsPreference: FC<{ profile: ProfileAdmin }> = ({
	profile,
}) => {
	const qc = useQueryClient();
	const as = { as: profile.id };
	const q = useGetLibraryAccounts(as);
	const save = useChooseLibraryAccounts();
	const onChoose = (source: string, chosen: string[]) =>
		save.mutate(
			{ source, data: { chosen }, params: as },
			{
				onSuccess: (next) => {
					qc.setQueryData(getGetLibraryAccountsQueryKey(as), next);
					void refreshLibrary(qc);
				},
				onError: (e) =>
					toast.error(apiErrorMessage(e) ?? m.profiles_accounts_failed()),
			},
		);
	return (
		<AccountsView
			sources={q.data ?? []}
			error={q.error ? (apiErrorMessage(q.error) ?? m.common_error()) : null}
			onRetry={() => void q.refetch()}
			busy={save.isPending}
			onChoose={onChoose}
		/>
	);
};

/** Nothing while no launcher has a second account: there is nothing to choose. */
export const AccountsView: FC<{
	sources: SourceAccounts[];
	error: string | null;
	onRetry: () => void;
	busy: boolean;
	/** The account ids to play as; none is every account. */
	onChoose: (source: string, chosen: string[]) => void;
}> = ({ sources, error, onRetry, busy, onChoose }) => {
	const several = sources.filter((s) => s.accounts.length > 1);
	if (!error && several.length === 0) return null;
	return (
		<div className="space-y-2">
			<h3 className="text-sm font-medium">{m.profiles_accounts()}</h3>
			{error ? (
				<div role="alert" className="space-y-2">
					<p className="text-sm text-destructive">{error}</p>
					<Button type="button" variant="outline" size="sm" onClick={onRetry}>
						{m.common_retry()}
					</Button>
				</div>
			) : (
				<>
					{several.map((s) => (
						<SourceChoice
							key={s.source}
							source={s}
							busy={busy}
							onChoose={(chosen) => onChoose(s.source, chosen)}
						/>
					))}
					<p className="text-xs text-muted-foreground">
						{m.profiles_accounts_help()}
					</p>
				</>
			)}
		</div>
	);
};

const SourceChoice: FC<{
	source: SourceAccounts;
	busy: boolean;
	onChoose: (chosen: string[]) => void;
}> = ({ source, busy, onChoose }) => {
	const { label, accounts, chosen } = source;
	return (
		<fieldset className="space-y-2">
			<legend className="mb-2 text-sm text-muted-foreground">{label}</legend>
			<Choice
				label={m.profiles_accounts_all()}
				checked={chosen.length === 0}
				busy={busy}
				// Already every account: unticking it picks nothing.
				onToggle={() => chosen.length > 0 && onChoose([])}
			/>
			{accounts.map((a) => (
				<Choice
					key={a.id}
					label={a.name}
					checked={chosen.includes(a.id)}
					busy={busy}
					onToggle={(on) =>
						onChoose(
							on ? [...chosen, a.id] : chosen.filter((id) => id !== a.id),
						)
					}
				/>
			))}
		</fieldset>
	);
};

const Choice: FC<{
	label: string;
	checked: boolean;
	busy: boolean;
	onToggle: (on: boolean) => void;
}> = ({ label, checked, busy, onToggle }) => {
	const id = useId();
	return (
		<label htmlFor={id} className="flex items-center gap-2 text-sm">
			<Checkbox
				id={id}
				checked={checked}
				disabled={busy}
				onCheckedChange={(on) => onToggle(on === true)}
			/>
			<span className="min-w-0 truncate">{label}</span>
		</label>
	);
};
