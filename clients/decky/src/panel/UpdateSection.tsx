// The update row at the top while an update waits, and About at the bottom: the version and the
// explicit check. Both read the one check `useUpdate` runs per panel open.
import {
  ButtonItem,
  ConfirmModal,
  Field,
  PanelSection,
  PanelSectionRow,
  showModal,
} from "@decky/ui";
import { FC, useState } from "react";
import { FaDownload } from "react-icons/fa";
import type { UpdateInfo } from "../backend";
import { t } from "../i18n";
import { applyUpdate, checkForUpdatesNow, switchToChannel } from "../update/actions";
import { switchTarget, updateBanner } from "../update/model";

type Check = (force: boolean) => Promise<UpdateInfo | null>;

/** The button's label: what this one tap installs. */
function updateLabel(info: UpdateInfo): string {
  switch (updateBanner(info)) {
    case "plugin-and-client":
      return t("decky_update_plugin_client", { current: info.current, latest: info.latest });
    case "plugin":
      return t("decky_update_plugin", { current: info.current, latest: info.latest });
    default:
      return t("decky_update_client_only");
  }
}

/** The update row. A client this panel can't update shows the command that does, and the
 *  one-time command that would let the panel do it from then on. */
export const UpdateSection: FC<{ info: UpdateInfo | null; check: Check }> = ({ info, check }) => {
  const [busy, setBusy] = useState(false);
  const banner = updateBanner(info);
  if (!info || banner === "none") {
    return null;
  }
  if (banner === "manual-client") {
    return (
      <PanelSection title={t("decky_section_client_update")}>
        <PanelSectionRow>
          <Field
            focusable
            label={info.client_latest || t("decky_newer_version")}
            description={info.client_command || t("decky_client_manual")}
          />
        </PanelSectionRow>
        {info.client_opt_in && (
          <PanelSectionRow>
            <Field focusable label={t("decky_update_opt_in")} description={info.client_opt_in} />
          </PanelSectionRow>
        )}
      </PanelSection>
    );
  }
  const update = () => {
    setBusy(true);
    void applyUpdate(info, check).finally(() => setBusy(false));
  };
  return (
    <PanelSection title={t("decky_section_update")}>
      <PanelSectionRow>
        <ButtonItem
          layout="below"
          disabled={busy}
          onClick={update}
          label={updateLabel(info)}
          description={t("decky_update_hint")}
        >
          <FaDownload style={{ marginRight: "0.5em" }} />
          {t("decky_update_button")}
        </ButtonItem>
      </PanelSectionRow>
    </PanelSection>
  );
};

/** The switch to the other release channel, behind a confirm that says what the channel is.
 *  Only a flatpak app moves with the plugin, so any other install is told the app stays. */
const ChannelSwitch: FC<{ info: UpdateInfo; target: "latest" | "canary"; check: Check }> = ({
  info,
  target,
  check,
}) => {
  const [busy, setBusy] = useState(false);
  const toCanary = target === "canary";
  const label = toCanary ? t("decky_channel_canary") : t("decky_channel_stable");
  const what = toCanary ? t("decky_channel_canary_body") : t("decky_channel_stable_body");
  const confirm = () => {
    showModal(
      <ConfirmModal
        strTitle={label}
        strDescription={
          info.client_install === "flatpak" ? what : `${what} ${t("decky_channel_plugin_only")}`
        }
        onOK={() => {
          setBusy(true);
          void switchToChannel(info, target, check).finally(() => setBusy(false));
        }}
      />,
    );
  };
  return (
    <PanelSectionRow>
      <ButtonItem layout="below" disabled={busy} onClick={confirm}>
        {label}
      </ButtonItem>
    </PanelSectionRow>
  );
};

export const AboutSection: FC<{ info: UpdateInfo | null; checking: boolean; check: Check }> = ({
  info,
  checking,
  check,
}) => {
  const target = switchTarget(info);
  return (
    <PanelSection title={t("decky_section_about")}>
      <PanelSectionRow>
        <Field
          focusable={false}
          label={t("about_version")}
          description={
            !info
              ? "…"
              : info.channel === "canary"
                ? t("decky_version_canary", { version: info.current })
                : info.channel
                  ? t("decky_version_stable", { version: info.current })
                  : t("decky_version_dev", { version: info.current })
          }
        />
      </PanelSectionRow>
      <PanelSectionRow>
        <ButtonItem layout="below" disabled={checking} onClick={() => void checkForUpdatesNow(check)}>
          {checking ? t("decky_checking") : t("decky_check_updates")}
        </ButtonItem>
      </PanelSectionRow>
      {info && target && <ChannelSwitch info={info} target={target} check={check} />}
    </PanelSection>
  );
};
