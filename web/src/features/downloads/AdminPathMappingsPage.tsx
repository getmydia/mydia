import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner } from "../accounts/adminUi";
import { labelledError } from "../accounts/messages";
import { useDebouncedValue } from "../library/useDebouncedValue";
import { AdminList, AdminModal, AdminRow, EnvLockBadge, RowAction, RowActions } from "./AdminList";
import { AdminPage } from "./AdminPage";
import {
  createPathMapping,
  deletePathMapping,
  downloadsKeys,
  type PathMappingView,
  pathMappingDirectoriesQuery,
  pathMappingSuggestionsQuery,
  pathMappingsQuery,
  updatePathMapping,
} from "./api";
import { TextField } from "./Field";
import { HeroIcon } from "./heroIcons";

function errorText(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

/** `/admin/path-mappings` (`AdminPathMappingsLive.Index`). */
export function AdminPathMappingsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const mappings = useQuery(pathMappingsQuery());
  const [flash, setFlash] = useState<Flash | null>(null);
  const [modal, setModal] = useState<PathMappingView | "new" | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Path Mappings")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.pathMappings() });

  const remove = useMutation({
    mutationFn: (mapping: PathMappingView) => deletePathMapping(mapping.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Path mapping deleted") });
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Failed to delete path mapping")) });
      void refresh();
    },
  });

  const rows = mappings.data ?? [];

  return (
    <AdminPage
      page="path_mappings"
      count={mappings.data ? rows.length : null}
      actions={
        <button
          id="new-path-mapping"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setModal("new")}
        >
          <HeroIcon name="plus" className="w-4 h-4" /> {t("Add mapping")}
        </button>
      }
    >
      <FlashBanner flash={flash} />

      <p className="text-sm text-base-content/70">
        {t("Translate paths reported by download clients into paths Mydia can see.")}{" "}
        {t("The longest matching prefix wins.")}
      </p>

      {mappings.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load path mappings")}</span>
          <button type="button" className="btn btn-sm" onClick={() => void mappings.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {mappings.data && (
        <AdminList
          id="path-mappings"
          items={rows}
          empty={t(
            "No path mappings configured yet. Add one above, or set the %{remote} / %{local} environment variables.",
            { remote: "PATH_MAPPING_N_REMOTE", local: "PATH_MAPPING_N_LOCAL" },
          )}
          row={(mapping) => (
            <AdminRow
              key={mapping.id}
              id={`path-mapping-${mapping.id}`}
              title={
                <>
                  <span className="font-mono text-sm break-all inline-flex items-center gap-2 flex-wrap">
                    <span>{mapping.remote_prefix}</span>
                    <HeroIcon name="arrow-right" className="w-4 h-4 opacity-50 shrink-0" />
                    <span>{mapping.local_prefix}</span>
                  </span>
                  {mapping.runtime && <EnvLockBadge />}
                </>
              }
              actions={
                <RowActions>
                  <RowAction
                    id={`edit-path-mapping-${mapping.id}`}
                    icon="pencil"
                    title={t("Edit")}
                    disabled={mapping.runtime}
                    disabledReason={
                      mapping.runtime ? t("Cannot edit environment-configured mappings") : null
                    }
                    onClick={() => setModal(mapping)}
                  />
                  <RowAction
                    id={`delete-path-mapping-${mapping.id}`}
                    icon="trash"
                    title={t("Delete")}
                    destructive
                    disabled={mapping.runtime}
                    disabledReason={
                      mapping.runtime ? t("Cannot delete environment-configured mappings") : null
                    }
                    onClick={() => {
                      if (window.confirm(t("Are you sure you want to delete this path mapping?"))) {
                        remove.mutate(mapping);
                      }
                    }}
                  />
                </RowActions>
              }
            />
          )}
        />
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
    </AdminPage>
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
  const directories = useQuery(pathMappingDirectoriesQuery(useDebouncedValue(localPrefix, 200)));

  const save = useMutation({
    mutationFn: async () => {
      if (!remotePrefix.trim()) {
        throw new Error("remote_prefix can't be blank");
      }
      if (!localPrefix.trim()) {
        throw new Error("local_prefix can't be blank");
      }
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
    onError: (e) =>
      setError(
        labelledError(
          t,
          e instanceof Error && !(e instanceof ApiFailure)
            ? e.message
            : errorText(e, "Failed to save path mapping"),
          { remote_prefix: t("Remote prefix"), local_prefix: t("Local prefix") },
        ),
      ),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    save.mutate();
  };

  const remoteSuggestions = suggestions.data ?? [];

  return (
    <AdminModal
      id="path-mapping-modal"
      icon={mapping ? "pencil-square" : "plus-circle"}
      title={mapping ? t("Edit Path Mapping") : t("Add Path Mapping")}
      subtitle={mapping ? t("Update path translation") : t("Configure a new path translation")}
      onClose={onClose}
    >
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form id="path-mapping-form" onSubmit={submit} noValidate>
        <div className="space-y-5">
          <div>
            <TextField
              id="path-mapping-remote"
              type="text"
              label={t("Remote prefix")}
              placeholder="/downloads/complete"
              list="remote-prefix-suggestions"
              autoComplete="off"
              required
              value={remotePrefix}
              onChange={(e) => setRemotePrefix(e.target.value)}
            />
            <datalist id="remote-prefix-suggestions">
              {remoteSuggestions.map((value) => (
                <option key={value} value={value} />
              ))}
            </datalist>
            {remoteSuggestions.length > 0 && (
              <p className="text-xs text-base-content/60 mt-1">
                {t(
                  "Suggestions come from downloads that failed to import because their reported path could not be mapped.",
                )}
              </p>
            )}
          </div>
          <div>
            <TextField
              id="path-mapping-local"
              type="text"
              label={t("Local prefix")}
              placeholder="/data/torrents/complete"
              list="local-prefix-suggestions"
              autoComplete="off"
              required
              value={localPrefix}
              onChange={(e) => setLocalPrefix(e.target.value)}
            />
            <datalist id="local-prefix-suggestions">
              {(directories.data ?? []).map((value) => (
                <option key={value} value={value} />
              ))}
            </datalist>
            <p className="text-xs text-base-content/60 mt-1">
              {t("As you type, Mydia suggests matching directories on its own filesystem.")}
            </p>
          </div>
        </div>
        <div className="modal-action mt-6 pt-4 border-t border-base-300 sticky bottom-0 bg-base-100">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary gap-2" disabled={save.isPending}>
            <HeroIcon name="check" className="w-4 h-4" />
            {mapping ? t("Save Changes") : t("Add Mapping")}
          </button>
        </div>
      </form>
    </AdminModal>
  );
}
