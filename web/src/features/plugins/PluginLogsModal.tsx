import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useEventPayload } from "../../app/events";
import { formatDisplay, formatFull, useTimeDisplay } from "../../app/timeDisplay";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import {
  listLogs,
  listRequests,
  type PluginConfig,
  type PluginLog,
  pluginsKeys,
  testInvoke,
} from "./api";
import {
  asMap,
  asStringList,
  logLevelLabel,
  logRowClass,
  logVisible,
  requestOutcomeClass,
  requestPath,
  requestRowClass,
  requestSize,
  sourceTag,
} from "./presentation";

const LEVELS = ["debug", "info", "warn", "error"] as const;

export function PluginLogsModal({
  plugin,
  onClose,
  onFlash,
}: {
  plugin: PluginConfig;
  onClose: () => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<"activity" | "network" | "test">("activity");
  const [level, setLevel] = useState("debug");
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQuery(query), 300);
    return () => clearTimeout(timer);
  }, [query]);

  const logs = useQuery({
    queryKey: pluginsKeys.logs(plugin.slug, level, debouncedQuery),
    queryFn: () => listLogs(plugin.slug, level, debouncedQuery, 200),
  });

  const requests = useQuery({
    queryKey: pluginsKeys.requests(plugin.slug),
    queryFn: () => listRequests(plugin.slug),
  });

  // The live tail: a new line or request goes on top.
  useEventPayload("plugins.log_added", (payload) => {
    const log = (payload as { log?: PluginLog } | null)?.log;
    if (log?.slug === plugin.slug && logVisible(log, level, debouncedQuery)) {
      queryClient.setQueryData<PluginLog[]>(
        pluginsKeys.logs(plugin.slug, level, debouncedQuery),
        (rows) => rows && [log, ...rows.filter((row) => row.id !== log.id)],
      );
    }
  });
  useEventPayload("activity.created", (payload) => {
    const event = (payload as { event?: { type: string; actor_id?: string | null } } | null)?.event;
    if (event?.type === "plugin.http_request" && event.actor_id === plugin.slug) {
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.requests(plugin.slug) });
    }
  });

  const testMutation = useMutation({
    mutationFn: (event: string) => testInvoke(plugin.slug, event),
    onSuccess: (_result, event) => {
      onFlash({
        kind: "info",
        text: t("Test %{event} dispatched to %{slug}.", { event, slug: plugin.slug }),
      });
    },
    onError: (err) => {
      const message = err instanceof ApiFailure ? err.message : "";
      if (message.includes("no enabled instance") || message.includes("no instance to test")) {
        onFlash({
          kind: "error",
          text: t("%{slug} has no enabled instance to test.", { slug: plugin.slug }),
        });
      } else {
        onFlash({
          kind: "error",
          text: t("%{slug} is not running — enable it first.", { slug: plugin.slug }),
        });
      }
    },
  });

  const testEvents = asStringList(asMap(plugin.granted_capabilities)["events:subscribe"]);
  const rows = logs.data ?? [];
  const requestRows = requests.data ?? [];

  return (
    <Modal
      id="plugin-logs-modal"
      icon="hero-document-text"
      size="lg"
      title={t("%{name} logs", { name: plugin.name })}
      onClose={onClose}
    >
      <div role="tablist" className="tabs tabs-lift">
        <button
          type="button"
          role="tab"
          id="logs-tab-activity"
          aria-selected={tab === "activity"}
          className={`tab ${tab === "activity" ? "tab-active" : ""}`}
          onClick={() => setTab("activity")}
        >
          {t("Activity")}
        </button>
        <button
          type="button"
          role="tab"
          id="logs-tab-network"
          aria-selected={tab === "network"}
          className={`tab ${tab === "network" ? "tab-active" : ""}`}
          onClick={() => setTab("network")}
        >
          {t("Network")}
        </button>
        <button
          type="button"
          role="tab"
          id="logs-tab-test"
          aria-selected={tab === "test"}
          className={`tab ${tab === "test" ? "tab-active" : ""}`}
          onClick={() => setTab("test")}
        >
          {t("Test")}
        </button>
      </div>

      {tab === "activity" && (
        <div role="tabpanel" className="mt-4 rounded-box border border-base-300 bg-base-100 p-4">
          <div id="log-filter-form" className="mb-2 flex items-center gap-2">
            <h4 className="mr-auto font-semibold">{t("Activity log")}</h4>
            <input
              id="log-search"
              type="search"
              name="query"
              className="input input-bordered input-xs w-40"
              placeholder={t("Search messages…")}
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
            <select
              id="log-level-filter"
              name="level"
              className="select select-bordered select-xs"
              value={level}
              onChange={(event) => setLevel(event.target.value)}
            >
              {LEVELS.map((option) => (
                <option key={option} value={option}>
                  {logLevelLabel(option)}
                </option>
              ))}
            </select>
          </div>
          <div
            id="plugin-logs"
            className="space-y-1 rounded bg-base-200 p-2 font-mono text-xs sm:max-h-[28rem] sm:overflow-y-auto"
          >
            {logs.isSuccess && rows.length === 0 && (
              <p id="plugin-logs-empty" className="text-base-content/60">
                {t("No activity yet — add media or use Run test to confirm it works.")}
              </p>
            )}
            {rows.map((log) => (
              <div key={log.id} className={`flex items-baseline gap-2 ${logRowClass(log.level)}`}>
                <span
                  className="shrink-0 tabular-nums opacity-40"
                  title={formatFull(log.inserted_at, display)}
                >
                  {formatDisplay(log.inserted_at, "time_seconds", display)}
                </span>
                <span className="w-5 shrink-0 opacity-50" title={log.source}>
                  {sourceTag(log.source)}
                </span>
                <span className="flex-1 break-all">{log.message}</span>
                {log.test_run && (
                  <span className="badge badge-warning badge-xs shrink-0">{t("test")}</span>
                )}
              </div>
            ))}
          </div>
        </div>
      )}

      {tab === "network" && (
        <div role="tabpanel" className="mt-4 rounded-box border border-base-300 bg-base-100 p-4">
          <h4 className="mb-2 font-semibold">{t("Network requests")}</h4>
          <p className="mb-2 text-xs text-base-content/60">
            {t(
              "Every outbound request this plugin made, gated against its %{capability} allowlist.",
              { capability: "net:http" },
            )}
          </p>
          <div className="rounded bg-base-200 sm:overflow-x-auto">
            <table className="table table-xs font-mono">
              <thead>
                <tr>
                  <th className="max-sm:whitespace-normal">{t("Time")}</th>
                  <th className="max-sm:hidden">{t("Method")}</th>
                  <th className="max-sm:whitespace-normal">URL</th>
                  <th className="text-right max-sm:whitespace-normal">{t("Status")}</th>
                  <th className="text-right max-sm:hidden">{t("Size")}</th>
                  <th className="text-right max-sm:hidden">{t("Time")}</th>
                  <th className="max-sm:whitespace-normal">{t("Outcome")}</th>
                </tr>
              </thead>
              <tbody id="plugin-net">
                {requests.isSuccess && requestRows.length === 0 && (
                  <tr id="plugin-net-empty">
                    <td colSpan={7} className="text-base-content/60">
                      {t("No recorded requests.")}
                    </td>
                  </tr>
                )}
                {requestRows.map((request) => (
                  <tr key={request.id} className={requestRowClass(request.severity)}>
                    <td
                      className="whitespace-nowrap opacity-60 max-sm:whitespace-normal"
                      title={formatFull(request.inserted_at, display)}
                    >
                      {formatDisplay(request.inserted_at, "time_seconds", display)}
                    </td>
                    <td className="whitespace-nowrap max-sm:hidden">{request.method || "GET"}</td>
                    <td
                      className="max-w-md truncate max-sm:max-w-none max-sm:whitespace-normal max-sm:break-all"
                      title={request.url ?? undefined}
                    >
                      {requestPath(request)}
                    </td>
                    <td className="whitespace-nowrap text-right max-sm:whitespace-normal">
                      {request.status ?? "—"}
                    </td>
                    <td className="whitespace-nowrap text-right max-sm:hidden">
                      {requestSize(request.bytes)}
                    </td>
                    <td className="whitespace-nowrap text-right max-sm:hidden">
                      {request.duration_ms == null ? "—" : `${request.duration_ms}ms`}
                    </td>
                    <td className="whitespace-nowrap max-sm:whitespace-normal">
                      <span className={`badge badge-xs ${requestOutcomeClass(request.outcome)}`}>
                        {request.outcome ?? "—"}
                      </span>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {tab === "test" && (
        <div role="tabpanel" className="mt-4 rounded-box border border-base-300 bg-base-100 p-4">
          <h4 className="mb-2 font-semibold">{t("Test")}</h4>
          {plugin.enabled && testEvents.length > 0 ? (
            <form
              className="flex items-center gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                const data = new FormData(event.currentTarget);
                const selected = String(data.get("event") ?? testEvents[0] ?? "");
                testMutation.mutate(selected);
              }}
            >
              <select
                id="test-event"
                name="event"
                className="select select-bordered select-sm flex-1"
                defaultValue={testEvents[0]}
              >
                {testEvents.map((event) => (
                  <option key={event} value={event}>
                    {event}
                  </option>
                ))}
              </select>
              <button
                id="test-plugin"
                type="submit"
                className="btn btn-primary btn-sm"
                disabled={testMutation.isPending}
              >
                {t("Run test")}
              </button>
            </form>
          ) : (
            <p className="text-sm text-base-content/60">
              {!plugin.enabled
                ? t("Enable this plugin to send it a test event.")
                : t("This plugin does not subscribe to any events, so there is nothing to test.")}
            </p>
          )}
          {plugin.enabled && testEvents.length > 0 && (
            <p className="mt-2 text-xs text-base-content/60">
              {t(
                "Fires a synthetic event so you can confirm the plugin works without waiting for real media. Watch the Activity tab for the resulting log lines.",
              )}
            </p>
          )}
        </div>
      )}

      <div className="modal-action">
        <button
          id="close-plugin-logs"
          type="button"
          className="btn btn-ghost btn-sm"
          onClick={onClose}
        >
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}
