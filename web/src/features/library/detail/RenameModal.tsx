import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { answer, useRefreshLibrary } from "./request";

type Row = components["schemas"]["LibraryRenameRow"];

/** `RenameSelection.groups/1`: runs of rows of one season; a movie's rows are one `null` group. */
function groups(rows: Row[]): { season: number | null; rows: Row[] }[] {
  const out: { season: number | null; rows: Row[] }[] = [];
  for (const row of rows) {
    const season = row.season_number ?? null;
    const last = out.at(-1);
    if (last && last.season === season) {
      last.rows.push(row);
    } else {
      out.push({ season, rows: [row] });
    }
  }
  return out;
}

function RenameRow({
  row,
  selected,
  onToggle,
}: {
  row: Row;
  selected: boolean;
  onToggle: () => void;
}) {
  const t = useT();
  const names = (
    <div className="min-w-0 flex-1">
      <div className="truncate font-mono text-base-content/60" title={row.current_filename}>
        {row.current_filename}
      </div>
      {row.changed && (
        <div className="mt-0.5 flex items-center gap-1">
          <HeroIcon name="arrow-right" className="h-3 w-3 flex-shrink-0 text-primary" />
          <div
            className="truncate font-mono font-medium text-primary"
            title={row.proposed_filename}
          >
            {row.proposed_filename}
          </div>
        </div>
      )}
    </div>
  );
  const frame = "flex items-center gap-2 rounded-lg border border-base-300 bg-base-100 p-2 text-xs";
  if (!row.changed) {
    return (
      <div className={frame}>
        <span className="badge badge-ghost badge-xs">{t("Same")}</span>
        {names}
      </div>
    );
  }
  return (
    <label className={`${frame} cursor-pointer transition-colors hover:border-primary/40`}>
      <input
        type="checkbox"
        id={`rename-file-${row.file_id}`}
        className="checkbox checkbox-primary checkbox-xs"
        checked={selected}
        onChange={onToggle}
      />
      {names}
    </label>
  );
}

