import { queryOptions, useQuery } from "@tanstack/react-query";
import { api } from "../api/client";
import type { components } from "../api/schema";
import { atLeast, canEditMedia, type Role } from "./auth";
import { registerEventInvalidations, registerReconnectInvalidations } from "./events";

/**
 * What Elixir's `:load_navigation_data` hook assigns for the layout, read
 * from the slices' own endpoints: library totals, the active-download,
 * import-review and pending-request badges, running jobs, and the feature
 * switches the sidebar depends on. Every query sits under the `nav` key, so
 * the shell refreshes them all on navigation, as each LiveView mount does.
 */
export type ShellFlags = components["schemas"]["ShellFlags"];
export type ExecutingJob = components["schemas"]["ExecutingJobView"];

/** The process-wide switches; all on until the server answers (its defaults). */
export const shellFlagsQuery = queryOptions({
  queryKey: ["nav", "flags"],
  queryFn: async (): Promise<ShellFlags> => {
    const { data, error } = await api.GET("/api/v1/shell/flags");
    if (error || !data) {
      throw new Error("could not load shell flags", { cause: error });
    }
    return data;
  },
  staleTime: 5 * 60_000,
});

const DEFAULT_FLAGS: ShellFlags = {
  player_enabled: true,
  import_lists_enabled: true,
  feedback_enabled: true,
};

// "Show Send feedback button" is a setting, and `settings.config_reloaded` reaches admins only.
registerEventInvalidations("shell.flags_changed", [shellFlagsQuery.queryKey]);
registerReconnectInvalidations([shellFlagsQuery.queryKey]);

export function useShellFlags(): ShellFlags {
  return useQuery(shellFlagsQuery).data ?? DEFAULT_FLAGS;
}

/** Library totals beside Movies and TV Shows. */
export const libraryCountsQuery = queryOptions({
  queryKey: ["library", "counts"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/library/counts");
    if (error || !data) {
      throw new Error("could not load library counts", { cause: error });
    }
    return data;
  },
  staleTime: 30_000,
});

/** `Downloads.count_active_downloads/0`: the active filter's length. */
const activeDownloadsQuery = queryOptions({
  queryKey: ["nav", "downloads-active"],
  queryFn: async (): Promise<number> => {
    const { data, error } = await api.GET("/api/v1/downloads/", {
      params: { query: { filter: "active" } },
    });
    if (error || !data) {
      throw new Error("could not load active downloads", { cause: error });
    }
    return data.data.length;
  },
});

/** `ImportCandidates.count_pending/0`: pending candidate groups. */
const pendingImportsQuery = queryOptions({
  queryKey: ["nav", "import-pending"],
  queryFn: async (): Promise<number> => {
    const { data, error } = await api.GET("/api/v1/library/import/pending");
    if (error || !data) {
      throw new Error("could not load pending imports", { cause: error });
    }
    return data.pending;
  },
});

/** `MediaRequests.count_pending_requests/0`, for admins. */
const pendingRequestsQuery = queryOptions({
  queryKey: ["nav", "requests-pending"],
  queryFn: async (): Promise<number> => {
    const { data, error } = await api.GET("/api/v1/requests/stats");
    if (error || !data) {
      throw new Error("could not load request stats", { cause: error });
    }
    return data.pending;
  },
});

/**
 * The executing jobs, for admins. As `Jobs.StatusTracker`, a job shows only
 * once it has run for `JOB_SHOW_AFTER_MS` (see `visibleJobs`).
 * SIMPLIFIED(shell): the tracker also keeps the line up for at least 3 s once
 * shown, so a burst of short jobs does not flicker; this drops a job as soon
 * as it finishes. A full port needs the tracker's hold in the system slice.
 */
const executingJobsQuery = queryOptions({
  queryKey: ["nav", "jobs-executing"],
  queryFn: async (): Promise<ExecutingJob[]> => {
    const { data, error } = await api.GET("/api/v1/system/jobs/executing");
    if (error || !data) {
      throw new Error("could not load jobs", { cause: error });
    }
    return data;
  },
});

registerEventInvalidations("jobs.started", [executingJobsQuery.queryKey]);
registerEventInvalidations("jobs.finished", [executingJobsQuery.queryKey]);

export type NavCounts = {
  movies?: number;
  tv?: number;
  downloads: number;
  imports: number;
  requests: number;
  jobs: ExecutingJob[];
};

/** Every count the sidebar shows for a user of `role`. */
export function useNavCounts(role: Role | undefined): NavCounts {
  const editor = canEditMedia(role);
  const admin = atLeast(role, "admin");
  const counts = useQuery(libraryCountsQuery);
  const downloads = useQuery({ ...activeDownloadsQuery, enabled: editor });
  const imports = useQuery({ ...pendingImportsQuery, enabled: editor });
  const requests = useQuery({ ...pendingRequestsQuery, enabled: admin });
  const jobs = useQuery({ ...executingJobsQuery, enabled: admin });
  return {
    movies: counts.data?.movies,
    tv: counts.data?.tv_shows,
    downloads: (editor && downloads.data) || 0,
    imports: (editor && imports.data) || 0,
    requests: (admin && requests.data) || 0,
    jobs: (admin && jobs.data) || [],
  };
}

/** The enabled plugin pages (`Plugins.list_pages/0`), for the sidebar links. */
export const pluginPagesQuery = queryOptions({
  queryKey: ["plugins", "pages"],
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/plugins/pages");
    if (!response.ok || error || !data) {
      throw new Error("could not load plugin pages", { cause: error });
    }
    return data;
  },
  staleTime: 30_000,
});

/** `Jobs.StatusTracker`'s `@show_after_ms`. */
export const JOB_SHOW_AFTER_MS = 2_000;

/** The jobs running for at least `JOB_SHOW_AFTER_MS` at `now`. */
export function visibleJobs(jobs: ExecutingJob[], now: number): ExecutingJob[] {
  return jobs.filter((job) => {
    const started = job.attempted_at ? Date.parse(job.attempted_at) : Number.NaN;
    return Number.isNaN(started) || now - started >= JOB_SHOW_AFTER_MS;
  });
}

/**
 * `Jobs.worker_display_name_from_string/1`: the module's last segment,
 * underscored, spaced and capitalized (`Mydia.Jobs.LibraryScanner` reads
 * "Library scanner").
 */
export function workerName(worker: string): string {
  const last = worker.split(".").pop() ?? worker;
  const snake = last
    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1_$2")
    .replace(/([a-z\d])([A-Z])/g, "$1_$2")
    .toLowerCase();
  const spaced = snake.replace(/_/g, " ");
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}
