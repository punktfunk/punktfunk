import { keepPreviousData } from "@tanstack/react-query";
import { type FC, useEffect, useMemo, useState } from "react";
import { useListPairedClients } from "@/api/gen/clients/clients";
import { useGetHostInfo } from "@/api/gen/host/host";
import { useGetLibraryPage } from "@/api/gen/library/library";
import type { HookEntry } from "@/api/gen/model/hookEntry";
import { useListNativeClients } from "@/api/gen/native/native";
import { useListProfiles } from "@/api/gen/profiles/profiles";
import { useProfileView } from "@/api/seat";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Combobox, type ComboboxOption } from "@/components/ui/combobox";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { InputNumber } from "@/components/ui/input-number";
import { Label } from "@/components/ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { EVENT_KINDS, eventKindLabel } from "@/lib/event-kinds";
import { useDebounced } from "@/lib/use-debounced";
import { m } from "@/paraglide/messages";

const EMPTY: HookEntry = { on: "session.started", run: "" };

// The kinds something waits on, and the words for each wait. The host refuses `hold` on any other.
const HOLDS: Record<string, { label: () => string; help: () => string }> = {
	"game.launching": {
		label: () => m.automation_field_hold(),
		help: () => m.automation_field_hold_help(),
	},
	"host.sleeping": {
		label: () => m.automation_field_hold_sleep(),
		help: () => m.automation_field_hold_sleep_help(),
	},
};

/** As many matches as `Combobox` shows (its default `max`), so the host is asked for no more. */
const SUGGESTIONS = 50;

// Radix reserves the empty string, so "no device filter" needs a value of its own.
const ANY_DEVICE = "any";

/**
 * Add or edit one hook.
 *
 * A hook is either a shell command or a webhook — never both in this form, because "run this AND
 * post that" is two hooks and pretending otherwise makes the failure modes impossible to reason
 * about. The action kind is therefore a choice, not two optional fields.
 */
