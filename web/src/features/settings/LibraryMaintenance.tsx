import { useMutation, useQuery } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { ApiFailure, check, Modal } from "../accounts/adminUi";
import { HeroIcon } from "../accounts/kit";
import { formatFileSize } from "../downloads/format";

type Translate = ReturnType<typeof useT>;
type LibraryPath = components["schemas"]["LibraryPath"];
type SidecarPreview = components["schemas"]["LibrarySidecarPreview"];

export type JobAction = "reclassify" | "reorganize" | "rename" | "sidecars";
export type MaintenanceAction = JobAction | "preview-reorganize";
/** The jobs known to run on one library, with the rename's `done/total`. */
export type Running = Partial<Record<JobAction, true>> & { progress?: string };
type Dialog = { action: "rename" | "sidecars"; lp: LibraryPath };

const idParam = (id: string) => ({ params: { path: { id } } });

function startedText(t: Translate, action: JobAction): string {
  switch (action) {
    case "reclassify":
      return t("Media reclassification started...");
    case "reorganize":
      return t("Library reorganization started...");
    case "rename":
      return t("Library rename started...");
    case "sidecars":
      return t("Sidecar cleanup started...");
  }
}

function notStartedText(t: Translate, action: JobAction): string {
  switch (action) {
    case "reclassify":
      return t("Failed to start reclassification");
    case "reorganize":
      return t("Failed to start reorganization");
    case "rename":
      return t("Failed to start rename");
    case "sidecars":
      return t("Failed to start cleanup");
  }
}

function reorganizedText(t: Translate, r: { total: number; moved: number }): string {
  if (r.total === 0) {
    return t("Reorganization complete: No files to reorganize");
  }
  if (r.moved === 0) {
    return t(
      "Reorganization complete: No files needed moving (%{total} already in correct locations)",
      { total: r.total },
    );
  }
  return t.nt(
    "Reorganization complete: Moved %{moved} of %{count} file",
    "Reorganization complete: Moved %{moved} of %{count} files",
    r.total,
    { moved: r.moved },
  );
}

function reclassifiedText(t: Translate, r: { updated: number; skipped: number }): string {
  if (r.updated > 0 && r.skipped > 0) {
    return t("Reclassification complete: %{updated} updated (%{skipped} skipped with override)", {
      updated: r.updated,
      skipped: r.skipped,
    });
  }
  if (r.updated > 0) {
    return t.nt(
      "Reclassification complete: %{count} item updated",
      "Reclassification complete: %{count} items updated",
      r.updated,
    );
  }
  return r.skipped > 0
    ? t.nt(
        "Reclassification complete: No changes (%{count} item has override)",
        "Reclassification complete: No changes (%{count} items have override)",
        r.skipped,
      )
    : t("Reclassification complete: No category changes detected");
}

/** `Maintenance.format_error/1`. */
function reasonText(t: Translate, reason: string): string {
  switch (reason) {
    case "library_unavailable":
      return t("library unavailable");
    case "s3_unsupported":
      return t("S3 libraries are not supported");
    default:
      return reason;
  }
}

type Completed = { library_path_id: string; error?: string };

/**
 * The maintenance jobs of the Library Paths page: which run on which library,
 * the open preview dialog, and the flashes when a job starts and ends.
 */
