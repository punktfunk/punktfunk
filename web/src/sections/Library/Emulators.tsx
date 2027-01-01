import { useQueryClient } from "@tanstack/react-query";
import { toast } from "@unom/ui/toast";
import { ChevronDown, Cpu, Download } from "lucide-react";
import { motion } from "motion/react";
import { type FC, type FormEvent, useState } from "react";
import {
	getGetEmulatorsQueryKey,
	useAdoptEmulator,
	useGetEmulatorRegistry,
	useGetEmulators,
	useInstallEmulator,
} from "@/api/gen/emulators/emulators";
import type { AdoptRequest } from "@/api/gen/model/adoptRequest";
import type { EmulatorStatus } from "@/api/gen/model/emulatorStatus";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { ROW, ROW_GAP, Stagger } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { MenuItem, MenuSeparator, RowMenu } from "@/components/ui/menu";
import { apiErrorMessage } from "@/lib/errors";
import { usePerson } from "@/lib/person";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages";
import { WalkLine } from "../PluginAccess";
import { SourceGroup, SourceItem } from "./AddSource";
import {
	firmwarePlatforms,
	type Registry,
	savePlatforms,
} from "./EmulatorFacts";
import { EmulatorFirmware } from "./EmulatorFirmware";
import { EmulatorRemove } from "./EmulatorRemove";
import { EmulatorSaves } from "./EmulatorSaves";

/** On this host: managed, or a copy the host found. */
const here = (e: EmulatorStatus) => !!e.managed || e.detected.length > 0;

/** One line on where the emulator is, or why it is not. */
const Where: FC<{ e: EmulatorStatus }> = ({ e }) => {
	if (e.managed) {
		return (
			<>
				{m.emulators_managed()}
				{e.managed.version ? ` · ${e.managed.version}` : ""}
			</>
		);
	}
	const found = e.detected[0];
	if (found) {
		return <span className="font-mono">{found.exe}</span>;
	}
	return (
		<>{e.offered ? m.emulators_not_installed() : m.emulators_not_offered()}</>
	);
};

/**
 * A copy of the caller's own, one no rule finds: its program's path, adopted on Add. The host
 * runs that program for the emulator's games, so the operator's Add asks for the console password
 * first. A person's own seat host takes theirs on their session, as their account.
 */
const Adopt: FC<{ id: string; onDone: () => void }> = ({ id, onDone }) => {
	const [exe, setExe] = useState("");
	const [asking, setAsking] = useState(false);
	const adopt = useAdoptEmulator();
	const person = usePerson() !== null;
	const submit = (e: FormEvent) => {
		e.preventDefault();
		if (!exe.trim()) return;
		if (!person) {
			setAsking(true);
			return;
		}
		adopt.mutate(
			{ id, data: { exe: exe.trim() } },
			{
				onSuccess: onDone,
				onError: (err) =>
					toast.error(apiErrorMessage(err) ?? m.emulators_adopt_failed()),
			},
		);
	};
	return (
		<>
			<form onSubmit={submit} className="flex w-full gap-2">
				<Input
					value={exe}
					onChange={(e) => setExe(e.target.value)}
					placeholder={m.emulators_adopt_path()}
					aria-label={m.emulators_adopt_path()}
					className="font-mono text-xs"
				/>
				<Button
					size="input"
					type="submit"
					disabled={!exe.trim() || adopt.isPending}
				>
					{m.common_add()}
				</Button>
			</form>
			<PasswordConfirmDialog
				open={asking}
				id="emulator-adopt-password"
				title={m.emulators_adopt_confirm_title()}
				body={m.emulators_adopt_confirm_body()}
				submitLabel={m.common_add()}
				failedText={m.emulators_adopt_failed()}
				onSubmit={async (password) => {
					// The console's server reads the password from the body and strips it.
					const data = { exe: exe.trim(), password } as AdoptRequest;
					await adopt.mutateAsync({ id, data });
					onDone();
				}}
				onClose={() => setAsking(false)}
			/>
		</>
	);
};

/**
 * Every emulator the host knows: installed by punktfunk or found on the box first, the rest one
 * tap away. Installing and pointing at the operator's own copy are the operator's acts here; a
 * plugin's own ask lands in its source's Access rows instead. Of the operator's views only the
 * owner's library shows them. A person's own console shows their seat host's, which takes only a
 * copy of theirs: the box's owner alone installs emulators, so none is offered there.
 */
