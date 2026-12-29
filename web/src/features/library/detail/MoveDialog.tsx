import { useMutation, useQuery } from "@tanstack/react-query";
import { useId, useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { formatFileSize } from "../PosterCard";
import { DetailModal } from "./DetailModal";
import { answer, useRefreshLibrary } from "./request";

type T = ReturnType<typeof useT>;
type Refusal = components["schemas"]["LibraryMoveRefusal"];

/** `LibraryMoveComponent.refusal/3`. */
function refusal(t: T, { reason, count }: Refusal, library: string): string {
  switch (reason) {
    case "incompatible_library":
      return t.nt(
        "%{count} item was not moved: %{library} is not a library for this kind of media.",
        "%{count} items were not moved: %{library} is not a library for this kind of media.",
        count,
        { library },
      );
    case "disabled_library":
      return t.nt(
        "%{count} item was not moved: that library is disabled.",
        "%{count} items were not moved: that library is disabled.",
        count,
      );
    case "already_there":
      return t.nt(
        "%{count} item is already in that library.",
        "%{count} items are already in that library.",
        count,
      );
    case "import_in_progress":
      return t.nt(
        "%{count} item was not moved: an import is still running.",
        "%{count} items were not moved: an import is still running.",
        count,
      );
    case "move_in_progress":
      return t.nt(
        "%{count} item was not moved: a move is already running.",
        "%{count} items were not moved: a move is already running.",
        count,
      );
    case "restricted":
      return t.nt(
        "%{count} item was not moved: it is outside what your account is allowed to access.",
        "%{count} items were not moved: they are outside what your account is allowed to access.",
        count,
      );
    case "failed":
      return t.nt("%{count} item could not be moved.", "%{count} items could not be moved.", count);
  }
}

/** `LibraryMoveComponent`: pick another library for the items and see what moving them would do. */
export function MoveDialog({
  ids,
  onClose,
  onMoving,
}: {
  ids: string[];
  onClose: () => void;
  /** At least one item started moving. */
  onMoving?: () => void;
}) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const select = useId();
  const form = useId();
  const [picked, setPicked] = useState<string | null>(null);
  const targets = useQuery({
    queryKey: [...libraryKey, "move-targets", ids],
    queryFn: () => answer(api.POST("/api/v1/library/items/batch/move/targets", { body: { ids } })),
  });
  const libraries = targets.data?.libraries ?? [];
  const target = picked ?? libraries[0]?.id;
  const preview = useQuery({
    queryKey: [...libraryKey, "move-preview", ids, target],
    enabled: target !== undefined,
    queryFn: () =>
      answer(
        api.POST("/api/v1/library/items/batch/move/preview", {
          body: { ids, library_path_id: target as string },
        }),
      ),
  });
  const move = useMutation({
    mutationFn: (library_path_id: string) =>
      answer(api.POST("/api/v1/library/items/batch/move", { body: { ids, library_path_id } })),
    onSuccess: ({ library, moving, refusals }) => {
      if (moving > 0) {
        flash(
          "info",
          t.nt(
            "Moving %{count} item to %{library}",
            "Moving %{count} items to %{library}",
            moving,
            {
              library,
            },
          ),
        );
      }
      if (refusals.length > 0) {
        flash("error", refusals.map((r) => refusal(t, r, library)).join(" "));
      }
      refresh();
      onClose();
      if (moving > 0) {
        onMoving?.();
      }
    },
    onError: () => {
      flash("error", t("The move could not be prepared. Try again."));
      onClose();
    },
  });
  const totals = preview.data;
  return (
    <DetailModal
      id="library-move-modal"
      title={t("Move to library")}
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="library-move-confirm"
            type="submit"
            form={form}
            className="btn btn-primary"
            disabled={!target || move.isPending}
          >
            {move.isPending && <span className="loading loading-spinner loading-sm" />}
            {t("Move")}
          </button>
        </>
      }
    >
      {targets.isPending ? (
        <div id="library-move-loading" className="flex justify-center py-6">
          <span className="loading loading-spinner loading-md" role="status" />
        </div>
      ) : targets.isError ? (
        <div role="alert" className="alert alert-error">
          {t("The move could not be prepared. Try again.")}
        </div>
      ) : libraries.length === 0 ? (
        <p id="library-move-empty" className="text-sm text-base-content/70">
          {t("No other library can hold this.")}
        </p>
      ) : (
        <form
          id={form}
          onSubmit={(e) => {
            e.preventDefault();
            if (target) {
              move.mutate(target);
            }
          }}
        >
          <label htmlFor={select} className="label mb-1">
            {t("Library")}
          </label>
          <select
            id={select}
            className="select w-full"
            value={target}
            onChange={(e) => setPicked(e.target.value)}
          >
            {libraries.map((l) => (
              <option key={l.id} value={l.id}>
                {l.name}
              </option>
            ))}
          </select>
        </form>
      )}
      {totals && (
        <div id="library-move-preview" className="mt-4 space-y-2 text-sm">
          <p>
            {t.nt("%{count} file, %{size}", "%{count} files, %{size}", totals.files, {
              size: formatFileSize(totals.bytes),
            })}
          </p>
          <p className="text-base-content/70">
            {t("%{hardlinked} hardlinked, %{copied} copied", {
              hardlinked: totals.hardlinked,
              copied: totals.copied,
            })}
          </p>
          {totals.skipped > 0 && (
            <p id="library-move-skipped" className="text-warning">
              {t.nt(
                "%{count} file will be skipped: another file of this item already has its place there.",
                "%{count} files will be skipped: other files of this item already have their places there.",
                totals.skipped,
              )}
            </p>
          )}
          {totals.examples.length > 0 && (
            <ul id="library-move-examples" className="space-y-1">
              {totals.examples.map(({ from, to }) => (
                <li key={from} className="font-mono text-xs break-all">
                  <span className="text-base-content/60">{from}</span>
                  <HeroIcon name="arrow-right" className="mx-1 inline h-3 w-3" />
                  <span>{to}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </DetailModal>
  );
}