export function useLibraryMaintenance(onFlash: (flash: Flash) => void) {
  const t = useT();
  const [running, setRunning] = useState<Record<string, Running>>({});
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const info = (text: string) => onFlash({ kind: "info", text });
  const failed = (text: string) => onFlash({ kind: "error", text });
  const begin = (id: string, action: JobAction, progress?: string) =>
    setRunning((all) => ({ ...all, [id]: { ...all[id], [action]: true, progress } }));
  const end = (id: string, action: JobAction) =>
    setRunning((all) => {
      const { [action]: _, progress, ...rest } = all[id] ?? {};
      return { ...all, [id]: action === "rename" ? rest : { ...rest, progress } };
    });

  // The topics are `library.*`, for admins only.
  const started = (action: JobAction) => (payload: unknown) =>
    begin((payload as { library_path_id: string }).library_path_id, action);
  useEventPayload("library.reorganize_started", started("reorganize"));
  useEventPayload("library.reclassify_started", started("reclassify"));
  useEventPayload("library.rename_started", started("rename"));
  useEventPayload("library.sidecar_cleanup_started", started("sidecars"));
  useEventPayload("library.rename_progress", (payload) => {
    const p = payload as { library_path_id: string; done: number; total: number };
    begin(p.library_path_id, "rename", `${p.done}/${p.total}`);
  });
  useEventPayload("library.reorganize_completed", (payload) => {
    const p = payload as Completed & { total: number; moved: number };
    end(p.library_path_id, "reorganize");
    // Elixir's job raises here and its page keeps spinning.
    p.error ? failed(t("An error occurred")) : info(reorganizedText(t, p));
  });
  useEventPayload("library.reclassify_completed", (payload) => {
    const p = payload as Completed & { updated: number; skipped: number };
    end(p.library_path_id, "reclassify");
    p.error ? failed(t("An error occurred")) : info(reclassifiedText(t, p));
  });
  useEventPayload("library.rename_completed", (payload) => {
    const p = payload as Completed & { renamed: number; conflicts: number; errors: number };
    end(p.library_path_id, "rename");
    if (p.error === "busy") {
      failed(t("Rename skipped: a cleanup is running on this library"));
    } else if (p.error) {
      failed(t("Rename failed: %{reason}", { reason: reasonText(t, p.error) }));
    } else {
      info(
        t("Renamed %{renamed} files, %{conflicts} conflicts, %{errors} errors", {
          renamed: p.renamed,
          conflicts: p.conflicts,
          errors: p.errors,
        }),
      );
    }
  });
  useEventPayload("library.sidecar_cleanup_completed", (payload) => {
    const p = payload as Completed & { moved: number; container?: string };
    end(p.library_path_id, "sidecars");
    if (p.error === "busy") {
      failed(t("Cleanup skipped: a rename or move is running on this library"));
    } else if (p.error) {
      failed(t("Cleanup failed: %{reason}", { reason: reasonText(t, p.error) }));
    } else if (p.moved > 0) {
      info(
        t("Moved %{moved} files to %{container}", {
          moved: p.moved,
          container: p.container ?? "",
        }),
      );
    } else {
      info(t("No orphaned sidecars were moved"));
    }
  });

  const start = useMutation({
    mutationFn: async ({
      lp,
      action,
      paths,
    }: {
      lp: LibraryPath;
      action: JobAction;
      paths?: string[];
    }) => {
      const params = idParam(lp.id);
      const result =
        action === "reclassify"
          ? await api.POST("/api/v1/library/paths/{id}/reclassify", params)
          : action === "reorganize"
            ? await api.POST("/api/v1/library/paths/{id}/reorganize", params)
            : action === "rename"
              ? await api.POST("/api/v1/library/paths/{id}/rename", params)
              : await api.POST("/api/v1/library/paths/{id}/sidecar-cleanup", {
                  ...params,
                  body: { paths },
                });
      check(result.response.ok, result.error);
    },
    // Before the request: a short job can end before its answer arrives.
    onMutate: ({ lp, action }) => {
      begin(lp.id, action);
      info(startedText(t, action));
    },
    onError: (_, { lp, action }) => {
      end(lp.id, action);
      failed(notStartedText(t, action));
    },
  });

  const previewReorganize = useMutation({
    mutationFn: async (lp: LibraryPath) => {
      const { data, error, response } = await api.GET(
        "/api/v1/library/paths/{id}/reorganize/preview",
        idParam(lp.id),
      );
      check(response.ok && data !== undefined, error);
      return data;
    },
    onSuccess: ({ total, moved }) =>
      info(
        total === 0
          ? t("No files need reorganization")
          : t.nt(
              "Preview: %{moved} of %{count} file would be moved to category folders",
              "Preview: %{moved} of %{count} files would be moved to category folders",
              total,
              { moved },
            ),
      ),
    onError: () => failed(t("The preview could not be generated.")),
  });

  const run = (lp: LibraryPath, action: MaintenanceAction) => {
    if (action === "preview-reorganize") {
      previewReorganize.mutate(lp);
    } else if (action === "rename" || action === "sidecars") {
      setDialog({ action, lp });
    } else {
      start.mutate({ lp, action });
    }
  };
  const close = () => setDialog(null);
  const confirm = (paths?: string[]) => {
    if (dialog) {
      start.mutate({ ...dialog, paths });
      close();
    }
  };
  return {
    running,
    run,
    modal:
      dialog &&
      (dialog.action === "rename" ? (
        <RenameModal lp={dialog.lp} onClose={close} onConfirm={() => confirm()} />
      ) : (
        <SidecarModal lp={dialog.lp} onClose={close} onConfirm={confirm} />
      )),
  };
}

function Spinning({ id, children }: { id?: string; children: ReactNode }) {
  return (
    <div id={id} className="btn btn-sm btn-ghost gap-1 no-animation">
      <span className="loading loading-spinner loading-xs" />
      <span className="hidden sm:inline">{children}</span>
    </div>
  );
}

