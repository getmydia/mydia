import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import {
  AdminList,
  AdminPage,
  AdminRow,
  AdminSection,
  checkData,
  RowAction,
  RowActions,
} from "./adminChrome";
import { HeroIcon } from "./HeroIcon";
import { formatFileSize } from "./PosterCard";

type Decision = components["schemas"]["DuplicateDecision"];
type Refusal = components["schemas"]["DuplicateRefusal"];
type DupFile = components["schemas"]["DuplicateFile"];
type Outcome = components["schemas"]["ExecuteOutcome"];
type Finding = components["schemas"]["MisfiledFinding"];
type Keepers = Record<string, string>;
type T = ReturnType<typeof useT>;

/** The last trash run, offered for undo until the page is left. */
type Run = { label: string; ids: string[] };

const planKey = ["admin", "duplicates", "plan"] as const;

function planQuery(keepers: Keepers) {
  return {
    queryKey: [...planKey, keepers],
    queryFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/duplicates/plan", {
        body: { keepers },
      });
      return checkData(response.ok, data, error);
    },
  };
}

function basename(path: string | null | undefined): string {
  if (!path) {
    return "";
  }
  const i = path.lastIndexOf("/");
  return i < 0 ? path : path.slice(i + 1);
}

/** `Components.folder_of/1`: the folder, or nothing at the library root. */
function folderOf(path: string | null | undefined): string | null {
  if (!path) {
    return null;
  }
  const i = path.lastIndexOf("/");
  return i <= 0 ? null : path.slice(0, i);
}

function qualityLabel(f: DupFile): string {
  return [f.resolution, f.codec].filter((x) => x).join(" ");
}

/** `Float.round(fraction * 100, 1)` rendered as Elixir prints a float. */
function percent(fraction: number | null | undefined): string {
  const n = String(Math.round((fraction ?? 0) * 1000) / 10);
  return `${n.includes(".") ? n : `${n}.0`}%`;
}

const sizeOf = (files: DupFile[]) => files.reduce((acc, f) => acc + (f.size ?? 0), 0);

const fileCount = (t: T, n: number) => t.nt("%{count} file", "%{count} files", n);
const itemCount = (t: T, n: number) => t.nt("%{count} item", "%{count} items", n);
const trashFilesLabel = (t: T, n: number, size: string) =>
  t.nt("Trash %{count} file (%{size})", "Trash %{count} files (%{size})", n, { size });

