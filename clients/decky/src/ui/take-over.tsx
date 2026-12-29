// The question "Play on this device instead?", asked before anything is dialed.
import { DialogButton, Focusable, ModalRoot, NavEntryPositionPreferences, showModal } from "@decky/ui";
import { FC } from "react";
import type { HostProfile } from "../backend";
import { t } from "../i18n";
import type { LaunchOpts } from "../steam/launch-options";

// A ModalRoot, not a ConfirmModal: ConfirmModal can't put the first focus on Cancel.
const TakeOverModal: FC<{ body: string; onYes: () => void; closeModal?: () => void }> = ({
  body,
  onYes,
  closeModal,
}) => (
  <ModalRoot closeModal={closeModal}>
    <div style={{ fontWeight: "bold", fontSize: "1.3em", marginBottom: "0.3em" }}>
      {t("profile_take_over_title")}
    </div>
    <div style={{ opacity: 0.8, marginBottom: "1em" }}>{body}</div>
    <Focusable
      style={{ display: "flex", flexDirection: "column", gap: "0.5em" }}
      navEntryPreferPosition={NavEntryPositionPreferences.PREFERRED_CHILD}
    >
      <DialogButton
        onClick={() => {
          closeModal?.();
          onYes();
        }}
      >
        {t("profile_take_over_confirm")}
      </DialogButton>
      <DialogButton preferredFocus onClick={() => closeModal?.()}>
        {t("common_cancel")}
      </DialogButton>
    </Focusable>
  </ModalRoot>
);

/**
 * Run `start` with what its launch must add. `ask` is a profile that carries `take_over`: the
 * question comes first, and Cancel starts nothing.
 */
export function askThenStart(
  ask: HostProfile | null,
  start: (extra: LaunchOpts) => Promise<void>,
): void {
  if (!ask) {
    void start({});
    return;
  }
  showModal(
    <TakeOverModal
      body={ask.take_over ?? ""}
      onYes={() => void start({ profileId: ask.id, takeOver: true })}
    />,
  );
}
