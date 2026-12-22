import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import {
  formatDisplay,
  formatFull,
  fromNow,
  type TimeDisplay,
  useTimeDisplay,
} from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { check, type Flash, FlashBanner } from "../accounts/adminUi";
import { AdminPage } from "./admin/AdminPage";
import { Hero } from "./admin/Hero";
import { AdminModal, AdminSection, AppLink, RowAction, RowActions } from "./admin/kit";

type JobListResponse = components["schemas"]["JobListResponse"];
type JobView = components["schemas"]["AdminJobView"];
type ScheduledJob = components["schemas"]["ScheduledJobView"];
type T = ReturnType<typeof useT>;

/** `@history_per_page`. */
const PAGE_SIZE = 20;

const scheduleKey = ["system", "jobs", "schedule"] as const;
const historyKey = (worker: string, state: string) =>
  ["system", "jobs", "history", worker, state] as const;

registerEventInvalidations("jobs.started", [["system", "jobs"]]);
registerEventInvalidations("jobs.finished", [["system", "jobs"]]);

/** The statuses the history filter offers; `failed` is not an Oban state, so it lists nothing, as in Elixir. */
const FILTER_STATES = ["completed", "failed", "discarded", "retryable", "executing"] as const;
const CANCELLABLE_STATES = new Set(["available", "scheduled", "retryable", "executing"]);

/** `state_badge_class/1`. */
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

/** `state_label/1`: one pgettext clause per known state, the raw state otherwise. */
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
    case "failed":
      return t.pt("job state filter", "Failed");
    case "discarded":
      return t.pt("job state filter", "Discarded");
    case "retryable":
      return t.pt("job state filter", "Retryable");
    default:
      return t.pt("job state filter", "Executing");
  }
}

/** `format_job_duration_ms/1`. */
function durationMs(t: T, ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) {
    return t("N/A");
  }
  const round1 = (n: number) => (Math.round(n * 10) / 10).toFixed(1);
  if (ms >= 60_000) {
    return `${round1(ms / 60_000)}m`;
  }
  if (ms >= 1_000) {
    return `${round1(ms / 1_000)}s`;
  }
  return `${ms}ms`;
}

/** `format_job_duration/2`. */
function jobDuration(
  t: T,
  attemptedAt: string | null | undefined,
  completedAt: string | null | undefined,
): string {
  if (!attemptedAt || !completedAt) {
    return t("N/A");
  }
  return durationMs(t, new Date(completedAt).getTime() - new Date(attemptedAt).getTime());
}

/** `cron_job_slug/1`. */
const cronSlug = (worker: string) => worker.toLowerCase().replace(/[^a-z0-9]+/g, "-");

const shortWorker = (worker: string) => worker.split(".").pop() || worker;

/** `local_time/1`: a `<time>` with the instant in `datetime` and the full stamp in `title`. */
function LocalTime({
  at,
  display,
  full = false,
}: {
  at: string | null | undefined;
  display: TimeDisplay;
  full?: boolean;
}) {
  if (!at) {
    return <span>—</span>;
  }
  return (
    <time
      dateTime={new Date(at).toISOString().replace(/\.\d{3}Z$/, "Z")}
      title={formatFull(at, display)}
    >
      {full ? formatFull(at, display) : formatDisplay(at, "datetime", display)}
    </time>
  );
}

/** One `admin_table/1` cell column; the first is the card title below `sm`. */
type Column<R> = { label: string; render: (row: R) => ReactNode };

