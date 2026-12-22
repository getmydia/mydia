import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import type { TorrentFile } from "./api";
import { type DownloadView, StatusFailure, saveTorrentFiles, torrentFiles } from "./api";
import { FileTree } from "./FileTreeView";
import type { Selection } from "./fileTree";
import { HeroIcon } from "./heroIcons";

type Loaded = Awaited<ReturnType<typeof torrentFiles>>;

const UNAVAILABLE: Loaded = { supported: true, editable: false, files: [] };
const included = (files: readonly TorrentFile[]): Selection =>
  new Set(files.filter((file) => file.included).map((file) => file.index));
const sameSelection = (a: Selection, b: Selection) =>
  a.size === b.size && [...a].every((index) => b.has(index));

type State = Loaded & { selected: Selection; saved: Selection; error: string | null };

const opened = (loaded: Loaded): State => {
  const saved = included(loaded.files);
  return { ...loaded, selected: saved, saved, error: null };
};

/** A list that fails to load reads as not available yet, as in Elixir. */
const fetchFiles = (id: string) => torrentFiles(id).catch(() => UNAVAILABLE);

/**
 * `DownloadsLive.FilesPanel`: which files of a built-in torrent to download,
 * until the import. The client is asked for the list when the drawer opens,
 * after a save and on Refresh, never on a list refresh. Renders nothing when
 * the download's client cannot select files. Mount it with the download's id
 * as its key.
 */
export function FilesPanel({ download }: { download: DownloadView }) {
  const t = useT();
  const { id } = download;
  const [state, setState] = useState<State | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let mounted = true;
    void fetchFiles(id).then((loaded) => mounted && setState(opened(loaded)));
    return () => {
      mounted = false;
    };
  }, [id]);

  if (!state?.supported) {
    return null;
  }
  const { files, selected, saved, error } = state;
  const editable = state.editable && !download.imported_at;
  const update = (changes: Partial<State>) =>
    setState((current) => current && { ...current, ...changes });

  const refresh = async () => {
    setBusy(true);
    setState(opened(await fetchFiles(id)));
    setBusy(false);
  };

  const save = async () => {
    setBusy(true);
    try {
      await saveTorrentFiles(
        id,
        [...selected].sort((a, b) => a - b),
      );
      await refresh();
    } catch (e) {
      const status = e instanceof StatusFailure ? e.status : null;
      if (status === 422) {
        update({ error: t("Keep at least one video file.") });
      } else {
        // The client may not answer now either: keep the list just shown.
        const now = await fetchFiles(id);
        const imported = status === 409;
        update({
          ...(now.files.length > 0 && { files: now.files }),
          ...(imported && { editable: false }),
          error: imported
            ? t("This download was already imported.")
            : t("Couldn't update the file selection."),
        });
      }
    }
    setBusy(false);
  };

  return (
    <fieldset id="download-files-panel" className="fieldset">
      <legend className="fieldset-legend">{t("Files")}</legend>
      {files.length === 0 ? (
        <div className="flex items-center gap-3">
          <p id="download-files-unavailable" className="text-sm text-base-content/70">
            {t("The file list is not available yet.")}
          </p>
          <button
            id="download-files-refresh"
            type="button"
            className="btn btn-ghost btn-sm"
            disabled={busy}
            onClick={() => void refresh()}
          >
            <HeroIcon name="arrow-path" className="size-4" />
            {t("Refresh")}
          </button>
        </div>
      ) : (
        <form
          id="download-files-form"
          onSubmit={(e: FormEvent) => {
            e.preventDefault();
            void save();
          }}
        >
          <FileTree
            id="download-files-tree"
            files={files}
            selected={selected}
            disabled={!editable || busy}
            onChange={(next) => update({ selected: next })}
          />
          {!sameSelection(selected, saved) && (
            <p id="download-files-unsaved" className="text-warning text-sm mt-2">
              {t("Unsaved changes")}
            </p>
          )}
          {error && (
            <p id="download-files-error" className="text-error text-sm mt-2">
              {error}
            </p>
          )}
          {editable && (
            <button
              id="download-files-save"
              type="submit"
              className="btn btn-primary btn-sm mt-3"
              disabled={busy}
            >
              {t("Save selection")}
            </button>
          )}
        </form>
      )}
    </fieldset>
  );
}
