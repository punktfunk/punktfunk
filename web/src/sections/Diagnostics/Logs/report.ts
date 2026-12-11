import type { AvailableCompositor } from "@/api/gen/model/availableCompositor";
import type { GpuState } from "@/api/gen/model/gpuState";
import type { HostInfo } from "@/api/gen/model/hostInfo";

/** The bug form on the improve unom board; it puts `host` into its "Host" line. */
const BUG_FORM = "https://improve.unom.io/p/punktfunk/new";

/**
 * The bug form with this host's version, system, compositor and GPU filled in, from whatever
 * has loaded. The GPU that encodes now wins over the one picked for the next stream.
 */
export function reportUrl(
	info?: Pick<HostInfo, "version" | "os_name">,
	compositors?: Pick<AvailableCompositor, "default" | "label">[],
	gpus?: Pick<GpuState, "active" | "selected">,
): string {
	const gpu = gpus?.active?.name
		? `${gpus.active.name} (${gpus.active.backend})`
		: gpus?.selected?.name;
	const facts = [
		info?.version && `Punktfunk ${info.version}`,
		info?.os_name,
		compositors?.find((c) => c.default)?.label,
		gpu,
	].filter(Boolean);
	const url = new URL(BUG_FORM);
	url.searchParams.set("kind", "bug");
	if (facts.length) url.searchParams.set("host", facts.join(" · "));
	return url.href;
}
