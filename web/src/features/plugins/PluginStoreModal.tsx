import { useQuery } from "@tanstack/react-query";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { browseStore, type PluginStoreItem, pluginsKeys } from "./api";
import { EmptyCatalogMessage, PluginDescription } from "./PluginDescription";

function catalogKey(item: PluginStoreItem): string {
  return item.source_id ? `src-${item.source_id}-${item.slug}` : `official-${item.slug}`;
}

function installLabel(t: ReturnType<typeof useT>, item: PluginStoreItem): string {
  switch (item.state) {
    case "other_source":
      return t("Replace");
    case "update":
      return t("Update to v%{version}", { version: item.version });
    case "replace":
      return t("Install store version");
    default:
      return t("Install");
  }
}

/** `ModalComponents.store_modal/1`: loading, error, empty and catalog states. */
export function PluginStoreModal({
  onClose,
  onReview,
  onSideload,
}: {
  onClose: () => void;
  onReview: (item: PluginStoreItem) => void;
  onSideload: () => void;
}) {
  const t = useT();
  const browse = useQuery({ queryKey: pluginsKeys.store, queryFn: browseStore });

  return (
    <Modal
      id="plugin-store-modal"
      icon="hero-squares-plus"
      size="lg"
      title={t("Plugin store")}
      onClose={onClose}
    >
      {browse.isPending && (
        <div id="store-loading" className="flex justify-center py-10">
          <span className="loading loading-spinner loading-md" />
        </div>
      )}
      {browse.isError && (
        <div id="browse-error" role="alert" className="alert alert-error">
          <span>{t("store lookup failed")}</span>
        </div>
      )}
      {browse.isSuccess && (
        <div className="space-y-3">
          {browse.data.error && (
            <div id="browse-error" role="alert" className="alert alert-error">
              <span>
                {t.nt(
                  "%{failed} of %{total} source could not be loaded: %{error}",
                  "%{failed} of %{total} sources could not be loaded: %{error}",
                  browse.data.source_count,
                  {
                    failed: browse.data.failed_count,
                    total: browse.data.source_count,
                    error: browse.data.error,
                  },
                )}
              </span>
            </div>
          )}
          {!browse.data.error && browse.data.status === "empty" && (
            <div id="catalog-empty" className="alert alert-info">
              <span>
                <EmptyCatalogMessage sourceCount={browse.data.source_count} />
              </span>
            </div>
          )}
          {browse.data.status === "available" && (
            <div id="plugin-catalog" className="divide-y divide-base-300 rounded-box bg-base-200">
              {browse.data.catalog.map((item) => {
                const key = catalogKey(item);
                return (
                  <div
                    key={key}
                    id={`catalog-row-${key}`}
                    className="flex flex-col justify-between gap-3 p-3 sm:flex-row sm:items-center sm:p-4"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-medium">{item.name}</span>
                        <span className="text-xs text-base-content/50">v{item.version}</span>
                        {item.installed_version && item.installed_version !== item.version && (
                          <span className="text-xs text-base-content/50">
                            {t("(installed v%{version})", { version: item.installed_version })}
                          </span>
                        )}
                        {item.source_id && (
                          <span
                            id={`catalog-third-party-${key}`}
                            className="badge badge-warning badge-outline badge-sm max-w-full truncate"
                          >
                            {t("Third-party · %{name}", { name: item.source_name ?? "" })}
                          </span>
                        )}
                      </div>
                      <PluginDescription
                        id={`catalog-description-${key}`}
                        text={item.description}
                      />
                      {item.state === "other_source" && (
                        <p className="text-xs text-base-content/60">
                          {t("Installed from %{source}", { source: item.installed_from ?? "" })}
                        </p>
                      )}
                    </div>
                    {(item.state === "installed" || item.state === "bundled") && (
                      <span id={`catalog-state-${key}`} className="badge badge-ghost badge-sm">
                        {item.state === "bundled" ? t("Bundled") : t("Installed")}
                      </span>
                    )}
                    {item.state !== "installed" && item.state !== "bundled" && (
                      <button
                        id={`install-${key}`}
                        type="button"
                        className="btn btn-primary btn-sm"
                        onClick={() => onReview(item)}
                      >
                        {installLabel(t, item)}
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
      <div className="modal-action">
        {/* SIMPLIFIED(page:/admin/plugins): Elixir's admin UI has no sideload; the SPA keeps it reachable from the store, off the default page so the header matches. */}
        <button id="sideload-plugin" type="button" className="btn btn-outline" onClick={onSideload}>
          {t("Sideload plugin")}
        </button>
        <button id="close-store" type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}
