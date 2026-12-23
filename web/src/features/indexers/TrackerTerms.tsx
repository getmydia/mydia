import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  AdminList,
  AdminRow,
  AdminSection,
  EnvLockBadge,
  RowAction,
  RowActions,
} from "./adminChrome";
import {
  createTrackerRule,
  deleteTrackerRule,
  type IndexerTrackerRow,
  indexersKeys,
  type TrackerRuleConfig,
  type TrackerRuleInput,
  updateTrackerRule,
} from "./api";
import { HeroIcon } from "./heroicon";
import { limitsSummary, termsSummary } from "./presentation";
import { ConfirmDialog } from "./ui";

type EditingRule = { mode: "new" | "edit"; tracker: string; rule: TrackerRuleConfig | null };

function numOrNull(value: string): number | null {
  const trimmed = value.trim();
  if (trimmed === "") {
    return null;
  }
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
  const deletingRule = deleting?.rule;

  return (
    <AdminSection
      id="tracker-terms-section"
      title={t("Tracker terms")}
      icon="hero-scale"
      count={rows?.length ?? 0}
      actions={
        <button
          id="new-tracker-rule"
          type="button"
          className="btn btn-xs btn-ghost text-primary"
          onClick={() => setEditing({ mode: "new", tracker: "", rule: null })}
        >
          <HeroIcon name="hero-plus" className="w-3 h-3" /> {t("Add override")}
        </button>
      }
    >
      <p className="text-sm text-base-content/70">
        {t(
          "Seeding rules each tracker reported in the last %{days} days. An override replaces what the tracker reports; downloads keep the terms in force when they were grabbed.",
          { days: 30 },
        )}
      </p>
      {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
      {loading && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {error !== null && error !== undefined && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {rows && (
        <AdminList
          id="tracker-terms"
          items={rows}
          empty={t("No trackers seen in search results yet.")}
          row={(row) => {
            const runtime = isRuntime(row.rule);
            const limits = limitsSummary(t, row.rule);
            const key = rowId(row);
            return (
              <AdminRow
                key={row.key}
                id={key}
                title={
                  <>
                    {row.tracker}
                    {runtime && <EnvLockBadge />}
                  </>
                }
                descriptor={
                  <>
                    <span>{termsSummary(t, row.effective)}</span>
                    {limits && <span> · {limits}</span>}
                  </>
                }
                details={
                  row.stale ? (
                    <span className="text-warning text-sm">
                      {t(
                        "This override matched no search result or grab in %{days} days. The tracker may have been renamed in Prowlarr or Jackett.",
                        { days: 30 },
                      )}
                    </span>
                  ) : undefined
                }
                badges={
                  <>
                    {row.rule && (
                      <span className="badge badge-sm badge-outline badge-primary">
                        {t("Override")}
                      </span>
                    )}
                    {row.stale && (
                      <span className="badge badge-sm badge-outline badge-warning">
                        {t("Stale")}
                      </span>
                    )}
                  </>
                }
                actions={
                  <RowActions>
                    <RowAction
                      id={`edit-${key}`}
                      icon="hero-pencil"
                      title={t("Edit override")}
                      disabled={runtime}
                      disabledReason={
                        runtime
                          ? t("Cannot edit an override from the config file or environment")
                          : null
                      }
                      onClick={() =>
                        setEditing({
                          mode: row.rule ? "edit" : "new",
                          tracker: row.tracker,
                          rule: row.rule ?? null,
                        })
                      }
                    />
                    {row.rule && (
                      <RowAction
                        id={`delete-${key}`}
                        icon="hero-trash"
                        title={t("Remove override")}
                        destructive
                        disabled={runtime}
                        disabledReason={
                          runtime
                            ? t("Cannot remove an override from the config file or environment")
                            : null
                        }
                        onClick={() => setDeleting(row)}
                      />
                    )}
                  </RowActions>
                }
              />
            );
          }}
        />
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
      {deletingRule && (
        <ConfirmDialog
          id="tracker-rule-delete"
          title={t("Remove the override for this tracker?")}
          confirmLabel={t("Remove")}
          pending={remove.isPending}
          onClose={() => setDeleting(null)}
          onConfirm={() => remove.mutate(deletingRule.id)}
        />
      )}
    </AdminSection>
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
      editing.mode === "edit" && rule
        ? updateTrackerRule(rule.id, input)
        : createTrackerRule(input),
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
      icon={editing.mode === "new" ? "hero-plus-circle" : "hero-pencil-square"}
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
