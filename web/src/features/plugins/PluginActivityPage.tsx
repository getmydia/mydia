import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import {
  listJournal,
  type PluginJournalEntry,
  pluginErrorCode,
  pluginsKeys,
  undoJournalBatch,
  undoJournalEntry,
} from "./api";
import { HeroIcon } from "./HeroIcon";
import { journalStatusClass, journalStatusLabel } from "./presentation";

type Batch = { id: string; first: PluginJournalEntry; entries: PluginJournalEntry[] };

function groupBatches(entries: PluginJournalEntry[]): Batch[] {
  const groups = new Map<string, Batch>();
  for (const entry of entries) {
    const batch = groups.get(entry.batch_id);
    if (batch) {
      batch.entries.push(entry);
    } else {
      groups.set(entry.batch_id, { id: entry.batch_id, first: entry, entries: [entry] });
    }
  }
  return [...groups.values()].sort(
    (a, b) => new Date(b.first.inserted_at).getTime() - new Date(a.first.inserted_at).getTime(),
  );
}

/** `MydiaWeb.PluginPageLive.Activity`: the signed-in user's journaled writes for one plugin, with undo. */
export function PluginActivityPage() {
  const t = useT();
  const display = useTimeDisplay();
  const { slug } = useParams({ strict: false }) as { slug: string };
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Activity")} · Mydia`;
  }, [t]);

  const journal = useQuery({
    queryKey: pluginsKeys.journal(slug),
    queryFn: () => listJournal(slug, 100),
  });

  const refresh = () => queryClient.invalidateQueries({ queryKey: pluginsKeys.journal(slug) });

  const undoEntry = useMutation({
    mutationFn: (id: string) => undoJournalEntry(slug, id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Undone.") });
    },
    onError: (err) => {
      switch (pluginErrorCode(err)) {
        case "conflict":
          setFlash({ kind: "error", text: t("That changed since, so it was left as it is.") });
          break;
        case "irreversible":
          setFlash({ kind: "error", text: t("That change can no longer be undone.") });
          break;
        case "already_undone":
          setFlash({ kind: "info", text: t("That was already undone.") });
          break;
        default:
          setFlash({ kind: "error", text: t("Could not undo that change.") });
      }
    },
    onSettled: () => {
      void refresh();
    },
  });

  const undoBatch = useMutation({
    mutationFn: (batchId: string) => undoJournalBatch(slug, batchId),
    onSuccess: (entries) => {
      if (entries.every((entry) => entry.status === "undone")) {
        setFlash({ kind: "info", text: t("Undone.") });
      } else {
        setFlash({
          kind: "error",
          text: t("Some changes could not be undone, and were left as they are."),
        });
      }
    },
    onError: () => {
      setFlash({ kind: "error", text: t("Could not undo that change.") });
    },
    onSettled: () => {
      void refresh();
    },
  });

  const entries = journal.data ?? [];
  const batches = groupBatches(entries);

  return (
    <div className="max-w-2xl space-y-4">
      <Link
        to="/plugins/$slug"
        params={{ slug }}
        id="activity-back"
        className="btn btn-ghost btn-sm"
      >
        <HeroIcon name="arrow-left" className="h-4 w-4" /> {t("Back")}
      </Link>
      <h1 className="text-xl font-semibold">{t("Activity")}</h1>
      <FlashBanner flash={flash} />

      {journal.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {journal.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {journal.isSuccess && batches.length === 0 && (
        <p id="journal-empty" className="text-base-content/60">
          {t("Nothing yet.")}
        </p>
      )}

      {batches.map((batch) => {
        const batchId = batch.id;
        return (
          <div
            key={batchId}
            id={`batch-${batchId}`}
            className="card border border-base-300 bg-base-100"
          >
            <div className="card-body gap-2 p-4">
              <div className="flex items-center justify-between">
                <span className="text-xs text-base-content/60">
                  {formatDisplay(batch.first.inserted_at, "datetime", display)}
                </span>
                {batch.entries.length > 1 &&
                  batch.entries.some((entry) => entry.status === "applied") && (
                    <button
                      id={`undo-batch-${batchId}`}
                      type="button"
                      className="btn btn-ghost btn-xs"
                      disabled={undoBatch.isPending}
                      onClick={() => undoBatch.mutate(batchId)}
                    >
                      {t("Undo all")}
                    </button>
                  )}
              </div>
              {batch.entries.map((entry) => (
                <div
                  key={entry.id}
                  id={`journal-${entry.id}`}
                  className="flex items-center gap-3 text-sm"
                >
                  <span className="flex-1">{entry.description}</span>
                  {entry.status !== "applied" && (
                    <span className={`badge badge-sm ${journalStatusClass(entry.status)}`}>
                      {journalStatusLabel(entry.status)}
                    </span>
                  )}
                  {entry.status === "applied" && (
                    <button
                      id={`undo-${entry.id}`}
                      type="button"
                      className="btn btn-ghost btn-xs"
                      disabled={undoEntry.isPending}
                      onClick={() => undoEntry.mutate(entry.id)}
                    >
                      {t("Undo")}
                    </button>
                  )}
                </div>
              ))}
            </div>
          </div>
        );
      })}
    </div>
  );
}