export function AdminDuplicatesPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [keepers, setKeepers] = useState<Keepers>({});
  // Losers set to Keep; everything else a plan proposes is marked for trash.
  const [kept, setKept] = useState<Set<string>>(new Set());
  const [lastRun, setLastRun] = useState<Run | null>(null);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    document.title = `${t("Configuration - Duplicates")} · Mydia`;
  }, [t]);

  const plan = useQuery({ ...planQuery(keepers), placeholderData: keepPreviousData });
  const decisions = useMemo(() => plan.data?.decisions ?? [], [plan.data]);
  const refusals = plan.data?.refusals ?? [];
  const retention = plan.data?.retention_days ?? 30;

  const marked = (d: Decision) => d.losers.filter((f) => !kept.has(f.id));
  const selected = decisions.flatMap(marked);
  const reclaimable = sizeOf(selected);
  const totalLosers = decisions.reduce((acc, d) => acc + d.losers.length, 0);
  const affectedItems = decisions.filter((d) => marked(d).length > 0).length;

  const update = (fn: (s: Set<string>) => void) =>
    setKept((prev) => {
      const next = new Set(prev);
      fn(next);
      return next;
    });

  const keepFile = (d: Decision, file: DupFile) => {
    if (d.losers.some((f) => f.id === file.id)) {
      update((s) => s.add(file.id));
    }
  };

  // Trashing the keeper promotes a successor: the first loser set to Keep,
  // else the first loser.
  const trashFile = (d: Decision, file: DupFile) => {
    if (file.id !== d.keeper.id) {
      update((s) => s.delete(file.id));
      return;
    }
    const successor = d.losers.find((f) => kept.has(f.id)) ?? d.losers[0];
    if (!successor) {
      return;
    }
    update((s) => {
      s.delete(successor.id);
      s.delete(file.id);
    });
    setKeepers((k) => ({ ...k, [d.subject_id]: successor.id }));
  };

  const toggleGroup = (d: Decision) => {
    const keepAll = marked(d).length > 0;
    update((s) => {
      for (const f of d.losers) {
        if (keepAll) {
          s.add(f.id);
        } else {
          s.delete(f.id);
        }
      }
    });
  };

  const report = (outcome: Outcome, label: (count: number, size: string) => string) => {
    const problems: string[] = [];
    if (outcome.failed.length > 0) {
      problems.push(
        t.nt("%{count} could not be moved.", "%{count} could not be moved.", outcome.failed.length),
      );
    }
    if (outcome.aborted.length > 0) {
      problems.push(
        t.nt(
          "%{count} was skipped by re-verification.",
          "%{count} were skipped by re-verification.",
          outcome.aborted.length,
        ),
      );
    }
    setFlash(problems.length > 0 ? { kind: "error", text: problems.join(" ") } : null);
    setLastRun(
      outcome.trashed.length > 0
        ? {
            label: label(outcome.trashed.length, formatFileSize(outcome.bytes)),
            ids: outcome.trashed.map((f) => f.id),
          }
        : null,
    );
  };

  const refresh = () => queryClient.invalidateQueries({ queryKey: planKey });

  const execute = useMutation({
    mutationFn: async ({
      ids,
    }: {
      ids: string[];
      label: (count: number, size: string) => string;
    }) => {
      const { data, error, response } = await api.POST("/api/v1/library/duplicates/execute", {
        body: { file_ids: ids, keepers },
      });
      return checkData(response.ok, data, error);
    },
    onSuccess: (outcome, { label }) => report(outcome, label),
    onError: (_, { ids }) =>
      setFlash({
        kind: "error",
        text: t.nt("%{count} could not be moved.", "%{count} could not be moved.", ids.length),
      }),
    onSettled: () => {
      setConfirming(false);
      void refresh();
    },
  });

  const trashGroupNow = (d: Decision) =>
    execute.mutate({
      ids: marked(d).map((f) => f.id),
      label: (count, size) =>
        t.nt(
          "Trashed %{count} file from %{name} (%{size})",
          "Trashed %{count} files from %{name} (%{size})",
          count,
          {
            name: d.label,
            size,
          },
        ),
    });

  const confirmTrash = () =>
    execute.mutate({
      ids: selected.map((f) => f.id),
      label: (count, size) =>
        t.nt(
          "Trashed %{count} file across %{items} (%{size})",
          "Trashed %{count} files across %{items} (%{size})",
          count,
          {
            items: itemCount(t, affectedItems),
            size,
          },
        ),
    });

  const undo = useMutation({
    mutationFn: async (ids: string[]) => {
      const { data, error, response } = await api.POST("/api/v1/library/duplicates/undo", {
        body: { file_ids: ids },
      });
      return checkData(response.ok, data, error);
    },
    onSuccess: (outcome) => {
      update((s) => {
        for (const f of outcome.restored) {
          s.add(f.id);
        }
      });
      setFlash(
        outcome.failed.length > 0
          ? {
              kind: "error",
              text: t.nt(
                "%{count} file could not be restored.",
                "%{count} files could not be restored.",
                outcome.failed.length,
              ),
            }
          : null,
      );
    },
    onError: (_, ids) =>
      setFlash({
        kind: "error",
        text: t.nt(
          "%{count} file could not be restored.",
          "%{count} files could not be restored.",
          ids.length,
        ),
      }),
    onSettled: () => {
      setLastRun(null);
      void refresh();
    },
  });

  const headerActions = (
    <div className="join">
      {selected.length !== totalLosers && (
        <button
          id="duplicates-trash-all"
          type="button"
          className="btn btn-sm btn-ghost join-item"
          onClick={() => setKept(new Set())}
        >
          <HeroIcon name="hero-check-circle" className="h-4 w-4" /> {t("Mark all for trash")}
        </button>
      )}
      <button
        id="duplicates-trash-selected"
        type="button"
        className="btn btn-sm btn-error join-item"
        disabled={selected.length === 0}
        onClick={() => setConfirming(true)}
      >
        <HeroIcon name="hero-trash" className="h-4 w-4" />
        {trashFilesLabel(t, selected.length, formatFileSize(reclaimable))}
      </button>
    </div>
  );

  return (
    <AdminPage page="duplicates" count={decisions.length} actions={headerActions}>
      <FlashBanner flash={flash} />

      <p className="text-sm text-base-content/60">
        {t("Items holding more than one file, where every copy is proven to be the same content.")}{" "}
        {t(
          "Each file is set to either %{keep} or %{trash}; the best copy is listed first and kept, the rest are already marked for trash.",
          { keep: t("Keep"), trash: t("Trash") },
        )}{" "}
        {t(
          "Trash one item with its own button, or every item with the button above. Every item always keeps at least one file.",
        )}{" "}
        {t.nt(
          "Trashed files are held for %{count} day before permanent deletion, and a run can be undone until you leave this page.",
          "Trashed files are held for %{count} days before permanent deletion, and a run can be undone until you leave this page.",
          retention,
        )}
      </p>

      {plan.data && (
        <AdminList
          id="duplicates-groups"
          items={decisions}
          empty={
            refusals.length === 0
              ? t("No item holds more than one file. There are no duplicates to review.")
              : t(
                  "Nothing can be trashed safely right now. Every item below needs attention first.",
                )
          }
          row={(d) => (
            <DecisionRow
              key={d.subject_id}
              decision={d}
              trashing={new Set(marked(d).map((f) => f.id))}
              busy={execute.isPending}
              onKeep={(f) => keepFile(d, f)}
              onTrash={(f) => trashFile(d, f)}
              onToggle={() => toggleGroup(d)}
              onTrashNow={() => trashGroupNow(d)}
            />
          )}
        />
      )}

      {refusals.length > 0 && <NeedsAttention refusals={refusals} />}
      <Misfiled />

      {confirming && (
        <Modal
          id="duplicates-confirm-modal"
          title={t.nt("Trash %{count} file?", "Trash %{count} files?", selected.length)}
          subtitle={t.nt(
            "Across %{count} item, reclaiming %{size}.",
            "Across %{count} items, reclaiming %{size}.",
            affectedItems,
            { size: formatFileSize(reclaimable) },
          )}
          onClose={() => setConfirming(false)}
        >
          <p className="py-2">
            {t(
              "Every file marked for trash is a redundant copy of one set to Keep, so each item keeps a playable file.",
            )}{" "}
            {t.nt(
              "Trashed files are held for %{count} day before permanent deletion.",
              "Trashed files are held for %{count} days before permanent deletion.",
              retention,
            )}
          </p>
          <div className="modal-action">
            <button
              id="duplicates-cancel"
              type="button"
              className="btn btn-ghost"
              onClick={() => setConfirming(false)}
            >
              {t("Cancel")}
            </button>
            <button
              id="duplicates-confirm"
              type="button"
              className="btn btn-error"
              disabled={execute.isPending}
              onClick={confirmTrash}
            >
              {execute.isPending ? t("Trashing...") : t("Move to trash")}
            </button>
          </div>
        </Modal>
      )}

      {lastRun && (
        <div id="duplicates-undo-toast" className="toast toast-bottom toast-end z-50" role="status">
          <div className="alert alert-success w-80 max-w-80 text-wrap sm:w-96 sm:max-w-96">
            <HeroIcon name="hero-check-circle" className="size-5 shrink-0" />
            <span className="text-sm">{lastRun.label}</span>
            <div className="flex-1" />
            <button
              id="duplicates-undo"
              type="button"
              className="btn btn-sm btn-ghost"
              disabled={undo.isPending}
              onClick={() => undo.mutate(lastRun.ids)}
            >
              <HeroIcon name="hero-arrow-uturn-left" className="h-4 w-4" />{" "}
              {undo.isPending ? t("Undoing...") : t("Undo")}
            </button>
            <button
              id="duplicates-undo-dismiss"
              type="button"
              className="group cursor-pointer self-start"
              aria-label={t("Dismiss")}
              onClick={() => setLastRun(null)}
            >
              <HeroIcon name="hero-x-mark" className="size-5 opacity-40 group-hover:opacity-70" />
            </button>
          </div>
        </div>
      )}
    </AdminPage>
  );
}

