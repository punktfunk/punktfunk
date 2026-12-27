import { useQueries } from "@tanstack/react-query";
import { motion } from "motion/react";
import type { FC } from "react";
import {
	getEmulatorFirmware,
	getGetEmulatorsQueryKey,
} from "@/api/gen/emulators/emulators";
import type { FirmwareStatusView } from "@/api/gen/model";
import { FADE } from "@/components/stagger";
import { useLocale } from "@/lib/i18n";
import { m } from "@/paraglide/messages";
import { firmwareState, neededFirmware } from "./EmulatorFacts";

/**
 * Whether the emulator has the firmware of `platforms`: a warning that names what is missing, one
 * muted line when it is there, nothing when it needs none or the host couldn't check.
 */
export const EmulatorFirmware: FC<{ id: string; platforms: string[] }> = ({
	id,
	platforms,
}) => {
	const locale = useLocale();
	const checks = useQueries({
		queries: platforms.map((platform) => ({
			// Under the emulator list's key, so `emulators.changed` checks the firmware again too.
			queryKey: [...getGetEmulatorsQueryKey(), id, "firmware", platform],
			queryFn: ({ signal }: { signal: AbortSignal }) =>
				getEmulatorFirmware(id, { platform }, { signal }),
		})),
	});
	// RetroArch asks for several platforms: its line lands once, whole.
	if (checks.some((c) => c.isPending)) return null;
	const { missing, wrong, there } = firmwareState(checks.map((c) => c.data));
	if (missing.length + wrong.length === 0 && !there) return null;

	const and = new Intl.ListFormat(locale, { type: "conjunction" });
	const or = new Intl.ListFormat(locale, { type: "disjunction" });
	/** What each check names, with its platform where the emulator plays several. */
	const names = (
		of: FirmwareStatusView[],
		name: (c: FirmwareStatusView) => string,
	) =>
		and.format(
			of.map((c) =>
				platforms.length > 1 ? `${name(c)} (${c.platform})` : name(c),
			),
		);
	return (
		<motion.div variants={FADE} className="mt-1 text-xs">
			{missing.length > 0 && (
				<p className="text-amber-600 dark:text-amber-500">
					{m.emulators_firmware_missing({
						files: names(missing, (c) =>
							neededFirmware(c, (files) => or.format(files)),
						),
					})}
				</p>
			)}
			{wrong.length > 0 && (
				<p className="text-amber-600 dark:text-amber-500">
					{m.emulators_firmware_wrong({
						files: names(wrong, (c) => and.format(c.found.map((f) => f.name))),
					})}
				</p>
			)}
			{missing.length + wrong.length === 0 && (
				<p className="text-muted-foreground">{m.emulators_firmware_ok()}</p>
			)}
		</motion.div>
	);
};