export const HookForm: FC<{
	/** The hook being edited, `EMPTY`-seeded for a new one, or null when closed. */
	value: HookEntry | null;
	onCancel: () => void;
	onSave: (hook: HookEntry) => void;
}> = ({ value, onCancel, onSave }) => {
	const [draft, setDraft] = useState<HookEntry>(EMPTY);
	const [kind, setKind] = useState<"run" | "webhook">("run");
	const [filtered, setFiltered] = useState(false);

	// Re-seed whenever a different hook is opened (the dialog stays mounted between edits).
	useEffect(() => {
		if (!value) return;
		setDraft(value);
		setKind(value.webhook ? "webhook" : "run");
		setFiltered(!!value.filter);
	}, [value]);

	const set = (patch: Partial<HookEntry>) =>
		setDraft((d) => ({ ...d, ...patch }));

	// The host searches: the field's text goes out once typing pauses and one page of matches
	// comes back. Only while the filter section is open.
	const typed = useDebounced((draft.filter?.app ?? "").trim(), 250);
	const byTitle = useGetLibraryPage(
		{ q: typed, limit: SUGGESTIONS },
		{ query: { enabled: filtered, placeholderData: keepPreviousData } },
	);
	// A stored filter is an id (`steam:570`), which no title contains: ask for it by id too, so
	// the field still shows which game it names.
	const byId = useGetLibraryPage(
		{ id: typed, limit: 1 },
		{ query: { enabled: filtered && typed.includes(":") } },
	);
	// A person's own hooks are theirs alone: no other player, and no box device list to read.
	const person = useProfileView()?.person === true;
	const lists = filtered && !person;
	const clients = useListNativeClients({ query: { enabled: lists } });
	// One list of hooks for the box; a profile narrows one to that player (R9: one profile, none).
	const profiles = useListProfiles({
		query: { enabled: lists, retry: false },
	});
	const players = profiles.data ?? [];
	const moonlight = useListPairedClients({ query: { enabled: lists } });
	const appOptions: ComboboxOption[] = useMemo(
		() =>
			[
				...(byId.data?.items ?? []),
				...(byTitle.data?.items ?? []).filter(
					(g) => g.id !== byId.data?.items[0]?.id,
				),
			].map((g) => ({
				value: g.id,
				label: g.title,
				// Portrait first, header second — the same step-down the library grid does, so a
				// title with only a wide banner still shows its face here.
				image: g.art?.portrait ?? g.art?.header ?? null,
				// Keeps the row height even for a title that ships no art at all.
				fallback: (
					<span className="text-xs font-medium text-muted-foreground">
						{g.title.slice(0, 1).toUpperCase()}
					</span>
				),
			})),
		[byId.data, byTitle.data],
	);
	// Both planes' paired devices, keyed by the certificate — a device name is neither unique
	// nor fixed, so renaming one would otherwise stop its hooks matching. The name is what the
	// operator reads; the fingerprint is what gets stored.
	const deviceOptions = useMemo(
		() => [
			...(clients.data ?? []).map((c) => ({
				fingerprint: c.fingerprint,
				name: c.name,
			})),
			...(moonlight.data ?? []).map((c) => ({
				fingerprint: c.fingerprint,
				name: c.label ?? c.fingerprint.slice(0, 8),
			})),
		],
		[clients.data, moonlight.data],
	);
	// A hook written before device filters keyed on the certificate. Keep its name selectable,
	// so editing anything else here cannot quietly drop the filter.
	const legacyClient = draft.filter?.fingerprint ? null : draft.filter?.client;

	const action = kind === "run" ? (draft.run ?? "") : (draft.webhook ?? "");
	const hold = HOLDS[draft.on.trim()];
	const holds = hold !== undefined && draft.hold === true;
	// The host says whether it can elevate (`null`: never) and whether an administrator allowed
	// it. A stored elevated hook stays visible, so it can be turned back off.
	const elevatedOn = useGetHostInfo().data?.elevated_commands;
	const elevates = kind === "run" && draft.elevated === true;
	const showElevated =
		kind === "run" && (typeof elevatedOn === "boolean" || elevates);
	const ready = draft.on.trim().length > 0 && action.trim().length > 0;

	const commit = () => {
		// Emit exactly one action field, and drop an unticked filter entirely — leaving `{}` behind
		// would read as "filter on nothing" to anyone reading the config file later.
		const out: HookEntry = {
			on: draft.on.trim(),
			...(draft.disabled ? { disabled: true } : {}),
			...(kind === "run"
				? { run: action.trim(), webhook: null }
				: { webhook: action.trim(), run: null }),
			...(filtered && draft.filter ? { filter: draft.filter } : {}),
			...(draft.debounce_ms ? { debounce_ms: draft.debounce_ms } : {}),
			...(draft.timeout_s ? { timeout_s: draft.timeout_s } : {}),
			...(holds ? { hold: true } : {}),
			...(elevates ? { elevated: true } : {}),
			...(kind === "webhook" && draft.hmac_secret_file
				? { hmac_secret_file: draft.hmac_secret_file }
				: {}),
		};
		onSave(out);
	};

	return (
		<Dialog open={value !== null} onOpenChange={(o) => !o && onCancel()}>
			<DialogContent className="max-h-[85vh] max-w-xl overflow-y-auto">
				<DialogHeader>
					<DialogTitle>{m.automation_hook_title()}</DialogTitle>
					<DialogDescription>{m.automation_hook_help()}</DialogDescription>
				</DialogHeader>

				<div className="space-y-2">
					<Label htmlFor="hook-on">{m.automation_field_on()}</Label>
					{/* Both, not one. The identifier is what gets written to the config file and what
					    the SSE `?kinds=` filter takes, so it stays in the host's own spelling — but
					    on its own it would ask the operator to already know the vocabulary. The name
					    comes from the same table the activity feed labels its rows with. */}
					{/* A hook that doesn't hold the sleep races it, so picking the sleep ticks the hold. */}
					<Select
						value={draft.on}
						onValueChange={(on) =>
							set(on === "host.sleeping" ? { on, hold: true } : { on })
						}
					>
						<SelectTrigger id="hook-on">
							<SelectValue />
						</SelectTrigger>
						<SelectContent>
							{EVENT_KINDS.map((k) => (
								<SelectItem key={k} value={k}>
									<span className="flex w-full items-center justify-between gap-4">
										{eventKindLabel(k)}
										<span className="font-mono text-xs text-muted-foreground">
											{k}
										</span>
									</span>
								</SelectItem>
							))}
						</SelectContent>
					</Select>
					<p className="text-xs text-muted-foreground">
						{m.automation_field_on_help()}
					</p>
				</div>

				<fieldset className="space-y-2">
					<legend className="text-sm font-medium">
						{m.automation_field_action()}
					</legend>
					<div className="flex gap-2">
						{(["run", "webhook"] as const).map((k) => (
							<Button
								key={k}
								type="button"
								size="sm"
								variant={kind === k ? "default" : "outline"}
								aria-pressed={kind === k}
								onClick={() => setKind(k)}
							>
								{k === "run"
									? m.automation_action_run()
									: m.automation_action_webhook()}
							</Button>
						))}
					</div>
					{/* A shell command, dressed as one: the prompt marks where the line starts, the
					    monospace makes a path with a typo in it look wrong, and the correction
					    attributes stop a phone capitalising `/usr` or "fixing" a flag. A URL gets
					    none of that — it is prose to the browser and reads better unstyled. */}
					<div className="relative">
						{kind === "run" && (
							<span
								aria-hidden
								className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 select-none font-mono text-sm text-muted-foreground"
							>
								$
							</span>
						)}
						<Input
							id="hook-action"
							aria-label={m.automation_field_action()}
							autoComplete="off"
							autoCapitalize="off"
							autoCorrect="off"
							spellCheck={false}
							className={kind === "run" ? "pl-7 font-mono text-sm" : undefined}
							value={action}
							placeholder={
								kind === "run"
									? '/usr/local/bin/on-stream.sh "$PF_EVENT_CLIENT_NAME"'
									: "https://…"
							}
							onChange={(e) =>
								set(
									kind === "run"
										? { run: e.target.value }
										: { webhook: e.target.value },
								)
							}
						/>
					</div>
					<p className="text-xs text-muted-foreground">
						{kind !== "run"
							? m.automation_action_webhook_help()
							: person
								? m.person_automation_run_help()
								: m.automation_action_run_help()}
					</p>
				</fieldset>

				{kind === "webhook" && (
					<div className="space-y-2">
						<Label htmlFor="hook-hmac">{m.automation_field_hmac()}</Label>
						<Input
							id="hook-hmac"
							autoComplete="off"
							spellCheck={false}
							value={draft.hmac_secret_file ?? ""}
							onChange={(e) => set({ hmac_secret_file: e.target.value })}
						/>
						<p className="text-xs text-muted-foreground">
							{m.automation_field_hmac_help()}
						</p>
					</div>
				)}

				<Label className="flex items-start gap-3 text-sm font-normal">
					<Checkbox
						checked={filtered}
						onCheckedChange={(n) => setFiltered(n === true)}
						className="mt-0.5"
					/>
					<span>{m.automation_field_filter()}</span>
				</Label>

				{filtered && (
					<div className="grid gap-3 sm:grid-cols-2">
						{!person && (
							<div className="space-y-2">
								<Label htmlFor="hook-client">
									{m.automation_filter_client()}
								</Label>
								<Select
									value={
										draft.filter?.fingerprint ?? legacyClient ?? ANY_DEVICE
									}
									onValueChange={(v) =>
										set({
											filter: {
												...draft.filter,
												// One device handle, never both: picking here replaces a
												// name a previous version of the console stored.
												client: undefined,
												fingerprint: v === ANY_DEVICE ? undefined : v,
											},
										})
									}
								>
									<SelectTrigger id="hook-client">
										<SelectValue />
									</SelectTrigger>
									<SelectContent>
										<SelectItem value={ANY_DEVICE}>
											{m.automation_filter_any_device()}
										</SelectItem>
										{legacyClient && (
											<SelectItem value={legacyClient}>
												{legacyClient}
											</SelectItem>
										)}
										{deviceOptions.map((d) => (
											<SelectItem key={d.fingerprint} value={d.fingerprint}>
												{d.name}
											</SelectItem>
										))}
									</SelectContent>
								</Select>
							</div>
						)}
						{players.length > 1 && (
							<div className="space-y-2">
								<Label htmlFor="hook-profile">
									{m.automation_filter_profile()}
								</Label>
								<Select
									value={draft.filter?.profile ?? ANY_DEVICE}
									onValueChange={(v) =>
										set({
											filter: {
												...draft.filter,
												profile: v === ANY_DEVICE ? undefined : v,
											},
										})
									}
								>
									<SelectTrigger id="hook-profile">
										<SelectValue />
									</SelectTrigger>
									<SelectContent>
										<SelectItem value={ANY_DEVICE}>
											{m.automation_filter_any_profile()}
										</SelectItem>
										{players.map((p) => (
											<SelectItem key={p.id} value={p.id}>
												{p.display_name}
											</SelectItem>
										))}
									</SelectContent>
								</Select>
							</div>
						)}
						<div className="space-y-2">
							<Label htmlFor="hook-app">{m.automation_filter_app()}</Label>
							{/* The event carries the store-qualified id (`steam:570`), so that is what
							    lands in the field — with the title beside it, because nobody knows
							    their app ids by heart. */}
							<Combobox
								id="hook-app"
								options={appOptions}
								empty={m.automation_filter_none()}
								value={draft.filter?.app ?? ""}
								onChange={(app) => set({ filter: { ...draft.filter, app } })}
							/>
							<p className="text-xs text-muted-foreground">
								{m.automation_filter_app_help()}
							</p>
						</div>
						<div className="space-y-2">
							<Label htmlFor="hook-preset">
								{m.automation_filter_preset()}
							</Label>
							<Input
								id="hook-preset"
								value={draft.filter?.preset ?? ""}
								onChange={(e) =>
									set({
										filter: {
											...draft.filter,
											preset: e.target.value.trim() || undefined,
										},
									})
								}
							/>
							<p className="text-xs text-muted-foreground">
								{m.automation_filter_preset_help()}
							</p>
						</div>
					</div>
				)}

				{hold && (
					<div className="space-y-1">
						<Label className="flex items-start gap-3 text-sm font-normal">
							<Checkbox
								checked={holds}
								onCheckedChange={(n) => set({ hold: n === true })}
								className="mt-0.5"
							/>
							<span>{hold.label()}</span>
						</Label>
						<p className="pl-7 text-xs text-muted-foreground">{hold.help()}</p>
					</div>
				)}

				{showElevated && (
					<div className="space-y-1">
						<Label className="flex items-start gap-3 text-sm font-normal">
							<Checkbox
								checked={elevates}
								disabled={elevatedOn === false && !elevates}
								onCheckedChange={(n) => set({ elevated: n === true })}
								className="mt-0.5"
							/>
							<span>{m.automation_field_elevated()}</span>
						</Label>
						<p className="pl-7 text-xs text-muted-foreground">
							{elevatedOn === false ? (
								<>
									{m.automation_field_elevated_off()}{" "}
									<code className="font-mono">
										punktfunk-host hooks elevated on
									</code>
								</>
							) : (
								m.automation_field_elevated_help()
							)}
						</p>
					</div>
				)}

				<div className="grid gap-3 sm:grid-cols-2">
					<div className="space-y-2">
						<Label htmlFor="hook-debounce">
							{m.automation_field_debounce()}
						</Label>
						<InputNumber
							id="hook-debounce"
							min={0}
							value={draft.debounce_ms ?? 0}
							onChange={(debounce_ms) => set({ debounce_ms })}
						/>
					</div>
					{(kind === "run" || holds) && (
						<div className="space-y-2">
							<Label htmlFor="hook-timeout">
								{m.automation_field_timeout()}
							</Label>
							{/* 600 is the host's own ceiling (`MAX_TIMEOUT_S` in hooks.rs), so the field cannot
							    offer a timeout the host refuses on save. */}
							<InputNumber
								id="hook-timeout"
								min={1}
								max={600}
								value={draft.timeout_s ?? 30}
								onChange={(timeout_s) => set({ timeout_s })}
							/>
						</div>
					)}
				</div>

				<DialogFooter>
					<Button variant="outline" onClick={onCancel}>
						{m.common_cancel()}
					</Button>
					<Button disabled={!ready} onClick={commit}>
						{m.common_done()}
					</Button>
				</DialogFooter>
			</DialogContent>
		</Dialog>
	);
};
