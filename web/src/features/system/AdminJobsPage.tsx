import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { getLocale, useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal, check } from "../accounts/adminUi";
import { Icon } from "./icons";

type JobListResponse = components["schemas"]["JobListResponse"];
type JobView = components["schemas"]["AdminJobView"];
type QueueStateCount = components["schemas"]["QueueStateCount"];
type T = ReturnType<typeof useT>;

const PAGE_SIZE = 20;

const jobsKey = (worker: string, state: string) => ["system", "jobs", worker, state] as const;

registerEventInvalidations("jobs.started", [["system", "jobs"]]);
registerEventInvalidations("jobs.finished", [["system", "jobs"]]);

const RETRYABLE_STATES = new Set(["scheduled", "retryable", "discarded", "cancelled", "suspended"]);
const CANCELLABLE_STATES = new Set(["available", "scheduled", "executing", "retryable", "suspended"]);
const DISCARDABLE_STATES = new Set(["available", "scheduled", "retryable", "suspended"]);

const STATE_OPTIONS = [
  "available",
  "scheduled",
  "executing",
  "retryable",
  "completed",
  "discarded",
  "cancelled",
  "suspended",
] as const;

function stateBadgeClass(state: string): string {
  switch (state) {
    case "completed":
      return "badge-success";
    case "failed":
    case "discarded":
      return "badge-error";
    case "cancelled":
    case "retryable":
      return "badge-warning";
    case "scheduled":
      return "badge-info";
    case "executing":
      return "badge-primary";
    default:
      return "badge-ghost";
  }
}

function stateLabel(t: T, state: string): string {
  switch (state) {
    case "completed":
    case "failed":
    case "discarded":
    case "cancelled":
    case "retryable":
    case "scheduled":
    case "executing":
    case "available":
    case "pending":
      return t.pt("job state", state);
    default:
      return state;
  }
}

function filterStateLabel(t: T, state: string): string {
  switch (state) {
    case "completed":
      return t.pt("job state filter", "Completed");
    case "discarded":
      return t.pt("job state filter", "Discarded");
    case "retryable":
      return t.pt("job state filter", "Retryable");
    case "executing":
      return t.pt("job state filter", "Executing");
    default:
      return stateLabel(t, state);
  }
}

function shortWorkerName(worker: string): string {
  const parts = worker.split(".");
  return parts[parts.length - 1] || worker;
}

function formatDateTime(iso: string | null | undefined): string {
  if (!iso) return "—";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "—";
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "medium",
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}

function formatDuration(t: T, attemptedAt: string | null | undefined, completedAt: string | null | undefined): string {
  if (!attemptedAt || !completedAt) return t("N/A");
  const ms = new Date(completedAt).getTime() - new Date(attemptedAt).getTime();
  if (!Number.isFinite(ms) || ms < 0) return t("N/A");
  if (ms >= 60_000) return `${(ms / 60_000).toFixed(1)}m`;
  if (ms >= 1_000) return `${(ms / 1_000).toFixed(1)}s`;
  return `${Math.round(ms)}ms`;
}

