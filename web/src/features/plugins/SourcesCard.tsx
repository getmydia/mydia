import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { errorText, Modal } from "../accounts/adminUi";
import { AdminSection, AdminTable, RowAction } from "./AdminKit";
import {
  addSource,
  listSources,
  type PluginSource,
  pluginsKeys,
  previewSource,
  removeSource,
  type SourcePreview,
} from "./api";
import { HeroIcon } from "./HeroIcon";

/** `AdminPluginsLive.SourcesComponent`: the official index, declared sources and UI-added ones. */
export function SourcesCard({
  adding,
  onAddingChange,
  onInstallFromFile,
}: {
  /** Whether the "Add a plugin source" dialog is open. */
  adding: boolean;
  onAddingChange: (adding: boolean) => void;
  onInstallFromFile: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [url, setUrl] = useState("");
  const [preview, setPreview] = useState<SourcePreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<PluginSource | null>(null);

  const sources = useQuery({ queryKey: pluginsKeys.sources, queryFn: listSources });

  // The page lists what the sources offer, so both change together.
  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: pluginsKeys.sources });
    void queryClient.invalidateQueries({ queryKey: pluginsKeys.store });
  };

  const closeAdd = () => {
    onAddingChange(false);
    setUrl("");
    setPreview(null);
    setError(null);
  };

  const previewMutation = useMutation({
    mutationFn: (value: string) => previewSource(value),
    onSuccess: (result) => {
      setPreview(result);
      setError(null);
    },
    onError: (err) => {
      setPreview(null);
      setError(errorText(err, t("An error occurred")));
    },
  });

  const addMutation = useMutation({
    mutationFn: (value: SourcePreview) =>
      addSource({ url: value.url, name: value.name, public_key: value.public_key }),
    onSuccess: () => {
      closeAdd();
      refresh();
    },
    onError: (err) => {
      setError(errorText(err, t("An error occurred")));
    },
  });

  const removeMutation = useMutation({
    mutationFn: (source: PluginSource) => removeSource(source.id ?? ""),
    onSuccess: () => {
      setRemoveTarget(null);
      refresh();
    },
  });

  const onCheck = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setPreview(null);
    setError(null);
    previewMutation.mutate(url);
  };

  const rows = sources.data ?? [];
  const sourceRowId = (source: PluginSource) =>
    source.official ? "source-row-official" : `source-row-${source.id}`;

  return (
    <div id="plugin-sources">
      <AdminSection title={t("Plugin sources")} icon="globe-alt">
        <div className="flex flex-wrap justify-end gap-2">
          <button
            id="sideload-plugin"
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={onInstallFromFile}
          >
            {t("Install from file")}
          </button>
          <button
            id="add-source"
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => onAddingChange(true)}
          >
            <HeroIcon name="plus" className="w-4 h-4" /> {t("Add source")}
          </button>
        </div>

        {sources.isError && (
          <div role="alert" className="alert alert-error">
            <span>{t("An error occurred")}</span>
          </div>
        )}

        {sources.isSuccess && (
          <AdminTable
            id="plugin-sources-table"
            rows={rows}
            rowId={sourceRowId}
            empty={t("No plugin sources.")}
            columns={[
              {
                label: t("Name"),
                cell: (source) => (
                  <span className="font-medium break-words">
                    {source.official ? t("Mydia plugin index") : source.name || source.url}
                  </span>
                ),
              },
              {
                label: "URL",
                cell: (source) => <span className="text-xs break-all">{source.url}</span>,
              },
              {
                label: t("Key"),
                cell: (source) => <span className="font-mono text-xs">{source.key_id}</span>,
              },
              { label: t("Plugins"), cell: (source) => source.plugin_count },
              {
                label: t("Status"),
                cell: (source) => (
                  <div className="flex flex-wrap items-center gap-1">
                    {source.official && (
                      <span className="badge badge-sm badge-ghost">{t("Official")}</span>
                    )}
                    {source.declared && (
                      <span
                        className="badge badge-sm badge-ghost"
                        title={t("Set in the environment or config file")}
                      >
                        {t("Declared")}
                      </span>
                    )}
                    {!source.enabled && (
                      <span className="badge badge-sm badge-ghost">{t("Disabled")}</span>
                    )}
                    {source.last_error && (
                      <span className="text-error text-xs break-words">{source.last_error}</span>
                    )}
                  </div>
                ),
              },
            ]}
            action={(source) =>
              source.removable ? (
                <RowAction
                  id={`remove-source-${source.id}`}
                  icon="trash"
                  title={t("Remove")}
                  destructive
                  onClick={() => setRemoveTarget(source)}
                />
              ) : null
            }
          />
        )}
      </AdminSection>

      {adding && (
        <Modal
          id="add-source-modal"
          icon="hero-plus-circle"
          title={t("Add a plugin source")}
          onClose={closeAdd}
        >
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
            {t(
              "Remove this source? Plugins installed from it keep running but stop receiving updates.",
            )}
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
    </div>
  );
}
