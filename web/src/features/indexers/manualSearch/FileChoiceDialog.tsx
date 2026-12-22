import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from "react";
import { useT } from "../../../i18n";
import { FileTree } from "../../downloads/FileTreeView";
import { type Selection, selectedSize } from "../../downloads/fileTree";
import { HeroIcon } from "../../library/HeroIcon";
import { formatFileSize } from "../../library/PosterCard";
import {
  type FileChoice,
  type FilePreviewUnavailable,
  type ManualFilePreview,
  type ManualGrabRequest,
  previewGrabFiles,
} from "../api";
import type { Translate } from "../presentation";

type State =
  | { status: "loading" }
  | { status: "ready"; preview: ManualFilePreview }
  | { status: "failed"; reason: FilePreviewUnavailable };

/** The release is already downloading or on disk, so no download is offered. */
export const isDuplicate = (reason: FilePreviewUnavailable) =>
  reason === "duplicate_download" || reason === "already_have_files";

function failureMessage(t: Translate, reason: FilePreviewUnavailable): string {
  switch (reason) {
    case "duplicate_download":
      return t("Already downloading");
    case "already_have_files":
      return t("These files are already in the library.");
    case "unsupported":
      return t("The download client cannot choose files for this release.");
    case "no_files":
      return t("The torrent did not list any files.");
    case "failed":
      return t("Couldn't fetch the file list.");
  }
}

const FOCUSABLE = "button:not(:disabled), input:not(:disabled), summary";

/**
 * `MediaLive.Show.FileChoiceComponents`: the "Choose files…" dialog over the
 * manual search. Lists the torrent's files with Mydia's picks ticked; nothing
 * is added to the client before the confirm.
 */
export function FileChoiceDialog({
  title,
  request,
  onConfirm,
  onAuto,
  onDuplicate,
  onClose,
}: {
  title: string;
  request: ManualGrabRequest;
  onConfirm: (choice: FileChoice) => void;
  /** A plain download, with Mydia's own picks. */
  onAuto: () => void;
  onDuplicate: () => void;
  onClose: () => void;
}) {
  const t = useT();
  const box = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<State>({ status: "loading" });

  // biome-ignore lint/correctness/useExhaustiveDependencies: the files are listed once, when the dialog opens
  useEffect(() => {
    const controller = new AbortController();
    const settle = (next: State) => {
      if (controller.signal.aborted) {
        return;
      }
      setState(next);
      if (next.status === "failed" && isDuplicate(next.reason)) {
        onDuplicate();
      }
    };
    // StrictMode mounts twice in development; the first mount's request never leaves.
    void Promise.resolve().then(async () => {
      if (controller.signal.aborted) {
        return;
      }
      try {
        const answer = await previewGrabFiles(request, controller.signal);
        settle(
          answer.status === "ready"
            ? { status: "ready", preview: answer.preview }
            : { status: "failed", reason: answer.reason },
        );
      } catch {
        settle({ status: "failed", reason: "failed" });
      }
    });
    return () => controller.abort();
  }, []);

  // Focus moves into the dialog and back to the button that opened it.
  useEffect(() => {
    const opener = document.activeElement;
    box.current?.querySelector<HTMLElement>(FOCUSABLE)?.focus();
    return () => {
      if (opener instanceof HTMLElement) {
        opener.focus();
      }
    };
  }, []);

  const keepFocusInside = (event: KeyboardEvent) => {
    if (event.key !== "Tab") {
      return;
    }
    const stops = [...(box.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])].filter(
      (stop) => !stop.closest("details:not([open]) > :not(summary)"),
    );
    const edge = event.shiftKey ? stops[0] : stops.at(-1);
    if (document.activeElement === edge) {
      event.preventDefault();
      (event.shiftKey ? stops.at(-1) : stops[0])?.focus();
    }
  };

  return (
    <div id="file-choice-modal" className="modal modal-open">
      <div
        ref={box}
        id="file-choice-box"
        className="modal-box max-w-2xl"
        role="dialog"
        aria-modal="true"
        aria-labelledby="file-choice-title"
        onKeyDown={keepFocusInside}
      >
        <h3 id="file-choice-title" className="text-lg font-bold">
          {t("Choose files…")}
        </h3>
        <p className="mt-1 break-all text-sm text-base-content/70">{title}</p>
        {state.status === "loading" && (
          <>
            <div
              id="file-choice-loading"
              className="flex flex-col items-center gap-2 py-10 text-center"
            >
              <span className="loading loading-spinner loading-lg text-primary" />
              <p className="font-medium">{t("Fetching the file list…")}</p>
              <p className="text-sm text-base-content/60">{t("A magnet link can take a while.")}</p>
            </div>
            <div className="modal-action">
              <CancelButton onClose={onClose} />
            </div>
          </>
        )}
        {state.status === "ready" && (
          <Ready preview={state.preview} onConfirm={onConfirm} onClose={onClose} />
        )}
        {state.status === "failed" && (
          <>
            <div role="alert" id="file-choice-error" className="alert alert-warning mt-4">
              <HeroIcon name="exclamation-triangle" className="size-5" />
              <span>{failureMessage(t, state.reason)}</span>
            </div>
            <div className="modal-action">
              <CancelButton onClose={onClose} />
              {!isDuplicate(state.reason) && (
                <button
                  id="file-choice-auto"
                  type="button"
                  className="btn btn-primary"
                  onClick={onAuto}
                >
                  <HeroIcon name="arrow-down-tray" className="size-4" />
                  {t("Download with automatic selection")}
                </button>
              )}
            </div>
          </>
        )}
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

function Ready({
  preview,
  onConfirm,
  onClose,
}: {
  preview: ManualFilePreview;
  onConfirm: (choice: FileChoice) => void;
  onClose: () => void;
}) {
  const t = useT();
  const { files } = preview;
  const picked = useMemo(
    () => files.filter((file) => file.included).map((file) => file.index),
    [files],
  );
  const [selected, setSelected] = useState<Selection>(() => new Set(picked));
  const keepsVideo = files.some((file) => file.importable && selected.has(file.index));
  return (
    <>
      <p id="file-choice-picked" className="mt-3 text-sm">
        {t.nt(
          "Mydia picked %{count} of %{total} file",
          "Mydia picked %{count} of %{total} files",
          picked.length,
          { total: files.length },
        )}
      </p>
      <div className="mt-3 max-h-[50vh] overflow-y-auto rounded-box border border-base-300 p-3">
        <FileTree
          id="file-choice-tree"
          files={files}
          selected={selected}
          disabled={false}
          onChange={setSelected}
        />
      </div>
      {!keepsVideo && (
        <p id="file-choice-no-video" className="mt-2 text-sm text-error">
          {t("Choose at least one video file.")}
        </p>
      )}
      <div className="modal-action">
        <CancelButton onClose={onClose} />
        <button
          id="file-choice-confirm"
          type="button"
          className="btn btn-primary"
          disabled={!keepsVideo}
          onClick={() =>
            onConfirm({ preview_id: preview.id, indexes: [...selected].sort((a, b) => a - b) })
          }
        >
          <HeroIcon name="arrow-down-tray" className="size-4" />
          {t("Download selected (%{size})", {
            size: formatFileSize(selectedSize(files, selected)),
          })}
        </button>
      </div>
    </>
  );
}

function CancelButton({ onClose }: { onClose: () => void }) {
  const t = useT();
  return (
    <button id="file-choice-cancel" type="button" className="btn btn-ghost" onClick={onClose}>
      {t("Cancel")}
    </button>
  );
}