/** `admin_table/1`: a table from `sm` up, a stack of label/value cards below. */
function AdminTable<R>({
  id,
  rows,
  rowId,
  rowKey = rowId,
  columns,
  actions,
  empty,
}: {
  id: string;
  rows: readonly R[];
  rowId: (row: R) => string;
  /** The React key, for rows whose id is not unique (a worker scheduled twice). */
  rowKey?: (row: R) => string;
  columns: readonly Column<R>[];
  actions?: (row: R) => ReactNode;
  empty: string;
}) {
  const t = useT();
  if (rows.length === 0) {
    return (
      <div id={`${id}-empty`} className="alert alert-info">
        <Hero name="information-circle" className="w-5 h-5" />
        <span>{empty}</span>
      </div>
    );
  }
  const cell =
    "max-sm:flex max-sm:items-start max-sm:justify-between max-sm:gap-3 max-sm:px-0 max-sm:py-1 max-sm:text-right " +
    "max-sm:before:content-[attr(data-label)] max-sm:before:shrink-0 max-sm:before:text-left max-sm:before:text-base-content/60 " +
    "max-sm:first:block max-sm:first:text-left max-sm:first:before:hidden";
  return (
    <div id={id} className="sm:overflow-x-auto rounded-box border border-base-300 bg-base-100">
      <table className="table table-zebra max-sm:block">
        <thead className="max-sm:hidden">
          <tr>
            {columns.map((col) => (
              <th key={col.label}>{col.label}</th>
            ))}
            {actions && (
              <th>
                <span className="sr-only">{t("Actions")}</span>
              </th>
            )}
          </tr>
        </thead>
        <tbody className="max-sm:block">
          {rows.map((row) => (
            <tr key={rowKey(row)} id={rowId(row)} className="max-sm:block max-sm:px-3 max-sm:py-2">
              {columns.map((col) => (
                <td key={col.label} data-label={col.label} className={cell}>
                  <div className="min-w-0 break-words">{col.render(row)}</div>
                </td>
              ))}
              {actions && (
                <td className="text-right max-sm:flex max-sm:justify-end max-sm:px-0 max-sm:py-1">
                  <RowActions>{actions(row)}</RowActions>
                </td>
              )}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function StateBadge({ state, size = "badge-sm" }: { state: string; size?: string }) {
  const t = useT();
  return <span className={`badge ${size} ${stateBadgeClass(state)}`}>{stateLabel(t, state)}</span>;
}

function DetailField({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <div className="text-sm font-semibold text-base-content/60">{label}</div>
      {children}
    </div>
  );
}

/** `job_details_modal/1`. */
function JobDetailsModal({
  job,
  display,
  onClose,
}: {
  job: JobView;
  display: TimeDisplay;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <AdminModal
      id="job-details-modal"
      icon="document-magnifying-glass"
      title={t("Job Details")}
      subtitle={job.worker}
      size="lg"
      onClose={onClose}
      actions={
        <button type="button" className="btn" onClick={onClose}>
          {t("Close")}
        </button>
      }
    >
      <div className="space-y-4">
        <div className="grid grid-cols-2 gap-4">
          <DetailField label={t("State")}>
            <StateBadge state={job.state} size="" />
          </DetailField>
          <DetailField label={t("Attempt")}>
            <div>
              {job.attempt} / {job.max_attempts}
            </div>
          </DetailField>
        </div>
        <div className="grid grid-cols-2 gap-4">
          <DetailField label={t("Scheduled At")}>
            <div>
              <LocalTime at={job.scheduled_at} display={display} full />
            </div>
          </DetailField>
          <DetailField label={t("Attempted At")}>
            <div>
              <LocalTime at={job.attempted_at} display={display} full />
            </div>
          </DetailField>
        </div>
        <div className="grid grid-cols-2 gap-4">
          <DetailField label={t("Completed At")}>
            <div>
              <LocalTime at={job.completed_at} display={display} full />
            </div>
          </DetailField>
          <DetailField label={t("Duration")}>
            <div>{jobDuration(t, job.attempted_at, job.completed_at)}</div>
          </DetailField>
        </div>
        <DetailField label={t("Arguments")}>
          <pre className="bg-base-300 p-3 rounded text-xs sm:overflow-x-auto max-sm:whitespace-pre-wrap max-sm:break-all">
            {JSON.stringify(job.args, null, 2)}
          </pre>
        </DetailField>
        {job.errors.length > 0 && (
          <div>
            <div className="text-sm font-semibold text-base-content/60 mb-2">{t("Errors")}</div>
            {job.errors.map((error) => (
              <div key={`${error.attempt}-${error.at}`} className="alert alert-error mb-2">
                <pre className="text-xs sm:overflow-x-auto whitespace-pre-wrap max-sm:break-all">
                  {JSON.stringify(error, null, 2)}
                </pre>
              </div>
            ))}
          </div>
        )}
      </div>
    </AdminModal>
  );
}

/** `trigger_job_modal/1`. */
function TriggerJobModal({
  worker,
  pending,
  onTrigger,
  onClose,
}: {
  worker: string;
  pending: boolean;
  onTrigger: () => void;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <AdminModal
      id="trigger-job-modal"
      icon="play"
      title={t("Trigger Job")}
      subtitle={t("Run it now, outside its schedule")}
      onClose={onClose}
      actions={
        <>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="button" className="btn btn-primary" disabled={pending} onClick={onTrigger}>
            {t("Trigger Now")}
          </button>
        </>
      }
    >
      <div className="bg-base-300 p-3 rounded text-sm font-semibold">
        {t("Job: %{name}", { name: worker })}
      </div>
    </AdminModal>
  );
}

/** `/admin/jobs` (`JobsLive.Index`): the scheduled jobs and their execution history. */
export function AdminJobsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const display = useTimeDisplay();
  const [workerFilter, setWorkerFilter] = useState("");
  const [stateFilter, setStateFilter] = useState("");
  const [flash, setFlash] = useState<Flash | null>(null);
  const [selectedJob, setSelectedJob] = useState<JobView | null>(null);
  const [triggerWorker, setTriggerWorker] = useState<string | null>(null);

  useEffect(() => {
    document.title = `${t("Background Jobs")} · Mydia`;
  }, [t]);

  const schedule = useQuery({
    queryKey: scheduleKey,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/jobs/schedule");
      if (error || !data) {
        throw new Error("could not load the scheduled jobs", { cause: error });
      }
      return data.items;
    },
  });

  const history = useInfiniteQuery({
    queryKey: historyKey(workerFilter, stateFilter),
    initialPageParam: 0,
    queryFn: async ({ pageParam }): Promise<Pick<JobListResponse, "items" | "has_more">> => {
      // No job has the state "failed" (Elixir's filter offers it anyway), so it lists nothing.
      if (stateFilter === "failed") {
        return { items: [], has_more: false };
      }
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
      if (!data) {
        throw new Error("could not load background jobs");
      }
      return data;
    },
    getNextPageParam: (last, all) =>
      last.has_more ? all.reduce((n, page) => n + page.items.length, 0) : undefined,
  });

  const refreshAll = () => queryClient.invalidateQueries({ queryKey: ["system", "jobs"] });

  const cancel = useMutation({
    mutationFn: async (id: number) => {
      const { error, response } = await api.POST("/api/v1/system/jobs/{id}/cancel", {
        params: { path: { id } },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Job cancelled") });
      void refreshAll();
    },
    onError: () => setFlash({ kind: "error", text: t("An error occurred") }),
  });

  const trigger = useMutation({
    mutationFn: async (worker: string) => {
      const { error, response } = await api.POST("/api/v1/system/jobs/trigger", {
        body: { worker },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      setTriggerWorker(null);
      setFlash({ kind: "info", text: t("Job triggered successfully and added to queue") });
      void refreshAll();
    },
    onError: () => {
      setTriggerWorker(null);
      setFlash({ kind: "error", text: t("Failed to trigger job") });
    },
  });

  const refresh = async () => {
    await refreshAll();
    setFlash({ kind: "info", text: t("Refreshed") });
  };

  const cronJobs: readonly ScheduledJob[] = schedule.data ?? [];
  const items = history.data?.pages.flatMap((page) => page.items) ?? [];
  const now = Date.now();

  return (
    <AdminPage
      page="jobs"
      actions={
        <button
          id="refresh-jobs"
          type="button"
          className="btn btn-sm btn-ghost"
          onClick={() => void refresh()}
        >
          <Hero name="arrow-path" className="w-4 h-4" /> {t("Refresh")}
        </button>
      }
    >
      <FlashBanner flash={flash} />
      {(schedule.isError || history.isError) && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      <AdminSection
        id="scheduled-jobs"
        title={t("Scheduled Jobs")}
        icon="clock"
        count={cronJobs.length}
      >
        <AdminTable
          id="cron-jobs"
          rows={cronJobs}
          rowId={(job) => `cron-job-${cronSlug(job.worker)}`}
          rowKey={(job) => `${job.worker} ${job.schedule}`}
          empty={t("No scheduled jobs configured.")}
          columns={[
            {
              label: t("Job"),
              render: (job) => (
                <>
                  <div className="font-medium">{job.worker_name}</div>
                  <div className="text-xs text-base-content/60">{job.worker}</div>
                </>
              ),
            },
            {
              label: t("Schedule"),
              render: (job) => (
                <code className="text-xs bg-base-300 px-2 py-1 rounded">{job.schedule}</code>
              ),
            },
            {
              label: t("Last Run"),
              render: (job) =>
                job.latest_job?.attempted_at ? (
                  <>
                    <div>{fromNow(t, job.latest_job.attempted_at, now)}</div>
                    <div className="text-xs text-base-content/60">
                      <LocalTime at={job.latest_job.attempted_at} display={display} />
                    </div>
                  </>
                ) : (
                  <span className="text-base-content/50">{t("Never")}</span>
                ),
            },
            {
              label: t("Next Run"),
              render: (job) =>
                job.next_run ? (
                  <>
                    <div>{fromNow(t, job.next_run, now)}</div>
                    <div className="text-xs text-base-content/60">
                      <LocalTime at={job.next_run} display={display} />
                    </div>
                  </>
                ) : (
                  <span className="text-base-content/50">{t("N/A")}</span>
                ),
            },
            {
              label: t.pt("list column", "Status"),
              render: (job) => (
                <StateBadge state={job.latest_job ? job.latest_job.state : "pending"} />
              ),
            },
            {
              label: t("Stats"),
              render: (job) => (
                <div className="text-sm">
                  <div>{t("Success: %{rate}%", { rate: job.stats.success_rate.toFixed(1) })}</div>
                  <div className="text-xs text-base-content/60">
                    {t("%{completed} / %{total} runs", {
                      completed: job.stats.completed_count,
                      total: job.stats.total_executions,
                    })}
                  </div>
                  <div className="text-xs text-base-content/60">
                    {t("Avg: %{duration}", { duration: durationMs(t, job.stats.avg_duration_ms) })}
                  </div>
                </div>
              ),
            },
          ]}
          actions={(job) => (
            <>
              <RowAction
                id={`trigger-${cronSlug(job.worker)}`}
                icon="play"
                title={t("Trigger now")}
                onClick={() => setTriggerWorker(job.worker)}
              />
              {job.view_path && (
                <AppLink
                  id={`view-${cronSlug(job.worker)}`}
                  to={job.view_path}
                  className="btn btn-sm btn-ghost join-item"
                  title={t("View")}
                  aria-label={t("View")}
                >
                  <Hero name="arrow-top-right-on-square" className="w-4 h-4" />
                </AppLink>
              )}
            </>
          )}
        />
      </AdminSection>

      <AdminSection id="job-history-section" title={t("Job History")} icon="queue-list">
        <form
          id="jobs-filter-form"
          className="grid grid-cols-1 md:grid-cols-2 gap-4"
          onSubmit={(e) => e.preventDefault()}
        >
          <div>
            <label className="label" htmlFor="jobs-filter-worker">
              <span className="label-text">{t("Filter by Job")}</span>
            </label>
            <select
              id="jobs-filter-worker"
              name="worker"
              className="select select-bordered w-full"
              value={workerFilter}
              onChange={(e) => setWorkerFilter(e.target.value)}
            >
              <option value="">{t("All Jobs")}</option>
              {cronJobs.map((job) => (
                <option key={`${job.worker} ${job.schedule}`} value={job.worker}>
                  {job.worker_name}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className="label" htmlFor="jobs-filter-state">
              <span className="label-text">{t("Filter by Status")}</span>
            </label>
            <select
              id="jobs-filter-state"
              name="state"
              className="select select-bordered w-full"
              value={stateFilter}
              onChange={(e) => setStateFilter(e.target.value)}
            >
              <option value="">{t("All States")}</option>
              {FILTER_STATES.map((state) => (
                <option key={state} value={state}>
                  {filterStateLabel(t, state)}
                </option>
              ))}
            </select>
          </div>
        </form>
        <AdminTable
          id="job-history"
          rows={items}
          rowId={(job) => `job-${job.id}`}
          empty={t("No job history found")}
          columns={[
            {
              label: t("Job"),
              render: (job) => (
                <>
                  <div className="font-medium">{shortWorker(job.worker)}</div>
                  <div className="text-xs text-base-content/60">{job.worker}</div>
                </>
              ),
            },
            {
              label: t("Attempted At"),
              render: (job) => (
                <>
                  <div>{fromNow(t, job.attempted_at, now)}</div>
                  <div className="text-xs text-base-content/60">
                    <LocalTime at={job.attempted_at} display={display} />
                  </div>
                </>
              ),
            },
            {
              label: t("Completed At"),
              render: (job) =>
                job.completed_at ? (
                  <>
                    <div>{fromNow(t, job.completed_at, now)}</div>
                    <div className="text-xs text-base-content/60">
                      <LocalTime at={job.completed_at} display={display} />
                    </div>
                  </>
                ) : (
                  <span className="text-base-content/50">-</span>
                ),
            },
            {
              label: t("Duration"),
              render: (job) => jobDuration(t, job.attempted_at, job.completed_at),
            },
            { label: t("State"), render: (job) => <StateBadge state={job.state} /> },
            {
              label: t("Attempt"),
              render: (job) => (
                <span className="text-sm">
                  {job.attempt} / {job.max_attempts}
                </span>
              ),
            },
          ]}
          actions={(job) => (
            <>
              <RowAction
                id={`job-details-${job.id}`}
                icon="eye"
                title={t("Details")}
                onClick={() => setSelectedJob(job)}
              />
              {CANCELLABLE_STATES.has(job.state) && (
                <RowAction
                  id={`cancel-job-${job.id}`}
                  icon="x-mark"
                  title={t("Cancel job")}
                  destructive
                  onClick={() => {
                    if (window.confirm(t("Cancel this job?"))) {
                      cancel.mutate(job.id);
                    }
                  }}
                />
              )}
            </>
          )}
        />
        {history.hasNextPage && items.length > 0 && (
          <div className="flex justify-center">
            <button
              type="button"
              className="btn btn-outline btn-sm"
              disabled={history.isFetchingNextPage}
              onClick={() => void history.fetchNextPage()}
            >
              {t("Load More")}
            </button>
          </div>
        )}
      </AdminSection>

      {selectedJob && (
        <JobDetailsModal job={selectedJob} display={display} onClose={() => setSelectedJob(null)} />
      )}
      {triggerWorker && (
        <TriggerJobModal
          worker={triggerWorker}
          pending={trigger.isPending}
          onTrigger={() => trigger.mutate(triggerWorker)}
          onClose={() => setTriggerWorker(null)}
        />
      )}
    </AdminPage>
  );
}