export function MaintenanceMenu({
  lp,
  running,
  onRun,
}: {
  lp: LibraryPath;
  running: Running | undefined;
  onRun: (action: MaintenanceAction) => void;
}) {
  const t = useT();
  if (running?.reorganize) {
    return <Spinning>{t("Reorganizing...")}</Spinning>;
  }
  if (running?.reclassify) {
    return <Spinning>{t("Reclassifying...")}</Spinning>;
  }
  if (running?.rename) {
    const [done = "", total = ""] = running.progress?.split("/") ?? [];
    return (
      <Spinning id={`renaming-${lp.id}`}>
        {running.progress ? t("Renaming %{done}/%{total}", { done, total }) : t("Renaming...")}
      </Spinning>
    );
  }
  if (running?.sidecars) {
    return <Spinning id={`cleaning-${lp.id}`}>{t("Cleaning up")}</Spinning>;
  }
  const item = (action: MaintenanceAction, icon: string, label: string, id?: string) => (
    <li>
      <button
        type="button"
        id={id}
        onClick={() => {
          (document.activeElement as HTMLElement | null)?.blur();
          onRun(action);
        }}
      >
        <HeroIcon name={icon} className="w-4 h-4" /> {label}
      </button>
    </li>
  );
  return (
    <div className="dropdown dropdown-end">
      {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
      <div tabIndex={0} role="button" className="btn btn-sm btn-ghost gap-1">
        <HeroIcon name="cog-6-tooth" className="w-4 h-4" />
        <span className="hidden sm:inline">{t("Actions")}</span>
        <HeroIcon name="chevron-down" className="w-3 h-3" />
      </div>
      <ul
        // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
        tabIndex={0}
        className="dropdown-content z-[1] menu p-2 shadow-lg bg-base-100 rounded-box w-56"
      >
        {item("reclassify", "tag", t("Re-classify All"))}
        {lp.auto_organize ? (
          <>
            <li className="menu-title pt-2">
              <span>{t("File Organization")}</span>
            </li>
            {item("preview-reorganize", "eye", t("Preview Organization"))}
            {item("reorganize", "folder-arrow-down", t("Reorganize Files"))}
          </>
        ) : (
          <>
            <li className="menu-title pt-2">
              <span className="text-base-content/50">{t("File Organization")}</span>
            </li>
            <li className="disabled">
              <span className="text-base-content/40 text-xs">
                {t("Enable auto-organize to move files")}
              </span>
            </li>
          </>
        )}
        <li className="menu-title pt-2">
          <span>{t("Maintenance")}</span>
        </li>
        {item("rename", "pencil-square", t("Rename files"), `rename-files-${lp.id}`)}
        {!lp.path.startsWith("s3://") &&
          item("sidecars", "trash", t("Clean up orphaned sidecars"), `cleanup-sidecars-${lp.id}`)}
      </ul>
    </div>
  );
}

/** `MaintenanceModals.preview_state/1`: the spinner, the error, or the preview. */
function PreviewState({
  id,
  query,
  children,
}: {
  id: string;
  query: { isPending: boolean; error: Error | null };
  children: ReactNode;
}) {
  const t = useT();
  if (query.isPending) {
    return (
      <div id={id} className="flex justify-center py-10">
        <span className="loading loading-spinner loading-lg" />
      </div>
    );
  }
  if (query.error) {
    const known: Record<string, string> = {
      "The library is unavailable. Check that its storage is reachable.": t(
        "The library is unavailable. Check that its storage is reachable.",
      ),
      "Cleaning up sidecars is not supported for S3 libraries.": t(
        "Cleaning up sidecars is not supported for S3 libraries.",
      ),
    };
    const message = query.error instanceof ApiFailure ? known[query.error.message] : undefined;
    return (
      <div id="maintenance-error" role="alert" className="alert alert-error">
        <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
        <span>{message ?? t("The preview could not be generated.")}</span>
      </div>
    );
  }
  return children;
}

/** Every opening scans again, and nothing refetches under the reader. */
const PREVIEW = { gcTime: 0, staleTime: Number.POSITIVE_INFINITY, retry: false } as const;

function RenameModal({
  lp,
  onClose,
  onConfirm,
}: {
  lp: LibraryPath;
  onClose: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const query = useQuery({
    ...PREVIEW,
    queryKey: ["library-maintenance", "rename", lp.id],
    queryFn: async () => {
      const { data, error, response } = await api.GET(
        "/api/v1/library/paths/{id}/rename/preview",
        idParam(lp.id),
      );
      check(response.ok && data !== undefined, error);
      return data;
    },
  });
  const plan = query.data;
  const count = plan ? Math.max(plan.changed - plan.conflicts.length, 0) : 0;
  const stat = (title: string, value: number, id?: string) => (
    <div className="stat py-2">
      <div className="stat-title">{title}</div>
      <div id={id} className="stat-value text-2xl">
        {value}
      </div>
    </div>
  );
  return (
    <Modal
      id="bulk-rename-modal"
      icon="hero-pencil-square"
      title={t("Rename files")}
      subtitle={t("Rename every file in this library to match the naming template")}
      size="lg"
      onClose={onClose}
    >
      <PreviewState id="bulk-rename-loading" query={query}>
        {plan && (
          <>
            <div className="stats stats-vertical sm:stats-horizontal bg-base-200 w-full mb-4">
              {stat(t("To rename"), count, "bulk-rename-changed")}
              {stat(t("Already correct"), plan.unchanged)}
              {stat(t("Conflicts"), plan.conflicts.length)}
            </div>
            {plan.conflicts.length > 0 && (
              <div id="bulk-rename-conflicts" className="mb-4">
                <h4 className="font-semibold text-sm mb-2">{t("These files will be skipped")}</h4>
                <ul className="text-sm space-y-1 sm:max-h-40 sm:overflow-y-auto">
                  {plan.conflicts.map((c) => (
                    <li key={c.file_id} className="break-all">
                      <span className="font-mono">{c.current_filename}</span>{" "}
                      <span className="text-base-content/60">
                        {c.reason === "target_exists"
                          ? t("(target file already exists)")
                          : t("(another file would get the same name)")}
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {plan.sample.length > 0 && (
              <div id="bulk-rename-sample">
                <h4 className="font-semibold text-sm mb-2">{t("Sample")}</h4>
                <ul className="text-sm space-y-2 sm:max-h-72 sm:overflow-y-auto">
                  {plan.sample.map((s) => (
                    <li key={s.file_id} className="break-all">
                      <div className="font-mono text-base-content/60">{s.current_filename}</div>
                      <div className="font-mono">
                        <HeroIcon name="arrow-right" className="w-3 h-3" /> {s.proposed_filename}
                      </div>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </>
        )}
      </PreviewState>
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="bulk-rename-confirm"
          type="button"
          className="btn btn-primary"
          disabled={count === 0}
          onClick={onConfirm}
        >
          {t.nt("Rename %{count} file", "Rename %{count} files", count)}
        </button>
      </div>
    </Modal>
  );
}

function SidecarModal({
  lp,
  onClose,
  onConfirm,
}: {
  lp: LibraryPath;
  onClose: () => void;
  onConfirm: (paths: string[]) => void;
}) {
  const t = useT();
  const query = useQuery({
    ...PREVIEW,
    queryKey: ["library-maintenance", "sidecars", lp.id],
    queryFn: async (): Promise<SidecarPreview> => {
      const { data, error, response } = await api.GET(
        "/api/v1/library/paths/{id}/sidecar-cleanup/preview",
        idParam(lp.id),
      );
      check(response.ok && data !== undefined, error);
      return data;
    },
  });
  const plan = query.data;
  const count = plan?.count ?? 0;
  return (
    <Modal
      id="sidecar-cleanup-modal"
      icon="hero-trash"
      title={t("Clean up orphaned sidecars")}
      subtitle={t("Metadata and artwork files whose video no longer exists")}
      tone="error"
      size="lg"
      onClose={onClose}
    >
      <PreviewState id="sidecar-cleanup-loading" query={query}>
        {plan && (
          <>
            <p className="text-sm mb-4">
              {t.nt(
                "%{count} file (%{size}) will be moved to:",
                "%{count} files (%{size}) will be moved to:",
                plan.count,
                { size: formatFileSize(plan.bytes) },
              )}{" "}
              <span id="sidecar-cleanup-destination" className="font-mono break-all">
                {plan.destination}
              </span>
            </p>
            <div
              id="sidecar-cleanup-folders"
              className="space-y-3 sm:max-h-80 sm:overflow-y-auto text-sm"
            >
              {plan.folders.map((folder) => (
                <div key={folder.path}>
                  <div className="font-mono font-semibold break-all">{folder.path}</div>
                  <ul className="font-mono text-base-content/70 break-all">
                    {folder.files.map((file) => (
                      <li key={file}>{file.split("/").pop()}</li>
                    ))}
                  </ul>
                </div>
              ))}
            </div>
          </>
        )}
      </PreviewState>
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="sidecar-cleanup-confirm"
          type="button"
          className="btn btn-error"
          disabled={count === 0}
          onClick={() => plan && onConfirm(plan.folders.flatMap((f) => f.files))}
        >
          {t.nt("Move %{count} file to trash", "Move %{count} files to trash", count)}
        </button>
      </div>
    </Modal>
  );
}
