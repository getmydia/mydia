import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type PathMappingView,
  createPathMapping,
  deletePathMapping,
  downloadsKeys,
  pathMappingSuggestionsQuery,
  pathMappingsQuery,
  updatePathMapping,
} from "./api";

function errorText(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

export function AdminPathMappingsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const mappings = useQuery(pathMappingsQuery());
  const [flash, setFlash] = useState<Flash | null>(null);
  const [modal, setModal] = useState<PathMappingView | "new" | null>(null);
  const [deleting, setDeleting] = useState<PathMappingView | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Path Mappings")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.pathMappings() });

  const remove = useMutation({
    mutationFn: (mapping: PathMappingView) => deletePathMapping(mapping.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Path mapping deleted") });
      setDeleting(null);
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Failed to delete path mapping")) });
      setDeleting(null);
      void refresh();
    },
  });

  const editTip = t("Cannot edit environment-configured mappings");
  const deleteTip = t("Cannot delete environment-configured mappings");

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 className="text-3xl font-bold">{t("Path Mappings")}</h1>
          <p className="mt-1 text-sm text-base-content/70">
            {t("Translate paths reported by download clients into paths Mydia can see.")}{" "}
            {t("The longest matching prefix wins.")}
          </p>
        </div>
        <button
          type="button"
          id="new-path-mapping"
          className="btn btn-sm btn-primary"
          onClick={() => setModal("new")}
        >
          <Icon name="plus-circle" className="h-4 w-4" />
          {t("Add mapping")}
        </button>
      </div>

      <FlashBanner flash={flash} />

      {mappings.isLoading && <p className="text-base-content/60">{t("Loading…")}</p>}

      {mappings.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load path mappings")}</span>
          <button type="button" className="btn btn-sm" onClick={() => void mappings.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {mappings.data && mappings.data.length === 0 && (
        <p id="path-mappings-empty" className="py-6 text-base-content/70">
          {t(
            "No path mappings configured yet. Add one above, or set the %{remote} / %{local} environment variables.",
            { remote: "PATH_MAPPING_N_REMOTE", local: "PATH_MAPPING_N_LOCAL" },
          )}
        </p>
      )}

      {mappings.data && mappings.data.length > 0 && (
        <ul id="path-mappings" className="divide-y divide-base-300 rounded-box bg-base-200">
          {mappings.data.map((mapping) => (
            <li
              key={mapping.id}
              id={`path-mapping-${mapping.id}`}
              className="flex flex-wrap items-center justify-between gap-3 p-4"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2 font-mono text-sm break-all">
                  <span>{mapping.remote_prefix}</span>
                  <Icon name="arrow-right-circle" className="h-4 w-4 shrink-0 opacity-50" />
                  <span>{mapping.local_prefix}</span>
                  {mapping.runtime && (
                    <span
                      className="badge badge-primary badge-xs gap-1 font-sans"
                      title={t("Configured via environment variables (read-only)")}
                    >
                      <Icon name="shield-exclamation" className="h-3 w-3" />
                      ENV
                    </span>
                  )}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-1">
                <span title={mapping.runtime ? editTip : undefined}>
                  <button
                    type="button"
                    id={`edit-path-mapping-${mapping.id}`}
                    className="btn btn-ghost btn-sm"
                    disabled={mapping.runtime}
                    onClick={() => setModal(mapping)}
                  >
                    {t("Edit")}
                  </button>
                </span>
                <span title={mapping.runtime ? deleteTip : undefined}>
                  <button
                    type="button"
                    id={`delete-path-mapping-${mapping.id}`}
                    className="btn btn-ghost btn-sm text-error"
                    disabled={mapping.runtime}
                    onClick={() => setDeleting(mapping)}
                  >
                    {t("Delete")}
                  </button>
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}

      {modal !== null && (
        <PathMappingModal
          mapping={modal === "new" ? null : modal}
          onClose={() => setModal(null)}
          onSaved={() => {
            setModal(null);
            setFlash({ kind: "info", text: t("Path mapping saved") });
            void refresh();
          }}
        />
      )}

      {deleting && (
        <Modal
          id="delete-path-mapping-modal"
          title={t("Delete path mapping?")}
          onClose={() => setDeleting(null)}
        >
          <p className="text-base-content/80">
            {t("Are you sure you want to delete this path mapping?")}
          </p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              id="confirm-delete-path-mapping"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(deleting)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function PathMappingModal({
  mapping,
  onClose,
  onSaved,
}: {
  mapping: PathMappingView | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const suggestions = useQuery(pathMappingSuggestionsQuery(true));
  const [remotePrefix, setRemotePrefix] = useState(mapping?.remote_prefix ?? "");
  const [localPrefix, setLocalPrefix] = useState(mapping?.local_prefix ?? "");
  const [error, setError] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: async () => {
      if (!remotePrefix.trim()) throw new Error(t("remote_prefix can't be blank"));
      if (!localPrefix.trim()) throw new Error(t("local_prefix can't be blank"));
      const input = {
        remote_prefix: remotePrefix.trim(),
        local_prefix: localPrefix.trim(),
      };
      return mapping ? updatePathMapping(mapping.id, input) : createPathMapping(input);
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: downloadsKeys.pathMappings() });
      onSaved();
    },
    onError: (e) => setError(e instanceof Error && !(e instanceof ApiFailure) ? e.message : errorText(e, t("Failed to save path mapping"))),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    save.mutate();
  };

  const remoteSuggestions = suggestions.data ?? [];

  return (
    <Modal
      id="path-mapping-modal"
      title={mapping ? t("Edit Path Mapping") : t("Add Path Mapping")}
      subtitle={mapping ? t("Update path translation") : t("Configure a new path translation")}
      onClose={onClose}
    >
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        <div>
          <label htmlFor="path-mapping-remote" className="label-text mb-1 block">
            {t("Remote prefix")}
          </label>
          <input
            id="path-mapping-remote"
            className="input input-bordered w-full"
            placeholder="/downloads/complete"
            list="remote-prefix-suggestions"
            autoComplete="off"
            value={remotePrefix}
            onChange={(e) => setRemotePrefix(e.target.value)}
          />
          <datalist id="remote-prefix-suggestions">
            {remoteSuggestions.map((value) => (
              <option key={value} value={value} />
            ))}
          </datalist>
          {remoteSuggestions.length > 0 && (
            <p className="mt-1 text-xs text-base-content/60">
              {t(
                "Suggestions come from downloads that failed to import because their reported path could not be mapped.",
              )}
            </p>
          )}
        </div>
        <div>
          <label htmlFor="path-mapping-local" className="label-text mb-1 block">
            {t("Local prefix")}
          </label>
          <input
            id="path-mapping-local"
            className="input input-bordered w-full"
            placeholder="/data/torrents/complete"
            autoComplete="off"
            value={localPrefix}
            onChange={(e) => setLocalPrefix(e.target.value)}
          />
        </div>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {mapping ? t("Save Changes") : t("Add Mapping")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
