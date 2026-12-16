import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type PluginSource,
  addSource,
  listSources,
  pluginErrorMessage,
  pluginsKeys,
  previewSource,
  removeSource,
  type SourcePreview,
} from "./api";

/** `AdminPluginsLive.SourcesComponent`: the official index, declared sources and UI-added ones. */
export function SourcesCard() {
  const t = useT();
  const queryClient = useQueryClient();
  const [adding, setAdding] = useState(false);
  const [url, setUrl] = useState("");
  const [preview, setPreview] = useState<SourcePreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<PluginSource | null>(null);

  const sources = useQuery({ queryKey: pluginsKeys.sources, queryFn: listSources });

  const previewMutation = useMutation({
    mutationFn: (value: string) => previewSource(value),
    onSuccess: (result) => {
      setPreview(result);
      setError(null);
    },
    onError: (err) => {
      setPreview(null);
      setError(pluginErrorMessage(err, t("An error occurred")));
    },
  });

  const addMutation = useMutation({
    mutationFn: (value: SourcePreview) =>
      addSource({ url: value.url, name: value.name, public_key: value.public_key }),
    onSuccess: () => {
      setAdding(false);
      setPreview(null);
      setError(null);
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.sources });
    },
    onError: (err) => {
      setError(pluginErrorMessage(err, t("An error occurred")));
    },
  });

  const removeMutation = useMutation({
    mutationFn: (source: PluginSource) => removeSource(source.id ?? ""),
    onSuccess: () => {
      setRemoveTarget(null);
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.sources });
    },
  });

  const openAdd = () => {
    setAdding(true);
    setUrl("");
    setPreview(null);
    setError(null);
  };

  const closeAdd = () => {
    setAdding(false);
    setPreview(null);
    setError(null);
  };

  const onCheck = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setPreview(null);
    setError(null);
    previewMutation.mutate(url);
  };

  const rows = sources.data ?? [];

  return (
    <section
      id="plugin-sources"
      aria-label={t("Plugin sources")}
      className="space-y-3 rounded-lg border border-base-300 bg-base-200 p-4"
    >
      <div className="flex items-center justify-between gap-3">
        <h3 className="flex items-center gap-2 font-semibold">
          <Icon name="globe-alt" className="h-5 w-5 text-base-content/60" />
          {t("Plugin sources")}
        </h3>
        <button id="add-source" type="button" className="btn btn-primary btn-sm" onClick={openAdd}>
          <Icon name="plus-circle" className="h-4 w-4" />
          {t("Add source")}
        </button>
      </div>

      {sources.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {sources.isSuccess && rows.length === 0 && (
        <p className="text-sm text-base-content/60">{t("No plugin sources.")}</p>
      )}

      {rows.length > 0 && (
        <div className="overflow-x-auto">
          <table id="plugin-sources-table" className="table table-sm">
            <thead>
              <tr>
                <th>{t("Name")}</th>
                <th>URL</th>
                <th>{t("Key")}</th>
                <th>{t("Plugins")}</th>
                <th>{t("Status")}</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {rows.map((source) => {
                const rowId = source.official ? "source-row-official" : `source-row-${source.id}`;
                return (
                  <tr key={rowId} id={rowId}>
                    <td className="break-words font-medium">
                      {source.official ? t("Mydia plugin index") : source.name || source.url}
                    </td>
                    <td className="text-xs break-all">{source.url}</td>
                    <td className="font-mono text-xs">{source.key_id ?? "—"}</td>
                    <td>{source.plugin_count ?? "—"}</td>
                    <td>
                      <div className="flex flex-wrap items-center gap-1">
                        {source.official && <span className="badge badge-ghost badge-sm">{t("Official")}</span>}
                        {source.declared && (
                          <span className="badge badge-ghost badge-sm" title={t("Set in the environment or config file")}>
                            {t("Declared")}
                          </span>
                        )}
                        {!source.enabled && <span className="badge badge-ghost badge-sm">{t("Disabled")}</span>}
                        {source.last_error && (
                          <span className="text-xs break-words text-error">{source.last_error}</span>
                        )}
                      </div>
                    </td>
                    <td>
                      {source.removable && (
                        <button
                          id={`remove-source-${source.id}`}
                          type="button"
                          className="btn btn-ghost btn-xs text-error"
                          title={t("Remove")}
                          aria-label={t("Remove")}
                          onClick={() => setRemoveTarget(source)}
                        >
                          <Icon name="trash" className="h-4 w-4" />
                        </button>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {adding && (
        <Modal id="add-source-modal" title={t("Add a plugin source")} onClose={closeAdd}>
          <form id="add-source-form" onSubmit={onCheck}>
            <label className="label" htmlFor="source-url">
              <span className="label-text">{t("Catalog URL")}</span>
            </label>
            <input
              id="source-url"
              type="url"
              className="input input-bordered w-full"
              placeholder="https://example.com/index.json"
              value={url}
              onChange={(event) => setUrl(event.target.value)}
            />
            <button
              type="submit"
              className="btn btn-outline btn-sm mt-3"
              disabled={previewMutation.isPending}
            >
              {previewMutation.isPending && <span className="loading loading-spinner loading-xs" />}
              {t("Check source")}
            </button>
          </form>

          {error && (
            <div id="source-error" role="alert" className="alert alert-error mt-4 text-sm">
              <span className="min-w-0 break-words">{error}</span>
            </div>
          )}

          {preview && (
            <div id="source-preview" className="mt-4 space-y-3">
              <dl className="space-y-1 text-sm">
                <div>
                  <dt className="text-xs text-base-content/60">{t("Name")}</dt>
                  <dd className="font-medium break-words">{preview.name}</dd>
                </div>
                <div>
                  <dt className="text-xs text-base-content/60">URL</dt>
                  <dd className="break-all">{preview.url}</dd>
                </div>
                <div>
                  <dt className="text-xs text-base-content/60">{t("Signing key")}</dt>
                  <dd className="font-mono">{preview.fingerprint}</dd>
                </div>
                <div>
                  <dt className="text-xs text-base-content/60">{t("Plugins listed")}</dt>
                  <dd>{preview.plugin_count}</dd>
                </div>
              </dl>
              <div className="alert alert-warning text-sm">
                <span>
                  {t(
                    "Adding this source trusts whoever holds the signing key %{fingerprint}. Mydia has not reviewed its plugins. Compare the fingerprint with the one the publisher gives you before you continue.",
                    { fingerprint: preview.fingerprint },
                  )}
                </span>
              </div>
            </div>
          )}

          <div className="mt-6 flex justify-end gap-2">
            <button id="cancel-source" type="button" className="btn btn-ghost" onClick={closeAdd}>
              {t("Cancel")}
            </button>
            {preview && (
              <button
                id="confirm-source"
                type="button"
                className="btn btn-primary"
                disabled={addMutation.isPending}
                onClick={() => addMutation.mutate(preview)}
              >
                {t("Trust and add")}
              </button>
            )}
          </div>
        </Modal>
      )}

      {removeTarget && (
        <Modal
          id="remove-source-confirm"
          title={t("Remove source?")}
          onClose={() => setRemoveTarget(null)}
        >
          <p className="text-sm">
            {t("Remove this source? Plugins installed from it keep running but stop receiving updates.")}
          </p>
          <div className="mt-6 flex justify-end gap-2">
            <button type="button" className="btn btn-ghost" onClick={() => setRemoveTarget(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={removeMutation.isPending}
              onClick={() => removeMutation.mutate(removeTarget)}
            >
              {t("Remove")}
            </button>
          </div>
        </Modal>
      )}
    </section>
  );
}
