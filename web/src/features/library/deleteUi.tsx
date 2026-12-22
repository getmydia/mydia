import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { answer } from "./detail/request";
import { Icon } from "./icons";
import { formatFileSize } from "./PosterCard";

type File = components["schemas"]["LibraryMediaFile"];
type Season = components["schemas"]["LibrarySeason"];
type T = ReturnType<typeof useT>;

export type DeleteMode = "library_only" | "trash" | "permanent";

function confirmLabel(t: T, mode: DeleteMode): string {
  if (mode === "permanent") {
    return t("Delete permanently");
  }
  if (mode === "library_only") {
    return t("Remove from library");
  }
  return t("Move to trash");
}

function confirmClass(mode: DeleteMode): string {
  if (mode === "permanent") {
    return "btn-error";
  }
  if (mode === "library_only") {
    return "btn-primary";
  }
  return "btn-warning";
}

/** `DeleteModals.delete_mode_options/1`: the three-way file delete choice. */
function ModeOptions({
  mode,
  onChange,
}: {
  mode: DeleteMode;
  onChange: (mode: DeleteMode) => void;
}) {
  const t = useT();
  const options: { value: DeleteMode; title: string; description: string; cls: string }[] = [
    {
      value: "library_only",
      title: t("Remove from library, leave the file on disk"),
      description: t("A later scan will find the file again and re-import it"),
      cls: "border-primary bg-primary/10",
    },
    {
      value: "trash",
      title: t("Move to trash"),
      description: t("Recoverable from Configuration > Trash until it is purged"),
      cls: "border-warning bg-warning/10",
    },
    {
      value: "permanent",
      title: t("Delete permanently"),
      description: t("Erases the file now, with no way to undo it"),
      cls: "border-error bg-error/10",
    },
  ];
  return (
    <div className="mb-5 space-y-2.5">
      {options.map((option) => (
        <label
          key={option.value}
          className={`flex cursor-pointer items-start gap-3 rounded-lg border-2 p-3.5 ${
            mode === option.value ? option.cls : "border-base-300"
          }`}
        >
          <input
            type="radio"
            name="file_delete_mode"
            value={option.value}
            className={`radio mt-0.5 flex-shrink-0 ${
              option.value === "permanent"
                ? "radio-error"
                : option.value === "trash"
                  ? "radio-warning"
                  : "radio-primary"
            }`}
            checked={mode === option.value}
            onChange={() => onChange(option.value)}
          />
          <div>
            <div className="mb-1 font-medium">{option.title}</div>
            <div className="text-sm opacity-75">{option.description}</div>
          </div>
        </label>
      ))}
    </div>
  );
}