function DecisionRow({
  decision,
  trashing,
  busy,
  onKeep,
  onTrash,
  onToggle,
  onTrashNow,
}: {
  decision: Decision;
  trashing: Set<string>;
  busy: boolean;
  onKeep: (f: DupFile) => void;
  onTrash: (f: DupFile) => void;
  onToggle: () => void;
  onTrashNow: () => void;
}) {
  const t = useT();
  const files = [decision.keeper, ...decision.losers];
  const marked = decision.losers.filter((f) => trashing.has(f.id));
  const bytes = formatFileSize(sizeOf(marked));
  const toggleLabel = marked.length > 0 ? t("Keep all") : t("Mark all for trash");
  const trashLabel = trashFilesLabel(t, marked.length, bytes);
  return (
    <AdminRow
      id={`duplicates-group-${decision.subject_id}`}
      title={decision.label}
      descriptor={decision.reason}
      badges={
        <>
          <span className="badge badge-sm badge-outline">{fileCount(t, files.length)}</span>
          {marked.length > 0 && (
            <span className="badge badge-sm badge-outline badge-error">
              {t.nt("%{count} to trash · %{size}", "%{count} to trash · %{size}", marked.length, {
                size: bytes,
              })}
            </span>
          )}
          {marked.length === 0 && (
            <span className="badge badge-sm badge-outline">{t("Keeping all")}</span>
          )}
        </>
      }
      actions={
        <RowActions>
          <RowAction
            id={`duplicates-group-mark-${decision.subject_id}`}
            icon="hero-check-circle"
            title={toggleLabel}
            onClick={onToggle}
          />
          <RowAction
            id={`duplicates-group-trash-${decision.subject_id}`}
            icon="hero-trash"
            destructive
            title={trashLabel}
            disabled={marked.length === 0 || busy}
            onClick={onTrashNow}
          />
        </RowActions>
      }
      body={
        <div className="divide-y divide-base-300 rounded-box bg-base-100">
          {files.map((f) => {
            const isTrashing = trashing.has(f.id);
            const folder = folderOf(f.relative_path);
            return (
              <div key={f.id} className="flex items-center gap-3 px-3 py-2 max-sm:flex-wrap">
                <div className="min-w-0 flex-1 max-sm:basis-full">
                  <div
                    className={`truncate text-sm ${isTrashing ? "line-through opacity-50" : ""}`}
                  >
                    {basename(f.relative_path)}
                  </div>
                  {folder && <div className="truncate text-xs opacity-50">{folder}</div>}
                </div>
                <div className="ml-auto flex items-center gap-3 sm:ml-0">
                  {f.id === decision.keeper.id && !isTrashing && (
                    <span className="badge badge-sm badge-ghost hidden sm:inline-flex">
                      {t("Best copy")}
                    </span>
                  )}
                  <span className="badge badge-ghost badge-sm">{qualityLabel(f)}</span>
                  <span className="text-xs whitespace-nowrap opacity-60">
                    {formatFileSize(f.size)}
                  </span>
                  <div
                    className="join shrink-0"
                    role="radiogroup"
                    aria-label={t("Disposition for %{path}", { path: f.relative_path ?? "" })}
                  >
                    <input
                      type="radio"
                      className="join-item btn btn-xs"
                      id={`duplicates-keep-${f.id}`}
                      name={`disposition-${f.id}`}
                      aria-label={t("Keep")}
                      checked={!isTrashing}
                      onChange={() => onKeep(f)}
                    />
                    <input
                      type="radio"
                      className={`join-item btn btn-xs ${
                        isTrashing
                          ? "[--btn-color:var(--color-error)] [--btn-fg:var(--color-error-content)]"
                          : ""
                      }`}
                      id={`duplicates-trash-${f.id}`}
                      name={`disposition-${f.id}`}
                      aria-label={t("Trash")}
                      checked={isTrashing}
                      onChange={() => onTrash(f)}
                    />
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      }
    />
  );
}

function refusalLabel(t: T, reason: string): string {
  switch (reason) {
    case "duplicate_registration":
      return t("Registered twice");
    case "unanalyzed":
      return t("Not analyzed");
    case "duration_mismatch":
      return t("Different lengths");
    case "name_mismatch":
      return t("Names disagree");
    case "episode_mismatch":
      return t("Wrong episode");
    default:
      return t("Nothing to trash");
  }
}

function refusalExplanation(t: T, r: Refusal): string {
  const d = r.detail;
  switch (r.reason) {
    case "duplicate_registration":
      return t(
        "One file on disk is registered twice (%{path}). Trashing a copy would move the only real file. Rescan this library path instead.",
        { path: d.path ?? "" },
      );
    case "unanalyzed":
      return t.nt(
        "%{count} file has no duration, so it cannot be compared. Run analysis first.",
        "%{count} files have no duration, so they cannot be compared. Run analysis first.",
        d.unanalyzed_count ?? 0,
      );
    case "duration_mismatch":
      return t(
        "These files are %{spread} apart in length, more than the %{tolerance} allowed, so they are not the same content. This is usually bonus features or a file matched to the wrong item.",
        { spread: percent(d.spread), tolerance: percent(d.tolerance) },
      );
    case "name_mismatch":
      return t(
        "At least one filename does not belong to this item. Fix the match before trashing anything.",
      );
    case "episode_mismatch":
      return t("At least one filename names a different episode than the one it is attached to.");
    default:
      return t("Only one file remains.");
  }
}

/**
 * Refused groups. Elixir lets an operator send stray files to Review from
 * here; the send_to_review action is not ported yet, so the section only
 * explains what is wrong.
 */
// SIMPLIFIED(page:/admin/duplicates): display only. Elixir's Leave/Review radios,
// "Send N files to Review" buttons, review modal and "Mark flagged" reset need
// send_to_review, whose action is not ported.
function NeedsAttention({ refusals }: { refusals: Refusal[] }) {
  const t = useT();
  return (
    <section id="duplicates-needs-attention" className="space-y-2">
      <h2 className="flex items-center gap-2 text-xl font-semibold">
        {t("Needs Attention")}
        <span className="badge badge-outline badge-warning">{refusals.length}</span>
      </h2>
      <p className="text-sm text-base-content/60">
        {t("These are matching or scanning problems rather than duplicates.")}
      </p>
      <ul id="duplicates-refusals" className="divide-y divide-base-300 rounded-box bg-base-200">
        {refusals.map((r) => (
          <li
            key={r.subject_id}
            id={`duplicates-refusal-${r.subject_id}`}
            className="space-y-2 p-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="font-semibold">{r.label}</div>
                <div className="text-sm text-base-content/70">{fileCount(t, r.files.length)}</div>
              </div>
              <span className="badge badge-sm badge-outline badge-warning">
                {refusalLabel(t, r.reason)}
              </span>
            </div>
            <p className="text-sm text-base-content/60">{refusalExplanation(t, r)}</p>
            {r.reason === "duplicate_registration" ? (
              <ul className="list-disc pl-5 text-xs opacity-60">
                {r.files.map((f) => (
                  <li key={f.id}>{f.relative_path}</li>
                ))}
              </ul>
            ) : (
              <FileList
                files={r.files}
                suspects={new Set(r.suspects)}
                idPrefix="duplicates"
                suspectText={t("Doesn't match")}
              />
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}

function FileList({
  files,
  suspects,
  idPrefix,
  suspectText,
}: {
  files: DupFile[];
  suspects: Set<string> | Map<string, string>;
  idPrefix: string;
  suspectText: string | ((id: string) => string);
}) {
  return (
    <div className="divide-y divide-base-300 rounded-box bg-base-100">
      {files.map((f) => {
        const folder = folderOf(f.relative_path);
        return (
          <div key={f.id} className="flex flex-wrap items-center gap-3 px-3 py-2">
            <div className="min-w-0 basis-full sm:flex-1 sm:basis-auto">
              <div className="truncate text-sm">{basename(f.relative_path)}</div>
              {folder && <div className="truncate text-xs opacity-50">{folder}</div>}
            </div>
            {suspects.has(f.id) && (
              <span
                id={`${idPrefix}-suspect-${f.id}`}
                className="badge badge-sm badge-warning badge-outline ml-auto shrink-0 sm:ml-0"
              >
                {typeof suspectText === "string" ? suspectText : suspectText(f.id)}
              </span>
            )}
          </div>
        );
      })}
    </div>
  );
}

/**
 * The Misfiled section: an on-demand scan for files whose own name and folder
 * point to another title or episode. Display only, as Needs Attention.
 */
// SIMPLIFIED(page:/admin/duplicates): display only. Elixir's per-file Leave/Review
// radios and "Send to Review" actions need send_to_review, whose action is not ported.
function Misfiled() {
  const t = useT();
  const scan = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/duplicates/misfiled/scan");
      return checkData(response.ok, data, error).findings;
    },
  });
  const findings = scan.data;
  return (
    <div id="misfiled">
      <AdminSection
        id="misfiled-section"
        title={t("Misfiled")}
        icon="hero-document-magnifying-glass"
        count={findings ? findings.length : null}
        actions={
          <button
            id="misfiled-scan"
            type="button"
            className="btn btn-sm"
            disabled={scan.isPending}
            onClick={() => scan.mutate()}
          >
            {scan.isPending ? (
              <span className="loading loading-spinner loading-xs" />
            ) : (
              <HeroIcon name="hero-arrow-path" className="h-4 w-4" />
            )}
            {findings ? t("Scan again") : t("Scan for misfiled files")}
          </button>
        }
      >
        <p className="text-sm text-base-content/60">
          {t(
            "Files attached to an item while their own name and folder point to a different title or episode.",
          )}{" "}
          {t(
            "They don't collide with another file, so Needs Attention can't see them. Scanning reads every file in the library and can take a while.",
          )}
        </p>
        {scan.isError && (
          <div id="misfiled-error" role="alert" className="alert alert-error text-sm">
            {t("The scan failed. Check the server logs, then try again.")}
          </div>
        )}
        {findings && findings.length === 0 && (
          <div
            id="misfiled-empty"
            className="rounded-box bg-base-200 p-4 text-sm text-base-content/70"
          >
            <HeroIcon name="hero-check-circle" className="inline h-5 w-5 text-success" />{" "}
            {t("No misfiled files found.")}
          </div>
        )}
        {findings && findings.length > 0 && (
          <AdminList
            id="misfiled-items"
            items={findings}
            empty={t("No misfiled files found.")}
            row={(f) => <MisfiledItem key={f.media_item_id} finding={f} />}
          />
        )}
      </AdminSection>
    </div>
  );
}

function MisfiledItem({ finding }: { finding: Finding }) {
  const t = useT();
  const reasons = new Map(finding.suspects.map((s) => [s.file.id, s.reason]));
  return (
    <div id={`misfiled-item-${finding.media_item_id}`} className="space-y-2 p-3 sm:p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="font-semibold">{finding.title}</div>
          <div className="text-sm text-base-content/70">
            {t.nt(
              "%{count} file of %{total} flagged",
              "%{count} files of %{total} flagged",
              finding.suspects.length,
              {
                total: finding.file_count,
              },
            )}
          </div>
        </div>
        {finding.nothing_binds && (
          <span className="badge badge-sm badge-outline badge-warning">{t("Nothing matches")}</span>
        )}
      </div>
      {finding.nothing_binds && (
        <p className="text-sm text-base-content/60">
          {t("None of this item's files match its title, so nothing says which one is right.")}{" "}
          {t("Check the item's match before sending anything.")}
        </p>
      )}
      <FileList
        files={finding.suspects.map((s) => s.file)}
        suspects={reasons}
        idPrefix="misfiled"
        suspectText={(id) =>
          reasons.get(id) === "wrong_episode" ? t("Wrong episode") : t("Doesn't match")
        }
      />
    </div>
  );
}
