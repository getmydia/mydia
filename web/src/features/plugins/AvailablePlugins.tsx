import type { UseQueryResult } from "@tanstack/react-query";
import { useT } from "../../i18n";
import { AdminSection } from "./AdminKit";
import type { PluginStore, PluginStoreItem } from "./api";
import { PluginCard } from "./PluginCard";
import { EmptyCatalogMessage } from "./PluginDescription";
import { catalogKey } from "./sections";

const PLACEHOLDERS = ["a", "b", "c"];

/** The store plugins that are not installed, or why there are none to show. */
export function AvailablePlugins({
  store,
  available,
  onInstall,
  onAddSource,
}: {
  store: UseQueryResult<PluginStore>;
  available: PluginStoreItem[];
  onInstall: (item: PluginStoreItem) => void;
  onAddSource: () => void;
}) {
  const t = useT();
  return (
    <AdminSection
      id="plugins-available"
      title={t("Available")}
      icon="squares-plus"
      count={available.length}
    >
      {store.isPending && (
        <div id="store-loading" className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
          {PLACEHOLDERS.map((key) => (
            <div key={key} className="skeleton h-40 rounded-box" />
          ))}
        </div>
      )}
      <StoreError store={store} />
      {store.isSuccess && !store.data.error && available.length === 0 && (
        <div id="catalog-empty" className="alert alert-info">
          <EmptyStore store={store.data} onAddSource={onAddSource} />
        </div>
      )}
      {available.length > 0 && (
        <div id="plugin-catalog" className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
          {available.map((item) => (
            <PluginCard key={catalogKey(item)} item={item} onInstall={onInstall} />
          ))}
        </div>
      )}
    </AdminSection>
  );
}

function StoreError({ store }: { store: UseQueryResult<PluginStore> }) {
  const t = useT();
  const partial = store.isSuccess ? store.data.error : null;
  if (!store.isError && !partial) {
    return null;
  }
  return (
    <div id="browse-error" role="alert" className="alert alert-error">
      <span className="min-w-0 break-words">
        {store.data && partial
          ? t.nt(
              "%{failed} of %{total} source could not be loaded: %{error}",
              "%{failed} of %{total} sources could not be loaded: %{error}",
              store.data.source_count,
              { failed: store.data.failed_count, total: store.data.source_count, error: partial },
            )
          : t("Could not load the plugin store.")}
      </span>
      <button
        type="button"
        className="btn btn-sm"
        disabled={store.isFetching}
        onClick={() => void store.refetch()}
      >
        {t("Try again")}
      </button>
    </div>
  );
}

function EmptyStore({ store, onAddSource }: { store: PluginStore; onAddSource: () => void }) {
  const t = useT();
  if (store.source_count === 0) {
    return (
      <>
        <span>{t("No plugin sources.")}</span>
        <button type="button" className="btn btn-sm" onClick={onAddSource}>
          {t("Add source")}
        </button>
      </>
    );
  }
  return (
    <span>
      {store.catalog.length > 0 ? (
        t("You have every plugin from your sources.")
      ) : (
        <EmptyCatalogMessage sourceCount={store.source_count} />
      )}
    </span>
  );
}