/** `RenameModal.rename_files_modal/1`: present and proposed names, picked per file or season. */
export function RenameModal({ itemId, onClose }: { itemId: string; onClose: () => void }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const path = { id: itemId };
  const list = useQuery({
    queryKey: [...libraryKey, "rename", itemId],
    // The names on disk now, not those of the last time it was open.
    gcTime: 0,
    queryFn: () => answer(api.GET("/api/v1/library/items/{id}/rename", { params: { path } })),
  });
  const rows = list.data?.files ?? [];
  const changed = (of: Row[]) => of.filter((r) => r.changed).map((r) => r.file_id);
  // Everything that would change, until someone picks.
  const [picked, setPicked] = useState<Set<string> | null>(null);
  const selected = picked ?? new Set(changed(rows));
  const toggle = (ids: string[], on: boolean) => {
    const next = new Set(selected);
    for (const id of ids) {
      if (on) {
        next.add(id);
      } else {
        next.delete(id);
      }
    }
    setPicked(next);
  };
  const rename = useMutation({
    mutationFn: () =>
      answer(
        api.POST("/api/v1/library/items/{id}/rename", {
          params: { path },
          body: { file_ids: [...selected] },
        }),
      ),
    onSuccess: ({ renamed, failed }) => {
      if (failed === 0) {
        flash(
          "info",
          t.nt(
            "Successfully renamed %{count} file",
            "Successfully renamed %{count} files",
            renamed,
          ),
        );
      } else if (renamed === 0) {
        flash("error", t("Failed to rename all files"));
      } else {
        flash(
          "info",
          t.nt(
            "Renamed %{count} file, %{failed} failed",
            "Renamed %{count} files, %{failed} failed",
            renamed,
            { failed },
          ),
        );
      }
      refresh();
      onClose();
    },
    onError: () => {
      flash("error", t("File rename failed unexpectedly"));
      onClose();
    },
  });
  return (
    <div
      className="modal modal-open"
      id="rename-files-modal"
      role="dialog"
      aria-modal="true"
      aria-label={t("Rename Files")}
    >
      <div className="modal-box flex max-h-[85vh] max-w-4xl flex-col p-0">
        <div className="sticky top-0 z-10 border-b border-base-300 bg-base-100 px-4 py-3">
          <div className="flex items-center justify-between gap-4">
            <h3 className="text-lg font-bold">{t("Rename Files")}</h3>
            <button
              type="button"
              className="btn btn-circle btn-ghost btn-xs"
              aria-label={t("Close")}
              onClick={onClose}
            >
              <HeroIcon name="x-mark" className="h-4 w-4" />
            </button>
          </div>
        </div>
        <div className="flex-1 overflow-y-auto p-3">
          {list.isPending ? (
            <div className="flex justify-center py-12">
              <span className="loading loading-spinner loading-lg" role="status" />
            </div>
          ) : list.isError ? (
            <div role="alert" className="alert alert-error">
              {t("An error occurred")}
            </div>
          ) : rows.length === 0 ? (
            <div className="flex flex-col items-center justify-center py-12 text-center">
              <HeroIcon name="exclamation-circle" className="mb-3 h-12 w-12 text-base-content/20" />
              <h3 className="mb-1 text-lg font-semibold text-base-content/70">
                {t("No Files to Rename")}
              </h3>
              <p className="text-sm text-base-content/50">
                {t("There are no media files to rename.")}
              </p>
            </div>
          ) : (
            <div className="space-y-3">
              {groups(rows).map(({ season, rows: group }) => {
                const ids = changed(group);
                const count = ids.filter((id) => selected.has(id)).length;
                const unchanged = group.length - ids.length;
                return (
                  <section
                    key={season ?? "movie"}
                    id={season === null ? undefined : `rename-season-${season}`}
                  >
                    {season !== null && ids.length === 0 && (
                      <div className="flex items-center gap-2 px-1 py-1 text-xs text-base-content/50">
                        <span className="badge badge-ghost badge-sm font-semibold">S{season}</span>
                        {t.nt(
                          "%{count} file already matches",
                          "All %{count} files already match",
                          group.length,
                        )}
                      </div>
                    )}
                    {season !== null && ids.length > 0 && (
                      <label className="flex cursor-pointer items-center gap-2 px-1 py-1">
                        <input
                          type="checkbox"
                          id={`rename-season-${season}-toggle`}
                          className="checkbox checkbox-primary checkbox-sm"
                          checked={count === ids.length}
                          onChange={() => toggle(ids, count !== ids.length)}
                        />
                        <span className="badge badge-primary badge-sm font-semibold">
                          S{season}
                        </span>
                        <span className="text-xs text-base-content/70">
                          {t("%{picked} of %{total} selected", {
                            picked: count,
                            total: ids.length,
                          })}
                          {unchanged > 0 && ` · ${t("%{count} unchanged", { count: unchanged })}`}
                        </span>
                      </label>
                    )}
                    {(season === null || ids.length > 0) && (
                      <div className="mt-1 space-y-1.5">
                        {group.map((row) => (
                          <RenameRow
                            key={row.file_id}
                            row={row}
                            selected={selected.has(row.file_id)}
                            onToggle={() => toggle([row.file_id], !selected.has(row.file_id))}
                          />
                        ))}
                      </div>
                    )}
                  </section>
                );
              })}
            </div>
          )}
        </div>
        <div className="sticky bottom-0 border-t border-base-300 bg-base-100 px-4 py-2">
          {rows.length === 0 ? (
            <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
              {t("Close")}
            </button>
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex items-center gap-3 text-xs text-base-content/70">
                <span id="rename-selected-count">
                  {t("%{count} selected", { count: selected.size })}
                </span>
                <button
                  type="button"
                  id="rename-select-all"
                  className="link link-hover"
                  disabled={rename.isPending}
                  onClick={() => setPicked(new Set(changed(rows)))}
                >
                  {t("Select all")}
                </button>
                <button
                  type="button"
                  id="rename-clear"
                  className="link link-hover"
                  disabled={rename.isPending}
                  onClick={() => setPicked(new Set())}
                >
                  {t.pt("selection", "Clear")}
                </button>
              </div>
              <div className="flex gap-2">
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={rename.isPending}
                  onClick={onClose}
                >
                  {t("Cancel")}
                </button>
                <button
                  type="button"
                  id="rename-confirm"
                  className="btn btn-primary btn-sm"
                  disabled={rename.isPending || selected.size === 0}
                  onClick={() => rename.mutate()}
                >
                  {rename.isPending ? (
                    <>
                      <span className="loading loading-spinner loading-xs" /> {t("Renaming...")}
                    </>
                  ) : (
                    <>
                      <HeroIcon name="check" className="h-4 w-4" /> {t("Rename")}
                    </>
                  )}
                </button>
              </div>
            </div>
          )}
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
