import { motion } from "motion/react";
import { type FC, type FormEvent, useState } from "react";
import {
	useExportEmulatorSaves,
	useGetEmulatorSaves,
	useImportEmulatorSaves,
} from "@/api/gen/emulators/emulators";
import type {
	ExportUnitsRequest,
	ImportUnitsRequest,
	SaveUnitView,
} from "@/api/gen/model";
import { PasswordConfirmDialog } from "@/components/password-confirm";
import { QueryState } from "@/components/query-state";
import { ROW, ROW_GAP, staggerProps } from "@/components/stagger";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
	Dialog,
	DialogContent,
	DialogDescription,
	DialogFooter,
	DialogHeader,
	DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
	Select,
	SelectContent,
	SelectItem,
	SelectTrigger,
	SelectValue,
} from "@/components/ui/select";
import { fmtDateTime } from "@/lib/format";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { unitsFrom } from "./EmulatorFacts";
import { formatBytes } from "./Install";

const KINDS: Record<string, () => string> = {
	save: m.emulators_saves_kind_save,
	memcard: m.emulators_saves_kind_memcard,
	state: m.emulators_saves_kind_state,
};

const keyOf = (u: SaveUnitView) => `${u.kind}/${u.name}`;

/** What the host did with one save. */
interface Step {
	key: string;
	title: string;
	detail: string;
}

/**
 * Copies the emulator's saves into a folder on the host, or puts them back from one. A restore
 * offers only the saves the emulator has now: the host lists those, and never a folder's files.
 * Both read or write any folder the host's user can, so the console password comes first.
 */
