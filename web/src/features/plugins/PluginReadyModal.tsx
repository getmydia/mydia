import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { AppLink } from "./AdminKit";
import type { PluginConfig, PluginPageLink } from "./api";

/** Ends an install: the plugin works, and this is where its page is. */
export function PluginReadyModal({
  plugin,
  page,
  onClose,
}: {
  plugin: PluginConfig;
  page: PluginPageLink;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <Modal
      id="plugin-ready-modal"
      icon="hero-check-circle"
      title={t("%{name} is ready", { name: plugin.name })}
      onClose={onClose}
    >
      <p className="text-sm text-base-content/70">
        {t("You can also open it from the sidebar at any time.")}
      </p>
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
        <AppLink id="open-plugin-page" to={`/plugins/${page.slug}`} className="btn btn-primary">
          {t("Open %{name}", { name: plugin.name })}
        </AppLink>
      </div>
    </Modal>
  );
}
