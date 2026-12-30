import { toast } from "@unom/ui/toast";
import { type FC, useState } from "react";
import { useRemoveEmulator } from "@/api/gen/emulators/emulators";
import type { EmulatorStatus, RemoveEmulatorRequest } from "@/api/gen/model";
import { PasswordConfirmDialog } from "@/components/password-confirm";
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
import { Label } from "@/components/ui/label";
import { usePerson } from "@/lib/person";
import { m } from "@/paraglide/messages";

/**
 * Asks before a managed emulator goes. Its settings and saves stay unless ticked, where they are
 * this account's alone to delete. Deleting them takes the console password, except from a person,
 * whose seat host proves them.
 */
export const EmulatorRemove: FC<{
	emulator: EmulatorStatus;
	/** It is gone, still going, or its row says why not: read the list again. */
	onSettled: () => void;
	onClose: () => void;
}> = ({ emulator: { id, name, purgeable }, onSettled, onClose }) => {
	const [purge, setPurge] = useState(false);
	const [asking, setAsking] = useState(false);
	const person = usePerson() !== null;
	const remove = useRemoveEmulator({ mutation: { onSettled } });
	const submit = () => {
		if (purge && !person) {
			setAsking(true);
			return;
		}
		remove.mutate(
			{ id, data: { purge } },
			{
				onSuccess: onClose,
				onError: () => toast.error(m.apierr_emulator_not_removed()),
			},
		);
	};
	return (
		<>
			<Dialog
				open
				onOpenChange={(open) => !open && !remove.isPending && onClose()}
			>
				<DialogContent className="max-w-md">
					<DialogHeader>
						<DialogTitle>{m.emulators_remove_title({ name })}</DialogTitle>
						<DialogDescription>
							{purgeable
								? m.emulators_remove_body()
								: m.emulators_remove_body_kept()}
						</DialogDescription>
					</DialogHeader>
					{purgeable && (
						<div className="flex items-start gap-3">
							<Checkbox
								id="emulator-purge"
								className="border-muted-foreground"
								checked={purge}
								disabled={remove.isPending}
								onCheckedChange={(v) => setPurge(v === true)}
							/>
							<Label htmlFor="emulator-purge" className="leading-snug">
								{m.emulators_remove_purge()}
							</Label>
						</div>
					)}
					<DialogFooter>
						<Button
							variant="outline"
							disabled={remove.isPending}
							onClick={onClose}
						>
							{m.common_cancel()}
						</Button>
						<Button
							variant="destructive"
							disabled={remove.isPending}
							onClick={submit}
						>
							{m.emulators_remove()}
						</Button>
					</DialogFooter>
				</DialogContent>
			</Dialog>
			<PasswordConfirmDialog
				open={asking}
				id="emulator-purge-password"
				className="max-w-md"
				title={m.emulators_purge_title({ name })}
				body={m.emulators_purge_confirm()}
				submitLabel={m.emulators_remove()}
				destructive
				failedText={m.apierr_emulator_not_removed()}
				onSubmit={async (password) => {
					// The console's server reads the password from the body and strips it.
					const data = { purge: true, password } as RemoveEmulatorRequest;
					await remove.mutateAsync({ id, data });
					onClose();
				}}
				onClose={() => setAsking(false)}
			/>
		</>
	);
};