export const EmulatorSaves: FC<{
	id: string;
	name: string;
	/** Not empty: the platforms whose saves the host lists for this emulator. */
	platforms: { id: string; name: string }[];
	restore: boolean;
	onClose: () => void;
}> = ({ id, name, platforms, restore, onClose }) => {
	const locale = useLocale();
	const [platform, setPlatform] = useState(platforms[0]?.id ?? "");
	const [ticked, setTicked] = useState<Record<string, boolean>>({});
	const [dir, setDir] = useState("");
	const [asking, setAsking] = useState(false);
	const [steps, setSteps] = useState<Step[] | null>(null);
	const saves = useGetEmulatorSaves(id, { platform });
	const exporting = useExportEmulatorSaves();
	const importing = useImportEmulatorSaves();

	const units = saves.data ?? [];
	// A backup takes everything until told otherwise; a restore overwrites, so each is a choice.
	const isTicked = (u: SaveUnitView) => ticked[keyOf(u)] ?? !restore;
	const picked = units.filter(isTicked);
	const folder = dir.trim();
	const ready = picked.length > 0 && folder.length > 0;

	const run = async (password: string) => {
		// The console's server reads the password from the body and strips it.
		if (restore) {
			const data = {
				platform,
				units: unitsFrom(folder, picked),
				password,
			} as ImportUnitsRequest;
			const done = await importing.mutateAsync({ id, data });
			setSteps(
				done.map((s) => {
					const said =
						s.outcome === "applied"
							? m.emulators_saves_restored()
							: m.emulators_saves_not_restored();
					return {
						key: s.target,
						title: s.name ?? s.target,
						detail: s.note ? `${said} · ${s.note}` : said,
					};
				}),
			);
			return;
		}
		const data = {
			platform,
			units: picked.map((u) => ({ kind: u.kind, name: u.name })),
			dir: folder,
			password,
		} as ExportUnitsRequest;
		const done = await exporting.mutateAsync({ id, data });
		setSteps(
			done.map((f) => ({
				key: `${f.kind}/${f.name}`,
				title: f.file,
				detail: formatBytes(f.size, locale),
			})),
		);
	};

	const act = restore ? m.emulators_saves_restore : m.emulators_saves_backup;
	const intro = restore
		? m.emulators_saves_restore_body({ name })
		: m.emulators_saves_backup_body({ name });
	const none = restore
		? m.emulators_saves_restore_none({ name })
		: m.emulators_saves_none();
	const outcome = restore
		? m.emulators_saves_restore_done()
		: m.emulators_saves_backup_done();
	const empty = !!saves.data && units.length === 0;
	return (
		<>
			<Dialog open onOpenChange={(open) => !open && onClose()}>
				<DialogContent className="max-w-md">
					<DialogHeader>
						<DialogTitle>{act()}</DialogTitle>
						<DialogDescription>
							{steps ? outcome : empty ? none : intro}
						</DialogDescription>
					</DialogHeader>
					{steps ? (
						<ul className="max-h-72 divide-y overflow-y-auto">
							{steps.map((s) => (
								<li key={s.key} className="py-2 first:pt-0">
									<div className="break-all font-mono text-xs">{s.title}</div>
									<div className="text-xs text-muted-foreground">
										{s.detail}
									</div>
								</li>
							))}
						</ul>
					) : (
						<form
							id="emulator-saves"
							className="space-y-4"
							onSubmit={(e: FormEvent) => {
								e.preventDefault();
								if (ready) setAsking(true);
							}}
						>
							{platforms.length > 1 && (
								<div className="space-y-2">
									<Label htmlFor="emulator-saves-platform">
										{m.library_field_platform()}
									</Label>
									<Select
										value={platform}
										onValueChange={(next) => {
											setPlatform(next);
											setTicked({});
										}}
									>
										<SelectTrigger id="emulator-saves-platform">
											<SelectValue />
										</SelectTrigger>
										<SelectContent>
											{platforms.map((p) => (
												<SelectItem key={p.id} value={p.id}>
													{p.name}
												</SelectItem>
											))}
										</SelectContent>
									</Select>
								</div>
							)}
							<QueryState
								isLoading={saves.isLoading}
								error={saves.error}
								refetch={saves.refetch}
							>
								{units.length > 0 && (
									<>
										<motion.ul
											{...staggerProps(ROW_GAP)}
											className="max-h-60 divide-y overflow-y-auto"
										>
											{units.length > 1 && (
												<motion.li
													variants={ROW}
													className="flex items-center gap-3 pb-2"
												>
													<Checkbox
														id="emulator-saves-all"
														className="border-muted-foreground"
														checked={picked.length === units.length}
														onCheckedChange={(v) =>
															setTicked(
																Object.fromEntries(
																	units.map((u) => [keyOf(u), v === true]),
																),
															)
														}
													/>
													<Label htmlFor="emulator-saves-all">
														{m.emulators_saves_all()}
													</Label>
												</motion.li>
											)}
											{units.map((u, i) => (
												<motion.li
													key={keyOf(u)}
													variants={ROW}
													className="flex items-start gap-3 py-2"
												>
													<Checkbox
														id={`emulator-save-${i}`}
														className="mt-0.5 border-muted-foreground"
														checked={isTicked(u)}
														onCheckedChange={(v) =>
															setTicked((was) => ({
																...was,
																[keyOf(u)]: v === true,
															}))
														}
													/>
													<Label
														htmlFor={`emulator-save-${i}`}
														className="flex min-w-0 flex-col items-start gap-0.5 font-normal"
													>
														<span className="break-all text-sm">{u.name}</span>
														<span className="text-xs text-muted-foreground">
															{[
																KINDS[u.kind]?.() ?? u.kind,
																formatBytes(u.size, locale),
																fmtDateTime(u.modified),
															].join(" · ")}
														</span>
													</Label>
												</motion.li>
											))}
										</motion.ul>
										<motion.div variants={ROW} className="space-y-2">
											<Label htmlFor="emulator-saves-dir">
												{m.emulators_saves_folder()}
											</Label>
											<Input
												id="emulator-saves-dir"
												value={dir}
												onChange={(e) => setDir(e.target.value)}
												autoComplete="off"
												className="font-mono text-xs"
											/>
										</motion.div>
									</>
								)}
							</QueryState>
						</form>
					)}
					<DialogFooter>
						{steps || units.length === 0 ? (
							<Button variant="outline" onClick={onClose}>
								{m.common_close()}
							</Button>
						) : (
							<>
								<Button variant="outline" onClick={onClose}>
									{m.common_cancel()}
								</Button>
								<Button type="submit" form="emulator-saves" disabled={!ready}>
									{act()}
								</Button>
							</>
						)}
					</DialogFooter>
				</DialogContent>
			</Dialog>
			<PasswordConfirmDialog
				open={asking}
				id="emulator-saves-password"
				className="max-w-md"
				title={act()}
				body={
					restore
						? m.emulators_saves_restore_confirm({ name })
						: m.emulators_saves_backup_confirm()
				}
				submitLabel={act()}
				failedText={
					restore
						? m.apierr_emulator_saves_not_imported()
						: m.apierr_emulator_saves_not_exported()
				}
				onSubmit={run}
				onClose={() => setAsking(false)}
			/>
		</>
	);
};
