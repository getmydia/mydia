import { useMemo } from "react";
import { useT } from "../../i18n";
import {
  buildTree,
  type Selection,
  type SelectionState,
  selectedSize,
  selectionState,
  sizeOf,
  type TreeFile,
  type TreeNode,
  toggle,
} from "./fileTree";
import { formatFileSize } from "./format";
import { HeroIcon } from "./heroIcons";

type TreeProps = {
  id: string;
  selected: Selection;
  disabled: boolean;
  onChange: (selected: Selection) => void;
};

/** `FileTreeComponents.file_tree/1`. */
export function FileTree({ files, ...props }: TreeProps & { files: readonly TreeFile[] }) {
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
          {isSelected && file.downloaded !== undefined && (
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
