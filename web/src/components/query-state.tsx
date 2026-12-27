import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { ApiError } from "@/api/fetcher";
import { useHostLink } from "@/api/host-link";
import { useSeat } from "@/api/seat";
import { Button } from "@/components/ui/button";
import { Spinner } from "@/components/ui/spinner";
import { apiErrorMessage } from "@/lib/errors";
import { m } from "@/paraglide/messages";

interface QueryStateProps {
	isLoading: boolean;
	error: unknown;
	refetch?: () => void;
	children: ReactNode;
}

/** The refusal the console's own server throws when nothing answers on the host's port. */
const hostUnreachable = (error: unknown): boolean =>
	error instanceof ApiError &&
	(error.data as { data?: { code?: unknown } } | undefined)?.data?.code ===
		"host_unreachable";

/**
 * Uniform loading/error wrapper for a query-backed view. The spinner fades in after 300 ms, so an
 * answer that comes sooner never flashes it.
 *
 * While the host can't be reached the shell says so once, and a card that failed for that reason
 * loads: it is fetched again when the host is back.
 */
export function QueryState({
	isLoading,
	error,
	refetch,
	children,
}: QueryStateProps) {
	const seat = useSeat();
	const link = useHostLink();
	if (isLoading || (link !== "up" && hostUnreachable(error))) {
		return (
			<div
				role="status"
				className="flex min-h-40 animate-in fade-in fill-mode-both delay-300 duration-300 flex-col items-center justify-center gap-3 text-sm text-muted-foreground"
			>
				<Spinner className="size-8" />
				{m.common_loading()}
			</div>
		);
	}
	if (error) {
		const unauthorized = error instanceof ApiError && error.status === 401;
		// A seat that does not answer is the box's 502; its sentence says so, and Profiles starts it.
		const seatDown =
			seat !== null && error instanceof ApiError && error.status === 502;
		return (
			// `role="alert"` so the failure is announced. The loading branch above already has
			// role="status"; without this, a query that resolved into an error would swap one silent
			// region for another and a screen-reader user would be told only that loading had stopped.
			<div
				role="alert"
				className="rounded-lg border border-destructive/40 bg-destructive/5 p-4 text-sm"
			>
				<p className="font-medium text-destructive">
					{unauthorized ? m.common_unauthorized() : m.common_error()}
				</p>
				{seatDown && (
					<p className="mt-1 text-muted-foreground">
						{apiErrorMessage(error)}{" "}
						<Link to="/profiles" className="underline hover:text-foreground">
							{m.seat_open_profiles()}
						</Link>
					</p>
				)}
				{refetch && !unauthorized && (
					<Button
						variant="outline"
						size="sm"
						className="mt-3"
						onClick={() => refetch()}
					>
						{m.common_retry()}
					</Button>
				)}
			</div>
		);
	}
	return <>{children}</>;
}
