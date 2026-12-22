import { type FormEvent, useEffect, useMemo, useState } from "react";
import { useT } from "../../i18n";
import type { TorrentFile } from "./api";
import { type DownloadView, StatusFailure, saveTorrentFiles, torrentFiles } from "./api";
import {
  buildTree,
  type Selection,
  type SelectionState,
  selectedSize,
  selectionState,
  sizeOf,
  type TreeNode,
  toggle,
} from "./fileTree";
import { formatFileSize } from "./format";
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

type TreeProps = {
  id: string;
  selected: Selection;
  disabled: boolean;
  onChange: (selected: Selection) => void;
};

/** `FileTreeComponents.file_tree/1`. */
function FileTree({ files, ...props }: TreeProps & { files: TorrentFile[] }) {
  const t = useT();
  const tree = useMemo(() => buildTree(files), [files]);
  const { id, selected, disabled, onChange } = props;
  return (
    <div id={id} className="flex flex-col gap-1">
      <label
        htmlFor={`${id}-all`}
        className="flex items-center gap-3 text-sm cursor-pointer pb-1 border-b border-base-300"
      >
        <SelectionCheckbox
          id={`${id}-all`}
          state={selectionState(files, selected)}
          disabled={disabled}
          onToggle={() => onChange(toggle(selected, files))}
        />
        <span className="text-base-content/70">
          {t("%{selected} of %{total} selected", {
            selected: formatFileSize(selectedSize(files, selected)),
            total: formatFileSize(sizeOf(files)),
          })}
        </span>
      </label>
      {tree.path === "" ? (
        tree.children.map((node) => <Node key={nodeKey(node)} node={node} {...props} />)
      ) : (
        <Node node={tree} open {...props} />
      )}
    </div>
  );
}

const nodeKey = (node: TreeNode) => (node.kind === "folder" ? node.path : node.file.index);

function Node({ node, open, ...props }: TreeProps & { node: TreeNode; open?: boolean }) {
  const t = useT();
  const { id, selected, disabled, onChange } = props;
  if (node.kind === "folder") {
    const nameId = `${id}-folder-${node.path}-name`;
    return (
      <details open={open}>
        <summary className="flex items-center gap-3 text-sm cursor-pointer list-none py-1">
          <HeroIcon
            name="chevron-right"
            className="size-4 text-base-content/50 transition-transform [details[open]>summary>&]:rotate-90"
          />
          <SelectionCheckbox
            id={`${id}-folder-${node.path}`}
            state={selectionState(node.files, selected)}
            disabled={disabled}
            labelledBy={nameId}
            onToggle={() => onChange(toggle(selected, node.files))}
          />
          <span id={nameId} className="min-w-0 flex-1 break-all font-medium">
            {node.name}
          </span>
          <span className="text-xs text-base-content/60">
            {t("%{selected} of %{total}", {
              selected: formatFileSize(selectedSize(node.files, selected)),
              total: formatFileSize(sizeOf(node.files)),
            })}
          </span>
        </summary>
        <div className="ml-6 flex flex-col gap-1">
          {node.children.map((child) => (
            <Node key={nodeKey(child)} node={child} {...props} />
          ))}
        </div>
      </details>
    );
  }
  const { file, name } = node;
  const isSelected = selected.has(file.index);
  return (
    <label
      htmlFor={`${id}-file-${file.index}`}
      className="flex items-start gap-3 text-sm cursor-pointer py-0.5"
    >
      <SelectionCheckbox
        id={`${id}-file-${file.index}`}
        className="mt-0.5"
        state={isSelected ? "all" : "none"}
        disabled={disabled}
        onToggle={() => onChange(toggle(selected, [file]))}
      />
      <span className="min-w-0 flex-1">
        <span className="block break-all">{name}</span>
        <span className="flex items-center gap-2 text-xs text-base-content/60">
          <span>{formatFileSize(file.size)}</span>
          {isSelected && (
            <progress
              className="progress progress-primary w-24"
              value={file.size > 0 ? Math.min(100, (file.downloaded / file.size) * 100) : 0}
              max={100}
            />
          )}
        </span>
      </span>
    </label>
  );
}

function SelectionCheckbox({
  id,
  state,
  disabled,
  labelledBy,
  className = "",
  onToggle,
}: {
  id: string;
  state: SelectionState;
  disabled: boolean;
  labelledBy?: string;
  className?: string;
  onToggle: () => void;
}) {
  return (
    <input
      type="checkbox"
      id={id}
      ref={(input) => {
        if (input) {
          input.indeterminate = state === "partial";
        }
      }}
      className={`checkbox checkbox-sm ${className}`}
      checked={state === "all"}
      disabled={disabled}
      aria-labelledby={labelledBy}
      onChange={onToggle}
    />
  );
}
