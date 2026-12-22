/** A torrent's flat file list as a selectable folder tree (`Mydia.Downloads.FileTree`). */
import type { TorrentFile } from "./api";

export type Selection = ReadonlySet<number>;
export type SelectionState = "all" | "none" | "partial";

export type FileNode = { kind: "file"; name: string; file: TorrentFile };
export type FolderNode = {
  kind: "folder";
  /** `""` for the root of a torrent with no single top-level folder. */
  path: string;
  name: string;
  children: TreeNode[];
  files: TorrentFile[];
};
export type TreeNode = FileNode | FolderNode;

type Entry = { segments: string[]; file: TorrentFile };

/** The tree; when every file sits under one top-level folder, that folder is the root. */
export function buildTree(files: readonly TorrentFile[]): FolderNode {
  const root = folder(
    "",
    "",
    files.map((file) => ({ segments: file.path.split("/"), file })),
  );
  const [only] = root.children;
  return root.children.length === 1 && only.kind === "folder" ? only : root;
}

function folder(path: string, name: string, entries: Entry[]): FolderNode {
  const leaves: FileNode[] = [];
  const nested = new Map<string, Entry[]>();
  for (const { segments, file } of entries) {
    const [head, ...rest] = segments;
    if (rest.length === 0) {
      leaves.push({ kind: "file", name: head, file });
    } else {
      const group = nested.get(head) ?? [];
      group.push({ segments: rest, file });
      nested.set(head, group);
    }
  }
  const folders = [...nested].map(([segment, sub]) =>
    folder(path === "" ? segment : `${path}/${segment}`, segment, sub),
  );
  return {
    kind: "folder",
    path,
    name,
    children: [...folders.sort(naturally), ...leaves.sort(naturally)],
    files: entries.map((entry) => entry.file),
  };
}

const collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });
const naturally = (a: { name: string }, b: { name: string }) => collator.compare(a.name, b.name);

export function selectionState(files: readonly TorrentFile[], selected: Selection): SelectionState {
  const count = files.filter((file) => selected.has(file.index)).length;
  return count === 0 ? "none" : count === files.length ? "all" : "partial";
}

export function sizeOf(files: readonly TorrentFile[]): number {
  return files.reduce((sum, file) => sum + file.size, 0);
}

export function selectedSize(files: readonly TorrentFile[], selected: Selection): number {
  return sizeOf(files.filter((file) => selected.has(file.index)));
}

/** Selects every one of `files`, or clears them when all are already selected. */
export function toggle(selected: Selection, files: readonly TorrentFile[]): Selection {
  const next = new Set(selected);
  const clear = selectionState(files, selected) === "all";
  for (const { index } of files) {
    if (clear) {
      next.delete(index);
    } else {
      next.add(index);
    }
  }
  return next;
}