// SIMPLIFIED(page:/admin/jobs): Renders queue stats, executing jobs, worker counts, and paginated job history with retry/cancel/discard actions from /api/v1/system/jobs; queue filtering is applied client-side, and cron schedule listing / manual trigger require dedicated cron endpoints not yet in the API.
export function AdminJobsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [workerFilter, setWorkerFilter] = useState("");
  const [stateFilter, setStateFilter] = useState("");
  const [queueFilter, setQueueFilter] = useState("");
  const [flash, setFlash] = useState<Flash | null>(null);
  const [selectedJob, setSelectedJob] = useState<JobView | null>(null);

  useEffect(() => {
    document.title = `${t("Background Jobs")} · Mydia`;
  }, [t]);

  const jobsQuery = useInfiniteQuery({
    queryKey: jobsKey(workerFilter, stateFilter),
    initialPageParam: 0,
    queryFn: async ({ pageParam }): Promise<JobListResponse> => {
      const { data, error, response } = await api.GET("/api/v1/system/jobs", {
        params: {
          query: {
            ...(workerFilter ? { worker: workerFilter } : {}),
            ...(stateFilter ? { state: stateFilter } : {}),
            limit: PAGE_SIZE,
            offset: pageParam,
          },
        },
      });
      check(response.ok, error);
      if (!data) throw new Error("could not load background jobs");
      return data;
    },
    getNextPageParam: (lastPage, allPages) => {
      if (!lastPage.has_more) return undefined;
      return allPages.reduce((sum, page) => sum + page.items.length, 0);
    },
  });

  const refreshAll = () => queryClient.invalidateQueries({ queryKey: ["system", "jobs"] });

  const jobAction = useMutation({
    mutationFn: async ({ id, action }: { id: number; action: "retry" | "cancel" | "discard" }) => {
      if (action === "retry") {
        const { data, error, response } = await api.POST("/api/v1/system/jobs/{id}/retry", {
          params: { path: { id } },
        });
        check(response.ok, error);
        return data;
      }
      if (action === "cancel") {
        const { data, error, response } = await api.POST("/api/v1/system/jobs/{id}/cancel", {
          params: { path: { id } },
        });
        check(response.ok, error);
        return data;
      }
      const { data, error, response } = await api.POST("/api/v1/system/jobs/{id}/discard", {
        params: { path: { id } },
      });
      check(response.ok, error);
      return data;
    },
    onSuccess: (updated, vars) => {
      if (updated && selectedJob?.id === updated.id) {
        setSelectedJob(updated);
      }
      const msg =
        vars.action === "retry"
          ? t("Job queued for retry")
          : vars.action === "cancel"
            ? t("Job cancelled")
            : t("Job discarded");
      setFlash({ kind: "info", text: msg });
      void refreshAll();
    },
    onError: (err) => {
      const msg = err instanceof ApiFailure && err.message ? err.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
    },
  });

  const pages = jobsQuery.data?.pages ?? [];
  const summary = pages[0];
  const allItems = useMemo(() => pages.flatMap((p) => p.items), [pages]);

  const filteredItems = useMemo(
    () => (queueFilter ? allItems.filter((item) => item.queue === queueFilter) : allItems),
    [allItems, queueFilter],
  );

  const workerOptions = useMemo(() => {
    const set = new Set<string>();
    for (const w of summary?.workers ?? []) set.add(w.worker);
    for (const item of allItems) set.add(item.worker);
    return Array.from(set).sort();
  }, [summary?.workers, allItems]);

  const queueOptions = useMemo(() => {
    const set = new Set<string>();
    for (const qc of summary?.queue_counts ?? []) set.add(qc.queue);
    for (const item of allItems) set.add(item.queue);
    return Array.from(set).sort();
  }, [summary?.queue_counts, allItems]);

  const queueGroups = useMemo(() => {
    const grouped = new Map<string, QueueStateCount[]>();
    for (const entry of summary?.queue_counts ?? []) {
      const list = grouped.get(entry.queue) ?? [];
      list.push(entry);
      grouped.set(entry.queue, list);
    }
    return Array.from(grouped.entries()).sort((a, b) => a[0].localeCompare(b[0]));
  }, [summary?.queue_counts]);

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {t("Background Jobs")}
        </h1>
        <button
          id="refresh-jobs"
          type="button"
          className="btn btn-ghost btn-sm self-start md:self-auto"
          onClick={() => {
            setFlash({ kind: "info", text: t("Refreshed") });
            void refreshAll();
          }}
        >
          <Icon name="arrow-path" className="h-4 w-4" />
          {t("Refresh")}
        </button>
      </div>

      <FlashBanner flash={flash} />

      {jobsQuery.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {jobsQuery.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {summary && (
        <>
          {(queueGroups.length > 0 || summary.executing.length > 0) && (
            <section id="queue-stats" aria-labelledby="queue-stats-title" className="space-y-3">
              <h2 id="queue-stats-title" className="flex items-center gap-2 text-lg font-semibold">
                <Icon name="circle-stack" className="h-5 w-5 opacity-60" />
                {t("Queue Stats")}
              </h2>

              {summary.executing.length > 0 && (
                <div className="alert alert-info">
                  <Icon name="play" className="h-5 w-5" />
                  <div className="flex flex-wrap items-center gap-2 text-sm">
                    <span className="font-semibold">
                      {t("Executing")}: {summary.executing.length}
                    </span>
                    {summary.executing.map((ej) => (
                      <span key={ej.id} className="badge badge-sm badge-neutral">
                        #{ej.id} {shortWorkerName(ej.worker)}
                      </span>
                    ))}
                  </div>
                </div>
              )}

              {queueGroups.length > 0 && (
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
                  {queueGroups.map(([queueName, states]) => {
                    const totalPending = states.reduce((acc, s) => acc + s.count, 0);
                    const active = queueFilter === queueName;
                    return (
                      <button
                        key={queueName}
                        type="button"
                        aria-pressed={active}
                        onClick={() => setQueueFilter(active ? "" : queueName)}
                        className={`card text-left transition ${
                          active ? "bg-primary/10 ring-2 ring-primary" : "bg-base-100 hover:bg-base-200"
                        } shadow-sm`}
                      >
                        <div className="card-body p-4">
                          <div className="flex items-center justify-between">
                            <span className="font-semibold">{queueName}</span>
                            <span className="badge badge-sm badge-neutral">{totalPending}</span>
                          </div>
                          <div className="mt-2 flex flex-wrap gap-1.5">
                            {states.map((s) => (
                              <span
                                key={`${queueName}-${s.state}`}
                                className={`badge badge-xs ${stateBadgeClass(s.state)}`}
                              >
                                {stateLabel(t, s.state)}: {s.count}
                              </span>
                            ))}
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </section>
          )}

          {summary.workers.length > 0 && (
            <section id="worker-stats" aria-labelledby="worker-stats-title" className="space-y-3">
              <h2 id="worker-stats-title" className="flex items-center gap-2 text-lg font-semibold">
                <Icon name="cog-6-tooth" className="h-5 w-5 opacity-60" />
                {t("Workers")}
                <span className="badge badge-sm badge-ghost">{summary.workers.length}</span>
              </h2>
              <div className="overflow-x-auto rounded-lg bg-base-100 shadow-sm">
                <table className="table table-sm">
                  <thead>
                    <tr>
                      <th>{t("Job")}</th>
                      <th>{t("Total")}</th>
                      <th>{t.pt("job state", "completed")}</th>
                      <th>{t.pt("job state", "executing")}</th>
                      <th>{t.pt("job state", "retryable")}</th>
                      <th>{t.pt("job state", "discarded")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {summary.workers.map((w) => (
                      <tr key={w.worker}>
                        <td>
                          <div className="font-medium">{shortWorkerName(w.worker)}</div>
                          <div className="text-xs text-base-content/60">{w.worker}</div>
                        </td>
                        <td>{w.total}</td>
                        <td>{w.completed}</td>
                        <td>{w.executing}</td>
                        <td>{w.retryable}</td>
                        <td>{w.discarded}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          <section id="job-history-section" aria-labelledby="job-history-title" className="space-y-3">
            <h2 id="job-history-title" className="flex items-center gap-2 text-lg font-semibold">
              <Icon name="clock" className="h-5 w-5 opacity-60" />
              {t("Job History")}
              <span className="badge badge-sm badge-ghost">{summary.total}</span>
            </h2>

            <form id="jobs-filter-form" className="grid grid-cols-1 gap-4 md:grid-cols-3">
              <div>
                <label className="label" htmlFor="filter-job-worker">
                  <span className="label-text">{t("Filter by Job")}</span>
                </label>
                <select
                  id="filter-job-worker"
                  className="select select-bordered w-full"
                  value={workerFilter}
                  onChange={(e) => setWorkerFilter(e.target.value)}
                >
                  <option value="">{t("All Jobs")}</option>
                  {workerOptions.map((worker) => (
                    <option key={worker} value={worker}>
                      {shortWorkerName(worker)} ({worker})
                    </option>
                  ))}
                </select>
              </div>

              <div>
                <label className="label" htmlFor="filter-job-state">
                  <span className="label-text">{t("Filter by Status")}</span>
                </label>
                <select
                  id="filter-job-state"
                  className="select select-bordered w-full"
                  value={stateFilter}
                  onChange={(e) => setStateFilter(e.target.value)}
                >
                  <option value="">{t("All States")}</option>
                  {STATE_OPTIONS.map((st) => (
                    <option key={st} value={st}>
                      {filterStateLabel(t, st)}
                    </option>
                  ))}
                </select>
              </div>

              <div>
                <label className="label" htmlFor="filter-job-queue">
                  <span className="label-text">{t("Filter by Queue")}</span>
                </label>
                <select
                  id="filter-job-queue"
                  className="select select-bordered w-full"
                  value={queueFilter}
                  onChange={(e) => setQueueFilter(e.target.value)}
                >
                  <option value="">{t("All Queues")}</option>
                  {queueOptions.map((queue) => (
                    <option key={queue} value={queue}>
                      {queue}
                    </option>
                  ))}
                </select>
              </div>
            </form>

            {filteredItems.length === 0 ? (
              <div className="rounded-lg bg-base-200 p-8 text-center text-base-content/70">
                {t("No job history found")}
              </div>
            ) : (
              <div className="overflow-x-auto rounded-lg bg-base-100 shadow-sm">
                <table id="job-history" className="table table-sm">
                  <thead>
                    <tr>
                      <th>{t("Job")}</th>
                      <th>{t("Queue")}</th>
                      <th>{t("Attempted At")}</th>
                      <th>{t("Completed At")}</th>
                      <th>{t("Duration")}</th>
                      <th>{t("State")}</th>
                      <th>{t("Attempt")}</th>
                      <th className="text-right">{t("Actions")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredItems.map((job) => (
                      <tr key={job.id} id={`job-${job.id}`}>
                        <td>
                          <div className="font-medium">{shortWorkerName(job.worker)}</div>
                          <div className="text-xs text-base-content/60">{job.worker}</div>
                        </td>
                        <td>
                          <span className="badge badge-ghost badge-sm">{job.queue}</span>
                        </td>
                        <td className="text-xs">{formatDateTime(job.attempted_at)}</td>
                        <td className="text-xs">{formatDateTime(job.completed_at)}</td>
                        <td className="text-xs">{formatDuration(t, job.attempted_at, job.completed_at)}</td>
                        <td>
                          <span className={`badge badge-sm ${stateBadgeClass(job.state)}`}>
                            {stateLabel(t, job.state)}
                          </span>
                        </td>
                        <td className="text-sm">
                          {job.attempt} / {job.max_attempts}
                        </td>
                        <td className="text-right">
                          <div className="join">
                            <button
                              id={`job-details-${job.id}`}
                              type="button"
                              className="btn btn-ghost btn-xs join-item"
                              title={t("Details")}
                              aria-label={t("Details")}
                              onClick={() => setSelectedJob(job)}
                            >
                              <Icon name="eye" className="h-4 w-4" />
                            </button>
                            {RETRYABLE_STATES.has(job.state) && (
                              <button
                                id={`retry-job-${job.id}`}
                                type="button"
                                className="btn btn-ghost btn-xs text-info join-item"
                                title={t("Retry")}
                                aria-label={t("Retry")}
                                disabled={jobAction.isPending}
                                onClick={() => jobAction.mutate({ id: job.id, action: "retry" })}
                              >
                                {t("Retry")}
                              </button>
                            )}
                            {CANCELLABLE_STATES.has(job.state) && (
                              <button
                                id={`cancel-job-${job.id}`}
                                type="button"
                                className="btn btn-ghost btn-xs text-warning join-item"
                                title={t("Cancel")}
                                aria-label={t("Cancel")}
                                disabled={jobAction.isPending}
                                onClick={() => jobAction.mutate({ id: job.id, action: "cancel" })}
                              >
                                {t("Cancel")}
                              </button>
                            )}
                            {DISCARDABLE_STATES.has(job.state) && (
                              <button
                                id={`discard-job-${job.id}`}
                                type="button"
                                className="btn btn-ghost btn-xs text-error join-item"
                                title={t("Discard")}
                                aria-label={t("Discard")}
                                disabled={jobAction.isPending}
                                onClick={() => jobAction.mutate({ id: job.id, action: "discard" })}
                              >
                                {t("Discard")}
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {jobsQuery.hasNextPage && (
              <div className="flex justify-center">
                <button
                  type="button"
                  className="btn btn-outline btn-sm"
                  disabled={jobsQuery.isFetchingNextPage}
                  onClick={() => void jobsQuery.fetchNextPage()}
                >
                  {t("Load More")}
                </button>
              </div>
            )}
          </section>
        </>
      )}

      {selectedJob && (
        <JobDetailsModal
          initialJob={selectedJob}
          busy={jobAction.isPending}
          onClose={() => setSelectedJob(null)}
          onAction={(action) => jobAction.mutate({ id: selectedJob.id, action })}
        />
      )}
    </div>
  );
}

function JobDetailsModal({
  initialJob,
  busy,
  onClose,
  onAction,
}: {
  initialJob: JobView;
  busy: boolean;
  onClose: () => void;
  onAction: (action: "retry" | "cancel" | "discard") => void;
}) {
  const t = useT();
  const fresh = useQuery({
    queryKey: ["system", "jobs", "detail", initialJob.id] as const,
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/system/jobs/{id}", {
        params: { path: { id: initialJob.id } },
      });
      check(response.ok, error);
      return data;
    },
    retry: false,
  });
  const job = fresh.data ?? initialJob;

  return (
    <Modal id="job-details-modal" title={t("Job Details")} subtitle={job.worker} onClose={onClose}>
      <div className="space-y-4">
        <div className="grid grid-cols-2 gap-4">
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("State")}</div>
            <span className={`badge ${stateBadgeClass(job.state)}`}>{stateLabel(t, job.state)}</span>
          </div>
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Attempt")}</div>
            <div>
              {job.attempt} / {job.max_attempts}
            </div>
          </div>
        </div>

        <div className="grid grid-cols-2 gap-4">
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Queue")}</div>
            <div>{job.queue}</div>
          </div>
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Priority")}</div>
            <div>{job.priority}</div>
          </div>
        </div>

        <div className="grid grid-cols-2 gap-4">
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Scheduled At")}</div>
            <div className="text-sm">{formatDateTime(job.scheduled_at)}</div>
          </div>
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Attempted At")}</div>
            <div className="text-sm">{formatDateTime(job.attempted_at)}</div>
          </div>
        </div>

        <div className="grid grid-cols-2 gap-4">
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Completed At")}</div>
            <div className="text-sm">{formatDateTime(job.completed_at)}</div>
          </div>
          <div>
            <div className="text-sm font-semibold text-base-content/60">{t("Duration")}</div>
            <div className="text-sm">{formatDuration(t, job.attempted_at, job.completed_at)}</div>
          </div>
        </div>

        <div>
          <div className="text-sm font-semibold text-base-content/60">{t("Arguments")}</div>
          <pre className="mt-1 max-h-48 overflow-auto rounded bg-base-300 p-3 text-xs">
            {JSON.stringify(job.args, null, 2)}
          </pre>
        </div>

        {job.errors.length > 0 && (
          <div>
            <div className="mb-2 text-sm font-semibold text-base-content/60">{t("Errors")}</div>
            <div className="space-y-2">
              {job.errors.map((err, idx) => (
                <div key={idx} className="alert alert-error block text-xs">
                  <div className="font-semibold">
                    {t("Attempt")} {err.attempt} · {formatDateTime(err.at)}
                  </div>
                  <pre className="mt-1 whitespace-pre-wrap break-all">{err.error}</pre>
                </div>
              ))}
            </div>
          </div>
        )}

        <div className="modal-action flex-wrap">
          {RETRYABLE_STATES.has(job.state) && (
            <button type="button" className="btn btn-info btn-sm" disabled={busy} onClick={() => onAction("retry")}>
              {t("Retry")}
            </button>
          )}
          {CANCELLABLE_STATES.has(job.state) && (
            <button type="button" className="btn btn-warning btn-sm" disabled={busy} onClick={() => onAction("cancel")}>
              {t("Cancel")}
            </button>
          )}
          {DISCARDABLE_STATES.has(job.state) && (
            <button type="button" className="btn btn-error btn-sm" disabled={busy} onClick={() => onAction("discard")}>
              {t("Discard")}
            </button>
          )}
          <button type="button" className="btn" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