export const EmulatorsCard: FC = () => {
	const qc = useQueryClient();
	const me = usePerson();
	const installs = !me;
	// A long install or removal outlasts the answer to its click: its row follows it from here.
	const rows = useGetEmulators({
		query: {
			refetchInterval: (query) =>
				query.state.data?.some((e) => e.change) ? 2000 : false,
		},
	});
	const refresh = () =>
		qc.invalidateQueries({ queryKey: getGetEmulatorsQueryKey() });
	const install = useInstallEmulator({
		mutation: {
			onSettled: refresh,
			onError: () => toast.error(m.apierr_emulator_not_installed()),
		},
	});
	const busy = (e: EmulatorStatus) =>
		!!e.change || (install.isPending && install.variables.id === e.id);
	const [adopting, setAdopting] = useState<string>();
	const [saves, setSaves] = useState<{
		of: EmulatorStatus;
		restore: boolean;
	}>();
	const [removing, setRemoving] = useState<EmulatorStatus>();
	const [showAbsent, setShowAbsent] = useState(false);
	const list = rows.data ?? [];
	// What each one needs and keeps, fixed per host version. A person's console may not read it,
	// nor the checks and saves it leads to.
	const registry = useGetEmulatorRegistry({
		query: { enabled: !me && list.some(here), staleTime: Infinity },
	}).data as Registry | undefined;
	if (list.length === 0) return null;
	const factsOf = (e: EmulatorStatus) =>
		registry?.emulators?.find((row) => row.id === e.id);
	const present = list.filter((e) => here(e) || e.change || e.install_error);
	const absent = list.filter((e) => !present.includes(e));
	// With nothing on the box, the list is the offer itself.
	const shown =
		showAbsent || present.length === 0 ? [...present, ...absent] : present;
	return (
		<SourceGroup
			icon={<Cpu className="size-4" />}
			title={m.emulators_title()}
			description={
				installs
					? m.emulators_description()
					: m.person_emulators_description_own()
			}
		>
			<Stagger gap={ROW_GAP} className="divide-y">
				{shown.map((e) => (
					<SourceItem
						key={e.id}
						title={e.name}
						meta={e.platforms.join(", ")}
						detail={<Where e={e} />}
						hint={`${e.platforms.join(", ")}\n${e.detected[0]?.exe ?? ""}`.trim()}
						actions={
							<>
								{installs && !here(e) && e.offered && (
									<Button
										size="sm"
										disabled={busy(e)}
										onClick={() => install.mutate({ id: e.id })}
									>
										<Download className="size-3.5" />
										{m.emulators_install()}
									</Button>
								)}
								<RowMenu label={m.common_more_actions()} disabled={busy(e)}>
									{installs && here(e) && e.offered && (
										<MenuItem onSelect={() => install.mutate({ id: e.id })}>
											{e.managed
												? m.emulators_reinstall()
												: m.emulators_install()}
										</MenuItem>
									)}
									<MenuItem
										onSelect={() =>
											setAdopting(adopting === e.id ? undefined : e.id)
										}
									>
										{m.emulators_adopt()}
									</MenuItem>
									{here(e) && savePlatforms(factsOf(e)).length > 0 && (
										<>
											<MenuItem
												onSelect={() => setSaves({ of: e, restore: false })}
											>
												{m.emulators_saves_backup()}
											</MenuItem>
											<MenuItem
												onSelect={() => setSaves({ of: e, restore: true })}
											>
												{m.emulators_saves_restore()}
											</MenuItem>
										</>
									)}
									{installs && e.managed && (
										<>
											<MenuSeparator />
											<MenuItem destructive onSelect={() => setRemoving(e)}>
												{m.emulators_remove()}
											</MenuItem>
										</>
									)}
								</RowMenu>
							</>
						}
					>
						{e.change && (
							<div className="mt-2">
								<WalkLine walk={e.change} emulator />
							</div>
						)}
						{!e.change && (e.install_error || e.remove_error) && (
							<p className="mt-2 break-words text-xs text-destructive">
								{e.install_error
									? m.plugin_access_install_failed({
											name: e.name,
											cause: e.install_error,
										})
									: m.emulators_remove_failed({
											name: e.name,
											cause: e.remove_error ?? "",
										})}
							</p>
						)}
						{here(e) && (
							<EmulatorFirmware
								id={e.id}
								platforms={firmwarePlatforms(e, factsOf(e))}
							/>
						)}
						{adopting === e.id && (
							<motion.div variants={ROW} className="mt-2">
								<Adopt
									id={e.id}
									onDone={() => {
										setAdopting(undefined);
										void refresh();
									}}
								/>
							</motion.div>
						)}
					</SourceItem>
				))}
			</Stagger>
			{present.length > 0 && absent.length > 0 && (
				<Button
					variant="ghost"
					size="sm"
					className="-ml-3"
					aria-expanded={showAbsent}
					onClick={() => setShowAbsent((v) => !v)}
				>
					<ChevronDown
						className={cn(
							"size-4 transition-transform",
							showAbsent && "rotate-180",
						)}
					/>
					{showAbsent
						? m.emulators_hide_absent()
						: m.emulators_show_absent({ count: absent.length })}
				</Button>
			)}
			{saves && (
				<EmulatorSaves
					id={saves.of.id}
					name={saves.of.name}
					platforms={savePlatforms(factsOf(saves.of)).map((id) => ({
						id,
						name: registry?.platforms?.find((p) => p.id === id)?.name ?? id,
					}))}
					restore={saves.restore}
					onClose={() => setSaves(undefined)}
				/>
			)}
			{removing && (
				<EmulatorRemove
					emulator={removing}
					onSettled={refresh}
					onClose={() => setRemoving(undefined)}
				/>
			)}
		</SourceGroup>
	);
};