/** `DeleteModals.file_delete_confirm_modal/1`. */
export function FileDeleteModal({
  file,
  busy = false,
  onClose,
  onConfirm,
}: {
  file: File;
  busy?: boolean;
  onClose: () => void;
  onConfirm: (mode: DeleteMode) => void;
}) {
  const t = useT();
  const [mode, setMode] = useState<DeleteMode>("trash");
  const path = file.path ?? file.relative_path ?? "";
  return (
    <div
      id="file-delete-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="file-delete-title"
    >
      <div className="modal-box">
        <h3 id="file-delete-title" className="mb-4 text-lg font-bold">
          {t("Delete Media File?")}
        </h3>
        <div className="mb-4 rounded-box bg-base-200 p-3">
          <p className="font-mono text-sm break-all text-base-content/70">{path}</p>
          <p className="mt-2 text-sm">
            <span className="font-semibold">{t("Size:")}</span> {formatFileSize(file.size)}
          </p>
        </div>
        <form id="file-delete-form" onSubmit={(e) => e.preventDefault()}>
          <ModeOptions mode={mode} onChange={setMode} />
        </form>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="file-delete-confirm"
            type="button"
            disabled={busy}
            className={`btn ${confirmClass(mode)}`}
            onClick={() => onConfirm(mode)}
          >
            <Icon name="trash" className="h-4 w-4" />
            {confirmLabel(t, mode)}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

export type SeasonFilePlan = {
  seasonNumber: number;
  /** Every episode in the season, in the detail response's order. */
  episodeIds: string[];
  /** Files only this season holds; what the delete removes. */
  files: File[];
  /** Multi-season files the delete must leave alone. */
  blocked: File[];
  blockedCount: number;
  bytes: number;
  /** Episodes of this season whose file is blocked (they stay monitored). */
  blockedEpisodeIds: string[];
  /** Every file's covering episode ids across the whole show. */
  fileEpisodes: Record<string, string[]>;
};

/**
 * The SPA half of `Mydia.Library.Trash.episode_files_for_removal/1`: unique
 * files of the season's episodes, split into removable and blocked by whether
 * a file also covers an episode in another season.
 */
export function seasonFilePlan(seasons: Season[], seasonNumber: number): SeasonFilePlan {
  const all = seasons.flatMap((s) => s.episodes);
  const target = all.filter((e) => e.season_number === seasonNumber);
  const targetIds = new Set(target.map((e) => e.id));
  const entries = new Map<
    string,
    { file: File; seasons: Set<number>; episodes: string[]; inTarget: boolean }
  >();
  for (const episode of all) {
    for (const file of episode.files) {
      let entry = entries.get(file.id);
      if (!entry) {
        entry = { file, seasons: new Set(), episodes: [], inTarget: false };
        entries.set(file.id, entry);
      }
      entry.seasons.add(episode.season_number);
      entry.episodes.push(episode.id);
      if (targetIds.has(episode.id)) {
        entry.inTarget = true;
      }
    }
  }
  const files: File[] = [];
  const blocked: File[] = [];
  const fileEpisodes: Record<string, string[]> = {};
  for (const [id, entry] of entries) {
    fileEpisodes[id] = [...new Set(entry.episodes)];
    if (!entry.inTarget) {
      continue;
    }
    const onlyTarget = [...entry.seasons].every((s) => s === seasonNumber);
    if (onlyTarget) {
      files.push(entry.file);
    } else {
      blocked.push(entry.file);
    }
  }
  const blockedIds = new Set(blocked.map((f) => f.id));
  const blockedEpisodeIds = target
    .filter((episode) => episode.files.some((file) => blockedIds.has(file.id)))
    .map((episode) => episode.id);
  return {
    seasonNumber,
    episodeIds: target.map((e) => e.id),
    files,
    blocked,
    blockedCount: blocked.length,
    bytes: files.reduce((n, f) => n + (f.size ?? 0), 0),
    blockedEpisodeIds,
    fileEpisodes,
  };
}

/** The season's episodes a delete must keep monitored (blocked or failed files still hold them). */
export function heldSeasonEpisodeIds(
  plan: SeasonFilePlan,
  failedFileIds: Set<string>,
): Set<string> {
  const held = new Set(plan.blockedEpisodeIds);
  const target = new Set(plan.episodeIds);
  for (const fileId of failedFileIds) {
    for (const episodeId of plan.fileEpisodes[fileId] ?? []) {
      if (target.has(episodeId)) {
        held.add(episodeId);
      }
    }
  }
  return held;
}

/** `DeleteModals.season_delete_confirm_modal/1`. */
export function SeasonDeleteModal({
  plan,
  busy = false,
  onClose,
  onConfirm,
}: {
  plan: SeasonFilePlan;
  busy?: boolean;
  onClose: () => void;
  onConfirm: (choice: { mode: DeleteMode; unmonitor: boolean }) => void;
}) {
  const t = useT();
  const [mode, setMode] = useState<DeleteMode>("trash");
  const [unmonitor, setUnmonitor] = useState(true);
  return (
    <div
      id="season-delete-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="season-delete-title"
    >
      <div className="modal-box">
        <h3 id="season-delete-title" className="mb-4 text-lg font-bold">
          {t("Delete files for season %{number}?", { number: plan.seasonNumber })}
        </h3>
        <div className="mb-4 rounded-box bg-base-200 p-3">
          <p className="text-sm">
            {t.nt("%{count} file", "%{count} files", plan.files.length)}
            <span className="text-base-content/70"> ({formatFileSize(plan.bytes)})</span>
          </p>
        </div>
        {plan.files.length === 0 && (
          <div
            id="season-delete-all-skipped"
            role="alert"
            className="alert alert-info mb-4 text-sm"
          >
            <Icon name="information-circle" className="h-5 w-5" />
            <span>
              {t(
                "Every file in this season also holds episodes from another season, so they are skipped and nothing will be removed.",
              )}
            </span>
          </div>
        )}
        {plan.files.length > 0 && plan.blockedCount > 0 && (
          <div id="season-delete-skipped" role="alert" className="alert alert-info mb-4 text-sm">
            <Icon name="information-circle" className="h-5 w-5" />
            <span>
              {t.nt(
                "%{count} file is skipped because it also holds episodes from another season",
                "%{count} files are skipped because they also hold episodes from another season",
                plan.blockedCount,
              )}
            </span>
          </div>
        )}
        <form id="season-delete-form" onSubmit={(e) => e.preventDefault()}>
          <ModeOptions mode={mode} onChange={setMode} />
          <label className="mb-5 flex cursor-pointer items-center gap-3">
            <input
              id="season-delete-unmonitor"
              type="checkbox"
              className="checkbox checkbox-sm"
              checked={unmonitor}
              onChange={(e) => setUnmonitor(e.target.checked)}
            />
            <span className="text-sm">{t("Stop monitoring this season")}</span>
          </label>
        </form>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="season-delete-confirm"
            type="button"
            disabled={plan.files.length === 0 || busy}
            className={`btn ${confirmClass(mode)}`}
            onClick={() => onConfirm({ mode, unmonitor })}
          >
            <Icon name="trash" className="h-4 w-4" />
            {confirmLabel(t, mode)}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

function DeleteFilesRadios({
  deleteFiles,
  onChange,
  noteId,
  withDiskNote = false,
}: {
  deleteFiles: boolean;
  onChange: (value: boolean) => void;
  noteId?: string;
  withDiskNote?: boolean;
}) {
  const t = useT();
  return (
    <div className="space-y-2.5">
      <label
        className={`flex cursor-pointer items-start gap-3 rounded-lg border-2 p-3.5 ${
          !deleteFiles ? "border-primary bg-primary/10" : "border-base-300"
        }`}
      >
        <input
          type="radio"
          name="delete_files"
          value="false"
          className="radio radio-primary mt-0.5 flex-shrink-0"
          checked={!deleteFiles}
          onChange={() => onChange(false)}
        />
        <div>
          <div className="mb-1 font-medium">{t("Remove from library only")}</div>
          <div className="text-sm opacity-75">
            {t("Files stay on disk, can be re-imported later")}
          </div>
        </div>
      </label>
      <label
        className={`flex cursor-pointer items-start gap-3 rounded-lg border-2 p-3.5 ${
          deleteFiles ? "border-error bg-error/10" : "border-base-300"
        }`}
      >
        <input
          type="radio"
          name="delete_files"
          value="true"
          className="radio radio-error mt-0.5 flex-shrink-0"
          checked={deleteFiles}
          onChange={() => onChange(true)}
        />
        <div>
          <div className="mb-1 font-medium">{t("Delete from disk")}</div>
          <div className="flex items-center gap-1 text-sm opacity-75">
            <Icon name="exclamation-triangle" className="h-4 w-4" />
            <span>{t("Permanently deletes all files - cannot be undone")}</span>
          </div>
          {withDiskNote && (
            <p id={noteId} className="mt-1 text-sm opacity-75">
              {t(
                "Deletes each item's folder and everything in it. A folder that also holds other media is kept, and only the item's files are removed from it.",
              )}
            </p>
          )}
        </div>
      </label>
    </div>
  );
}

type Preview = components["schemas"]["LibraryDeletePreview"];

/** `Modals.delete_preview_body/1`. */
function PreviewBody({ preview }: { preview: Preview }) {
  const t = useT();
  const { remove, keep, loose_files: loose } = preview;
  const name = (content: Preview["keep"][number]["holds"][number]) =>
    content.unreadable ? t("%{name} (unreadable)", { name: content.name }) : content.name;
  const holds = ([first, ...rest]: Preview["keep"][number]["holds"]) => {
    if (!first) {
      return "";
    }
    return rest.length === 0 ? name(first) : t("%{name} and others", { name: name(first) });
  };
  const nothing = remove.length === 0 && keep.length === 0;
  return (
    <div className="space-y-3">
      {nothing && loose === 0 && (
        <p id="delete-preview-empty" className="opacity-75">
          {t("This item has no files on disk.")}
        </p>
      )}
      {remove.length > 0 && (
        <div>
          <p className="mb-1 font-medium">{t("Deletes these folders and everything in them:")}</p>
          <ul className="space-y-0.5">
            {remove.map((path) => (
              <li key={path} className="font-mono text-xs break-all">
                {path}
              </li>
            ))}
          </ul>
        </div>
      )}
      {keep.map((folder) => (
        <p key={folder.path}>
          {t(
            "Keeps %{path}: it also holds other media (%{blockers}). Only this item's files are removed there.",
            { path: folder.path, blockers: holds(folder.holds) },
          )}
        </p>
      ))}
      {loose > 0 && (
        <p id="delete-preview-loose">
          {nothing
            ? t.nt(
                "Deletes %{count} file. It sits directly in a library folder, so no folder is removed.",
                "Deletes %{count} files. They sit directly in a library folder, so no folder is removed.",
                loose,
              )
            : t.nt(
                "Also deletes %{count} file outside these folders.",
                "Also deletes %{count} files outside these folders.",
                loose,
              )}
        </p>
      )}
    </div>
  );
}

/** What deleting the item from disk removes; read again each time the dialog opens. */
function DeletePreview({ itemId }: { itemId: string }) {
  const t = useT();
  const preview = useQuery({
    queryKey: ["delete-preview", itemId],
    gcTime: 0,
    retry: false,
    queryFn: () =>
      answer(
        api.GET("/api/v1/library/items/{id}/delete-preview", { params: { path: { id: itemId } } }),
      ),
  });
  return (
    <div id="delete-preview" className="mb-5 rounded-lg bg-base-200 p-3.5 text-sm">
      {preview.isPending && (
        <div className="flex items-center gap-2 opacity-75">
          <span className="loading loading-spinner loading-xs" />
          <span>{t("Checking folders…")}</span>
        </div>
      )}
      {preview.isError && (
        <p className="opacity-75">
          {t("Couldn't check folders. Folders are removed only if nothing else is in them.")}
        </p>
      )}
      {preview.data && <PreviewBody preview={preview.data} />}
    </div>
  );
}

/** `Modals.delete_confirm_modal/1`: one media item's delete dialog. */
export function ItemDeleteModal({
  itemId,
  title,
  deleteFiles,
  busy = false,
  onToggle,
  onClose,
  onConfirm,
}: {
  itemId: string;
  title: string;
  deleteFiles: boolean;
  busy?: boolean;
  onToggle: (deleteFiles: boolean) => void;
  onClose: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  return (
    <div
      id="delete-media-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="delete-media-title"
    >
      <div className="modal-box max-w-lg">
        <h3 id="delete-media-title" className="mb-4 text-lg font-bold">
          {t("Delete %{title}?", { title })}
        </h3>
        <form id="delete-media-form" onSubmit={(e) => e.preventDefault()}>
          <div className="mb-5">
            <DeleteFilesRadios deleteFiles={deleteFiles} onChange={onToggle} />
          </div>
        </form>
        {deleteFiles && <DeletePreview itemId={itemId} />}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="delete-media-confirm"
            type="button"
            disabled={busy}
            className={`btn ${deleteFiles ? "btn-error" : "btn-warning"}`}
            onClick={onConfirm}
          >
            <Icon name="trash" className="h-4 w-4" />
            {deleteFiles ? t("Delete Everything") : t("Remove from Library")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

/** `LibraryComponents.delete_confirmation_modal/1`: the listing's batch delete dialog. */
export function BatchDeleteModal({
  count,
  deleteFiles,
  busy = false,
  onToggle,
  onClose,
  onConfirm,
}: {
  count: number;
  deleteFiles: boolean;
  busy?: boolean;
  onToggle: (deleteFiles: boolean) => void;
  onClose: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  return (
    <div
      id="delete-confirmation-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="delete-confirmation-title"
    >
      <div className="modal-box">
        <h3 id="delete-confirmation-title" className="mb-4 text-lg font-bold">
          {t.nt("Delete %{count} Item?", "Delete %{count} Items?", count, { count })}
        </h3>
        <form id="delete-confirmation-modal-form" onSubmit={(e) => e.preventDefault()}>
          <DeleteFilesRadios
            deleteFiles={deleteFiles}
            onChange={onToggle}
            withDiskNote
            noteId="delete-confirmation-modal-disk-note"
          />
        </form>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="delete-confirmation-modal-confirm"
            type="button"
            disabled={busy}
            className={`btn ${deleteFiles ? "btn-error" : "btn-warning"}`}
            onClick={onConfirm}
          >
            <Icon name="trash" className="h-4 w-4" />
            {deleteFiles ? t("Delete Everything") : t("Remove from Library")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

/**
 * What a delete removed from disk, as the REST delete answers it
 * (`Mydia.Media.DiskRemoval`).
 */
export type DiskRemoval = components["schemas"]["LibraryDeleteItemResponse"];

/** A flash for the layout: `DiskRemovalFlash` answers `{:info | :error, message}`. */
export type RemovalFlash = { kind: "info" | "error"; text: string };

/** A removal that removed nothing and kept nothing (a delete without `delete_files`). */
export const NO_REMOVAL: DiskRemoval = {
  files_deleted: 0,
  files_failed: 0,
  folders_removed: [],
  folders_kept: [],
};

/** Several items' removals as one, like `Media.delete_media_items/2`'s. */
export function mergeRemovals(removals: DiskRemoval[]): DiskRemoval {
  return removals.reduce<DiskRemoval>(
    (all, r) => ({
      files_deleted: all.files_deleted + r.files_deleted,
      files_failed: all.files_failed + r.files_failed,
      folders_removed: [...all.folders_removed, ...r.folders_removed],
      folders_kept: [...all.folders_kept, ...r.folders_kept],
    }),
    NO_REMOVAL,
  );
}

const NAMED_FOLDERS = 3;

function filesText(t: T, n: number): string {
  return t.nt("%{count} file", "%{count} files", n, { count: n });
}

function itemsText(t: T, n: number): string {
  return t.nt("%{count} item", "%{count} items", n, { count: n });
}

/** `DiskRemovalFlash.kind/1`: a failed file or folder is an error; a blocked folder only informs. */
function removalKind(removal: DiskRemoval): "info" | "error" {
  if (removal.files_failed > 0) {
    return "error";
  }
  return removal.folders_kept.some((k) => k.reason === "error") ? "error" : "info";
}

/** `DiskRemovalFlash.folder_sentences/1`. */
function folderSentences(t: T, removal: DiskRemoval): string[] {
  const blocked = removal.folders_kept.filter((k) => k.reason === "blocked").map((k) => k.path);
  const failed = removal.folders_kept
    .filter((k) => k.reason === "error")
    .map((k) => t("Couldn't remove %{path} (%{reason}).", { path: k.path, reason: k.error ?? "" }));
  let blockedSentence: string[] = [];
  const [onlyBlocked] = blocked;
  if (blocked.length === 1 && onlyBlocked !== undefined) {
    blockedSentence = [t("Kept %{path} because it holds other media.", { path: onlyBlocked })];
  } else if (blocked.length > 1) {
    const folders = blocked.slice(0, NAMED_FOLDERS).join(", ");
    const more = blocked.length - NAMED_FOLDERS;
    blockedSentence = [
      more > 0
        ? t("Kept %{count} folders that hold other media: %{folders} and %{more} more.", {
            count: blocked.length,
            folders,
            more,
          })
        : t("Kept %{count} folders that hold other media: %{folders}.", {
            count: blocked.length,
            folders,
          }),
    ];
  }
  return [...blockedSentence, ...failed];
}

/** `DiskRemovalFlash.for_item/3`. */
export function itemDeletedFlash(
  t: T,
  title: string,
  deleteFiles: boolean,
  removal: DiskRemoval,
): RemovalFlash {
  if (!deleteFiles) {
    return { kind: "info", text: t("%{title} removed from library (files preserved)", { title }) };
  }
  const headline =
    removal.files_failed > 0
      ? t(
          "%{title} removed, but %{files} could not be deleted from disk. Check permissions and remove them manually.",
          { title, files: filesText(t, removal.files_failed) },
        )
      : t("%{title} deleted from disk.", { title });
  return { kind: removalKind(removal), text: [headline, ...folderSentences(t, removal)].join(" ") };
}

/** `DiskRemovalFlash.for_items/3`. */
export function itemsDeletedFlash(
  t: T,
  count: number,
  deleteFiles: boolean,
  removal: DiskRemoval,
): RemovalFlash {
  const items = itemsText(t, count);
  if (!deleteFiles) {
    return { kind: "info", text: t("%{items} removed from library (files preserved)", { items }) };
  }
  const headline =
    removal.files_failed > 0
      ? t(
          "%{items} deleted, but %{files} could not be removed from disk. Check permissions and remove them manually.",
          { items, files: filesText(t, removal.files_failed) },
        )
      : t("%{items} deleted from disk.", { items });
  return { kind: removalKind(removal), text: [headline, ...folderSentences(t, removal)].join(" ") };
}
