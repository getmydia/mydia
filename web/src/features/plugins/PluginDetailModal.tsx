import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import type { PluginConfig } from "./api";
import { CapabilitySummaryView } from "./CapabilitySummary";
import { asMap, capabilitySummary, pluginToggleLabel } from "./presentation";

/** `ModalComponents.detail_modal/1`: granted capabilities and host grants. */
export function PluginDetailModal({
  plugin,
  onClose,
  onViewLogs,
  onRevoke,
  onEnable,
}: {
  plugin: PluginConfig;
  onClose: () => void;
  onViewLogs: () => void;
  onRevoke: () => void;
  onEnable: () => void;
}) {
  const t = useT();
  const granted = asMap(plugin.granted_capabilities);
  const ungranted = asMap(plugin.ungranted_capabilities);
  const settingsSchema = plugin.multi_instance ? [] : plugin.settings_schema;
  const hasUngranted = Object.keys(ungranted).length > 0;

  return (
    <Modal
      id="plugin-detail-modal"
      icon="hero-information-circle"
      title={plugin.name}
      onClose={onClose}
    >
      {plugin.description && (
        <p id="detail-description" className="text-sm whitespace-pre-line text-base-content/70">
          {plugin.description}
        </p>
      )}
      <div className="mt-4">
        <h4 className="mb-2 font-semibold">{t("Granted capabilities")}</h4>
        {Object.keys(granted).length > 0 ? (
          <CapabilitySummaryView
            id="detail-capabilities"
            summary={capabilitySummary(granted, {}, settingsSchema)}
          />
        ) : (
          <p className="text-sm text-base-content/60">{t("No capabilities granted.")}</p>
        )}
      </div>
      {hasUngranted && (
        <div id="detail-ungranted" className="mt-4">
          <h4 className="mb-2 flex items-center gap-2 font-semibold text-warning">
            <Icon name="exclamation-triangle" className="h-4 w-4" />
            {t("Requested but not granted")}
          </h4>
          <CapabilitySummaryView
            id="detail-ungranted-capabilities"
            summary={capabilitySummary(ungranted)}
          />
          <p className="mt-2 text-xs text-base-content/60">
            {t(
              "This version's manifest asks for these. Calls into them are denied until you re-approve the plugin from its row.",
            )}
          </p>
        </div>
      )}
      <div className="mt-6 flex flex-wrap items-center gap-2">
        <button
          id={`detail-logs-${plugin.slug}`}
          type="button"
          className="btn btn-ghost btn-sm mr-auto"
          onClick={onViewLogs}
        >
          <Icon name="document-check" className="h-4 w-4" />
          {t("View logs")}
        </button>
        {Object.keys(granted).length > 0 && (
          <button
            id={`detail-revoke-${plugin.slug}`}
            type="button"
            className="btn btn-ghost btn-sm text-error"
            onClick={onRevoke}
          >
            {t("Revoke")}
          </button>
        )}
        {!plugin.enabled && !plugin.pending_approval && (
          <button
            id={`detail-enable-${plugin.slug}`}
            type="button"
            className="btn btn-primary btn-sm"
            onClick={onEnable}
          >
            {pluginToggleLabel(false)}
          </button>
        )}
        <button
          id="close-plugin-detail"
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={onClose}
        >
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}
