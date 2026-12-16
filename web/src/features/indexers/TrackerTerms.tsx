import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { type Flash, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  deleteTrackerRule,
  createTrackerRule,
  indexersKeys,
  type IndexerTrackerRow,
  type TrackerRuleConfig,
  type TrackerRuleInput,
  updateTrackerRule,
} from "./api";
import { errorText, limitsSummary, termsSummary } from "./presentation";
import { ConfirmDialog } from "./ui";

type EditingRule = { mode: "new" | "edit"; tracker: string; rule: TrackerRuleConfig | null };

function numOrNull(value: string): number | null {
  const trimmed = value.trim();
  if (trimmed === "") return null;
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : null;
}

function strOrEmpty(value: number | null | undefined): string {
  return value === null || value === undefined ? "" : String(value);
}

export function TrackerTermsSection({
  rows,
  loading,
  error,
  onFlash,
}: {
  rows: IndexerTrackerRow[] | undefined;
  loading: boolean;
  error: unknown;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [editing, setEditing] = useState<EditingRule | null>(null);
  const [deleting, setDeleting] = useState<IndexerTrackerRow | null>(null);

  const remove = useMutation({
    mutationFn: (ruleId: string) => deleteTrackerRule(ruleId),
    onSuccess: () => {
      setDeleting(null);
      onFlash({ kind: "info", text: t("Tracker override removed") });
      void queryClient.invalidateQueries({ queryKey: indexersKeys.trackers() });
    },
    onError: (err) => {
      setDeleting(null);
      onFlash({
        kind: "error",
        text: errorText(err, t("Failed to remove the tracker override")),
      });
    },
  });

  const rowId = (row: IndexerTrackerRow) => `tracker-${row.key.replace(/[^a-z0-9]+/gi, "-")}`;
  const isRuntime = (rule: TrackerRuleConfig | null | undefined) =>
    Boolean(rule && (rule.runtime || rule.id.startsWith("runtime::")));

  return (
    <section id="tracker-terms-section" aria-labelledby="tracker-terms-title" className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="tracker-terms-title" className="flex items-center gap-2 text-lg font-semibold">
          <Icon name="scale" className="h-5 w-5 opacity-60" />
          {t("Tracker terms")}
          <span className="badge badge-sm badge-ghost">{rows?.length ?? 0}</span>
        </h2>
        <button
          id="new-tracker-rule"
          type="button"
          className="btn btn-ghost btn-xs text-primary"
          onClick={() => setEditing({ mode: "new", tracker: "", rule: null })}
        >
          <Icon name="plus-circle" className="h-3 w-3" />
          {t("Add override")}
        </button>
      </div>
      <p className="text-sm text-base-content/70">
        {t(
          "Seeding rules each tracker reported in the last %{days} days. An override replaces what the tracker reports; downloads keep the terms in force when they were grabbed.",
          { days: 30 },
        )}
      </p>
      {loading && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {error !== null && error !== undefined && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {rows && rows.length === 0 && (
        <p className="text-sm text-base-content/70">{t("No trackers seen in search results yet.")}</p>
      )}
      {rows && rows.length > 0 && (
        <ul id="tracker-terms" className="divide-y divide-base-300 rounded-box bg-base-200">
          {rows.map((row) => {
            const runtime = isRuntime(row.rule);
            const limits = limitsSummary(t, row.rule);
            return (
              <li key={row.key} id={rowId(row)} className="flex flex-wrap items-start justify-between gap-3 p-4">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold">{row.tracker}</span>
                    {runtime && (
                      <span
                        className="badge badge-sm badge-outline"
                        title={t("Configured via environment variables (read-only)")}
                      >
                        ENV
                      </span>
                    )}
                    {row.rule && (
                      <span className="badge badge-sm badge-outline badge-primary">{t("Override")}</span>
                    )}
                    {row.stale && (
                      <span className="badge badge-sm badge-outline badge-warning">{t("Stale")}</span>
                    )}
                  </div>
                  <div className="mt-1 text-sm text-base-content/70">
                    <span>{termsSummary(t, row.effective)}</span>
                    {limits && (
                      <span>
                        {" "}
                        · {limits}
                      </span>
                    )}
                  </div>
                  {row.stale && (
                    <p className="mt-1 text-sm text-warning">
                      {t(
                        "This override matched no search result or grab in %{days} days. The tracker may have been renamed in Prowlarr or Jackett.",
                        { days: 30 },
                      )}
                    </p>
                  )}
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    disabled={runtime}
                    title={
                      runtime ? t("Cannot edit an override from the config file or environment") : undefined
                    }
                    onClick={() =>
                      setEditing({
                        mode: row.rule ? "edit" : "new",
                        tracker: row.tracker,
                        rule: row.rule ?? null,
                      })
                    }
                  >
                    {t("Edit override")}
                  </button>
                  {row.rule && (
                    <button
                      type="button"
                      className="btn btn-ghost btn-sm text-error"
                      disabled={runtime}
                      title={
                        runtime
                          ? t("Cannot remove an override from the config file or environment")
                          : undefined
                      }
                      onClick={() => setDeleting(row)}
                    >
                      {t("Remove override")}
                    </button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}

      {editing && (
        <TrackerRuleModal
          editing={editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            onFlash({ kind: "info", text: t("Tracker override saved") });
            void queryClient.invalidateQueries({ queryKey: indexersKeys.trackers() });
          }}
        />
      )}
      {deleting?.rule && (
        <ConfirmDialog
          id="tracker-rule-delete"
          title={t("Remove the override for this tracker?")}
          confirmLabel={t("Remove")}
          pending={remove.isPending}
          onClose={() => setDeleting(null)}
          onConfirm={() => remove.mutate(deleting.rule!.id)}
        />
      )}
    </section>
  );
}

function TrackerRuleModal({
  editing,
  onClose,
  onSaved,
}: {
  editing: EditingRule;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const rule = editing.rule;
  const [tracker, setTracker] = useState(rule?.tracker ?? editing.tracker);
  const [seedRatio, setSeedRatio] = useState(strOrEmpty(rule?.seed_ratio));
  const [seedTime, setSeedTime] = useState(strOrEmpty(rule?.seed_time));
  const [privacy, setPrivacy] = useState(
    rule?.private === null || rule?.private === undefined ? "" : String(rule.private),
  );
  const [grabLimit, setGrabLimit] = useState(strOrEmpty(rule?.grab_limit));
  const [queryLimit, setQueryLimit] = useState(strOrEmpty(rule?.query_limit));
  const [failure, setFailure] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: (input: TrackerRuleInput) =>
      editing.mode === "edit" && rule ? updateTrackerRule(rule.id, input) : createTrackerRule(input),
    onSuccess: onSaved,
    onError: (err) => setFailure(errorText(err, t("An error occurred"))),
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setFailure(null);
    save.mutate({
      tracker: tracker.trim(),
      seed_ratio: numOrNull(seedRatio),
      seed_time: numOrNull(seedTime),
      private: privacy === "" ? null : privacy === "true",
      grab_limit: numOrNull(grabLimit),
      query_limit: numOrNull(queryLimit),
    });
  };

  return (
    <Modal
      id="tracker-rule-modal"
      title={editing.mode === "new" ? t("Add Tracker Override") : t("Edit Tracker Override")}
      subtitle={t("Leave a field empty to keep what the tracker reports.")}
      onClose={onClose}
    >
      {failure && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{failure}</span>
        </div>
      )}
      <form onSubmit={submit} className="space-y-4">
        <div className="form-control w-full">
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Tracker")}</span>
            <input
              className="input input-bordered w-full"
              value={tracker}
              required
              autoComplete="off"
              onChange={(e) => setTracker(e.target.value)}
            />
          </label>
          <span className="mt-1 text-xs text-base-content/60">
            {t("The tracker name as search results show it. Matching ignores case.")}
          </span>
        </div>
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Minimum ratio")}</span>
          <input
            type="number"
            min="0"
            step="0.01"
            className="input input-bordered w-full"
            value={seedRatio}
            onChange={(e) => setSeedRatio(e.target.value)}
          />
        </label>
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Minimum seed time (minutes)")}</span>
          <input
            type="number"
            min="0"
            step="1"
            className="input input-bordered w-full"
            value={seedTime}
            onChange={(e) => setSeedTime(e.target.value)}
          />
        </label>
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Private tracker")}</span>
          <select
            className="select select-bordered w-full"
            value={privacy}
            onChange={(e) => setPrivacy(e.target.value)}
          >
            <option value="">{t("As reported")}</option>
            <option value="true">{t("Yes")}</option>
            <option value="false">{t("No")}</option>
          </select>
        </label>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Grabs per day")}</span>
            <input
              type="number"
              min="0"
              step="1"
              className="input input-bordered w-full"
              value={grabLimit}
              onChange={(e) => setGrabLimit(e.target.value)}
            />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Searches per day")}</span>
            <input
              type="number"
              min="0"
              step="1"
              className="input input-bordered w-full"
              value={queryLimit}
              onChange={(e) => setQueryLimit(e.target.value)}
            />
          </label>
        </div>
        <p className="text-xs text-base-content/60">
          {t(
            "Optional caps over a rolling 24 hours. At a cap, automatic search skips this tracker and manual search says why. Searches count only for an indexer named after the tracker; Prowlarr enforces its own limits for the trackers behind it.",
          )}
        </p>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            <Icon name="check-circle" className="h-4 w-4" />
            {t("Save Override")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
