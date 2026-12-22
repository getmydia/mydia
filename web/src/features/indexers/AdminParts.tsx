import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText, Modal } from "../accounts/adminUi";
import { AdminList, AdminRow, EnvLockBadge, RowAction, RowActions } from "./adminChrome";
import {
  type CardigannEngineStatus,
  FLARESOLVERR_KEYS,
  type FlareSolverrSummary,
  type FlareSolverrTestResult,
  flaresolverrSettingsQuery,
  indexersKeys,
  type SearchStatsSummary,
  type StatsWindow,
  saveFlaresolverrSetting,
  testFlaresolverr,
} from "./api";
import { HeroIcon } from "./heroicon";

/** `SearchStatsComponents.window_toggle/1`. */
export function StatsWindowToggle({
  window,
  onChange,
}: {
  window: StatsWindow;
  onChange: (window: StatsWindow) => void;
}) {
  const t = useT();
  const windows: [StatsWindow, string][] = [
    ["day", t("24h")],
    ["week", t("7d")],
  ];
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div id="indexer-stats-window" className="join" role="group" aria-label={t("Stats window")}>
      {windows.map(([value, label]) => (
        <button
          key={value}
          type="button"
          id={`indexer-stats-window-${value}`}
          className={["btn btn-xs join-item", window === value ? "btn-active" : ""]
            .join(" ")
            .trim()}
          aria-pressed={window === value}
          onClick={() => onChange(value)}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

const HEALTHY_PERCENT = 95;
const DEGRADED_PERCENT = 80;

// Integer math keeps the displayed percent and its colour band in agreement.
function successPercent(summary: SearchStatsSummary): number | null {
  return summary.attempts === 0 ? null : Math.floor((summary.successes * 100) / summary.attempts);
}

function rateClass(percent: number | null): string {
  if (percent === null) {
    return "text-base-content/50";
  }
  if (percent >= HEALTHY_PERCENT) {
    return "text-success";
  }
  if (percent >= DEGRADED_PERCENT) {
    return "text-warning";
  }
  return "text-error";
}

const SUFFIX = "text-xs font-normal text-base-content/60";

/** `SearchStatsComponents.stats_strip/1`: one box per engine, or "No searches yet". */
export function StatsStrip({
  indexerId,
  summaries,
  onShowFailures,
}: {
  indexerId: string;
  summaries: SearchStatsSummary[];
  onShowFailures?: (indexerId: string) => void;
}) {
  const t = useT();
  const ms = (value: number | null | undefined) =>
    value == null
      ? t("n/a")
      : value < 1000
        ? t("%{ms} ms", { ms: value })
        : t("%{seconds} s", { seconds: (value / 1000).toFixed(1) });
  const engineLabel = (engine: string) =>
    engine === "builtin" ? t("Built-in") : engine === "prowlarr" ? t("Prowlarr") : engine;
  return (
    <div id={`indexer-stats-${indexerId}`} className="flex flex-row flex-wrap gap-2">
      {summaries.length === 0 && (
        <span className="text-xs text-base-content/70">{t("No searches yet")}</span>
      )}
      {summaries.map((summary) => {
        const percent = successPercent(summary);
        const id = `indexer-stats-${indexerId}-${summary.engine ?? "none"}`;
        return (
          <button
            key={id}
            type="button"
            id={id}
            className="stats stats-horizontal bg-base-200 rounded-box max-w-full overflow-x-auto text-left transition-colors hover:bg-base-300 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-primary"
            title={t("Show recent failures")}
            onClick={() => onShowFailures?.(indexerId)}
          >
            {summary.engine && (
              <span id={`${id}-engine`} className="stat py-1 px-3 place-content-center">
                <span className="stat-title text-[11px]">{engineLabel(summary.engine)}</span>
              </span>
            )}
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Success")}</span>
              <span
                id={`${id}-success`}
                className={`stat-value text-sm font-semibold ${rateClass(percent)}`}
              >
                {percent === null ? t("n/a") : `${percent}%`}
                <span className={SUFFIX}>
                  {" "}
                  {t("%{ok}/%{attempts}", { ok: summary.successes, attempts: summary.attempts })}
                </span>
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Latency")}</span>
              <span className="stat-value text-sm font-semibold">
                {ms(summary.p50_ms)}
                <span className={SUFFIX}> {t("p90 %{p90}", { p90: ms(summary.p90_ms) })}</span>
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Results")}</span>
              <span className="stat-value text-sm font-semibold">
                {summary.avg_results == null ? t("n/a") : summary.avg_results.toFixed(1)}
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Timeouts")}</span>
              <span
                id={`${id}-timeouts`}
                className={`stat-value text-sm font-semibold ${summary.timeouts > 0 ? "text-warning" : "text-base-content/50"}`}
              >
                {summary.timeouts}
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Requests")}</span>
              <span id={`${id}-requests`} className="stat-value text-sm font-semibold">
                {summary.requests}
                <span className={SUFFIX}>
                  {" "}
                  {t("peak %{n}/min", { n: summary.peak_per_minute })}
                </span>
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("429s")}</span>
              <span
                id={`${id}-rate-limited`}
                className={`stat-value text-sm font-semibold ${summary.rate_limited > 0 ? "text-warning" : "text-base-content/50"}`}
              >
                {summary.rate_limited}
              </span>
            </span>
            <span className="stat py-1 px-3">
              <span className="stat-title text-[11px]">{t("Skipped")}</span>
              <span
                id={`${id}-skipped`}
                className="stat-value text-sm font-semibold text-base-content/50"
              >
                {summary.skipped}
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}

/** `SearchStatsComponents.cooldown_badge/1`: shown while the deadline is in the future. */
export function CooldownBadge({
  indexerId,
  until,
}: {
  indexerId: string;
  until: string | null | undefined;
}) {
  const t = useT();
  const display = useTimeDisplay();
  if (!until || Date.parse(until) <= Date.now()) {
    return null;
  }
  const time = formatDisplay(until, "time", display);
  return (
    <span id={`indexer-cooldown-${indexerId}`} className="badge badge-warning badge-sm">
      <HeroIcon name="hero-clock" className="w-3 h-3 mr-1" />
      {t("Cooling down until %{time}", { time })}
    </span>
  );
}

function fsStatusIcon(status: string): string {
  switch (status) {
    case "healthy":
      return "hero-check-circle";
    case "unhealthy":
      return "hero-x-circle";
    case "loading":
      return "hero-arrow-path";
    default:
      return "hero-question-mark-circle";
  }
}

function fsBadgeClass(status: string): string {
  switch (status) {
    case "healthy":
      return "badge-success";
    case "unhealthy":
      return "badge-error";
    case "loading":
      return "badge-ghost";
    default:
      return "badge-warning";
  }
}

/** `FlareSolverrComponents.flaresolverr_row/1`: always rendered, even unconfigured. */
export function FlareSolverrRow({
  flaresolverr,
  loading,
  onTest,
  onEdit,
}: {
  flaresolverr: FlareSolverrSummary | undefined;
  loading: boolean;
  onTest?: () => void;
  onEdit?: () => void;
}) {
  const t = useT();
  const summary: FlareSolverrSummary = flaresolverr ?? {
    enabled: false,
    url: null,
    configured: false,
    env: false,
    status: "disabled",
  };
  const status = loading ? "loading" : summary.status;
  const statusLabel = (value: string) =>
    value === "healthy"
      ? t("Healthy")
      : value === "unhealthy"
        ? t("Unhealthy")
        : value === "loading"
          ? t("Checking…")
          : t("Unknown");
  return (
    <AdminList
      id="flaresolverr"
      items={[summary]}
      empty={t("FlareSolverr is unavailable.")}
      row={(fs) => (
        <AdminRow
          key="flaresolverr"
          id="flaresolverr-panel"
          title={
            <>
              <HeroIcon name="hero-shield-check" className="w-4 h-4 opacity-70" /> FlareSolverr
              {fs.env && <EnvLockBadge tip={t("Configured via environment variables")} />}
            </>
          }
          descriptor={
            fs.configured ? (
              <span className="font-mono">{fs.url}</span>
            ) : (
              t("Cloudflare bypass for protected indexers (not configured)")
            )
          }
          badges={
            <>
              <span
                className={`badge badge-sm badge-outline ${fs.enabled ? "badge-success" : "badge-ghost"}`}
              >
                {fs.enabled ? t("Enabled") : t("Disabled")}
              </span>
              {status !== "disabled" && (
                <>
                  <span className={`badge badge-sm badge-outline ${fsBadgeClass(status)}`}>
                    <HeroIcon name={fsStatusIcon(status)} className="w-3 h-3 mr-1" />
                    {statusLabel(status)}
                  </span>
                  {status === "unhealthy" && fs.error && (
                    <div className="tooltip tooltip-left" data-tip={serverText(fs.error)}>
                      <HeroIcon name="hero-information-circle" className="w-4 h-4 text-error" />
                    </div>
                  )}
                </>
              )}
            </>
          }
          actions={
            <RowActions>
              <RowAction
                id="flaresolverr-row-test"
                icon="hero-signal"
                title={t("Test Connection")}
                onClick={onTest}
              />
              <RowAction
                id="flaresolverr-row-edit"
                icon="hero-pencil"
                title={t("Edit")}
                onClick={onEdit}
              />
            </RowActions>
          }
        />
      )}
    />
  );
}

const DOCS_URL =
  "https://docs.mydia.dev/latest/using/how-to/cardigann-indexers/#using-the-prowlarr-based-engine-experimental";

/**
 * `CardigannEngineComponents.engine_section/1`: the engine summary line and
 * the picker behind "Change".
 *
 * SIMPLIFIED(indexers): the port has only the built-in engine, so the
 * Prowlarr-based card is shown disabled and nothing switches; Elixir's
 * transition panel, cache removal and "only verified on" note need the wasm
 * engine.
 */
export function EngineSection({ status }: { status: CardigannEngineStatus }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const engines: {
    key: string;
    name: string;
    badge: string | null;
    subline: string;
    pros: string[];
    cons: string[];
  }[] = [
    {
      key: "builtin",
      name: t("Built-in"),
      badge: null,
      subline: t("Mydia's own Cardigann engine."),
      pros: [t("Nothing to download"), t("No extra memory"), t("Fastest searches")],
      cons: [t("Results can differ from Prowlarr's on some trackers")],
    },
    {
      key: "prowlarr",
      name: t("Prowlarr-based"),
      badge: t("Recommended for private trackers"),
      subline: t(
        "Prowlarr's Cardigann code, compiled from C# and built into Mydia. No Prowlarr server involved.",
      ),
      pros: [
        t("Logs in to private trackers with Prowlarr's own code"),
        t("Runs Prowlarr's own engine, so results match Prowlarr closely"),
        t("Fails over to a mirror when a tracker's link is down"),
      ],
      cons: [
        t("One-time download and compile, which needs a lot of memory while it runs"),
        t("Uses more memory and is slightly slower per search"),
        t("Experimental"),
      ],
    },
  ];
  return (
    <section id="cardigann-engine" className="rounded-box bg-base-200/50 p-3 space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <HeroIcon name="hero-cpu-chip" className="w-4 h-4 opacity-70" />
        <h3 className="font-semibold text-sm">{t("How library indexers run")}</h3>
        {status.locked && <EnvLockBadge tip={t("Set by CARDIGANN_ENGINE")} />}
        <span className="text-sm opacity-70">
          {t("Engine:")}{" "}
          <span id="cardigann-engine-active" className="font-medium">
            {status.active === "builtin" ? t("Built-in") : t("Prowlarr-based")}
          </span>
        </span>
        <button
          id="cardigann-engine-toggle"
          type="button"
          onClick={() => setOpen((v) => !v)}
          className="btn btn-ghost btn-xs text-primary"
        >
          {open ? t("Done") : t("Change")}
        </button>
        <a
          href={DOCS_URL}
          target="_blank"
          rel="noreferrer"
          className="link link-hover text-xs opacity-70 ml-auto max-sm:inline-flex max-sm:items-center max-sm:min-h-6"
        >
          {t("How they compare")}
        </a>
      </div>
      <p className="text-xs opacity-70">
        {t(
          "Runs the tracker definitions in this library inside Mydia. Separate from Prowlarr connections, and needs no Prowlarr install.",
        )}
      </p>
      {open && (
        <div id="cardigann-engine-cards" className="space-y-3">
          <div className="grid gap-3 sm:grid-cols-2">
            {engines.map((engine) => {
              const disabled = status.locked || engine.key !== "builtin";
              return (
                <label
                  key={engine.key}
                  htmlFor={`cardigann-engine-${engine.key}`}
                  className={[
                    "card card-border bg-base-100 cursor-pointer transition-colors hover:border-primary/60",
                    engine.key === status.active ? "border-primary" : "",
                    disabled ? "cursor-not-allowed opacity-70" : "",
                  ]
                    .join(" ")
                    .trim()}
                >
                  <div className="card-body p-4 gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <input
                        type="radio"
                        name="engine"
                        id={`cardigann-engine-${engine.key}`}
                        value={engine.key}
                        className="radio radio-primary radio-sm"
                        checked={engine.key === status.active}
                        disabled={disabled}
                        readOnly
                      />
                      <span className="font-medium whitespace-nowrap">{engine.name}</span>
                      {engine.key === status.active && (
                        <span className="badge badge-success badge-sm">{t("Active")}</span>
                      )}
                      {engine.badge && (
                        <span
                          id={`cardigann-engine-${engine.key}-badge`}
                          className="badge badge-primary badge-sm"
                        >
                          {engine.badge}
                        </span>
                      )}
                    </div>
                    <p
                      id={`cardigann-engine-${engine.key}-subline`}
                      className="text-xs opacity-70 grow-0"
                    >
                      {engine.subline}
                    </p>
                    <ul className="text-sm space-y-1">
                      {engine.pros.map((pro) => (
                        <li key={pro} className="flex gap-2">
                          <HeroIcon
                            name="hero-plus-circle"
                            className="w-4 h-4 text-success shrink-0"
                          />
                          {pro}
                        </li>
                      ))}
                      {engine.cons.map((con) => (
                        <li key={con} className="flex gap-2 opacity-80">
                          <HeroIcon
                            name="hero-minus-circle"
                            className="w-4 h-4 text-warning shrink-0"
                          />
                          {con}
                        </li>
                      ))}
                    </ul>
                  </div>
                </label>
              );
            })}
          </div>
        </div>
      )}
    </section>
  );
}

function SourceBadge({ source }: { source: string | undefined }) {
  const t = useT();
  const [cls, label] =
    source === "environment_variable"
      ? ["badge-info", "ENV"]
      : source === "database"
        ? ["badge-primary", "DB"]
        : source === "yaml"
          ? ["badge-secondary", "YAML"]
          : ["badge-ghost", t("Default")];
  return <span className={`badge badge-xs ${cls}`}>{label}</span>;
}

type FlareSolverrKey = (typeof FLARESOLVERR_KEYS)[number];

/**
 * `FlareSolverrComponents.flaresolverr_modal/1`: the four `flaresolverr.*`
 * settings with their ENV/DB/Default source (env-sourced fields are read-only),
 * and a Test button that probes the URL currently in the form.
 */
export function FlareSolverrModal({
  onClose,
  onSaved,
}: {
  onClose: () => void;
  onSaved: (message: string) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const settings = useQuery(flaresolverrSettingsQuery());
  const rows = settings.data;
  const [form, setForm] = useState<Record<string, string> | null>(null);
  const [testResult, setTestResult] = useState<FlareSolverrTestResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [invalid, setInvalid] = useState<Partial<Record<FlareSolverrKey, string>>>({});

  useEffect(() => {
    if (rows && !form) {
      const init: Record<string, string> = {};
      for (const key of FLARESOLVERR_KEYS) {
        const value = rows[key]?.value;
        init[key] = value === null || value === undefined ? "" : String(value);
      }
      setForm(init);
    }
  }, [rows, form]);

  const test = useMutation({
    mutationFn: () => testFlaresolverr(form?.["flaresolverr.url"] ?? ""),
    onSuccess: setTestResult,
    onError: (e: Error) => setError(errorText(e, e.message)),
  });
  const save = useMutation({
    mutationFn: async () => {
      for (const key of FLARESOLVERR_KEYS) {
        if (rows?.[key]?.source === "environment_variable") {
          continue;
        }
        const next = form?.[key] ?? "";
        if (next !== String(rows?.[key]?.value ?? "")) {
          await saveFlaresolverrSetting(key, next);
        }
      }
    },
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: indexersKeys.all });
      onSaved(t("FlareSolverr settings saved"));
    },
    onError: (e: Error) => setError(errorText(e, e.message)),
  });

  /** `flaresolverr_changeset/2`: what stops the form from being saved. */
  const problems = (): typeof invalid => {
    const found: typeof invalid = {};
    const env = (key: FlareSolverrKey) => rows?.[key]?.source === "environment_variable";
    // A field the environment sets is read-only, so it is not checked.
    const value = (key: FlareSolverrKey) => (env(key) ? "" : (form?.[key] ?? "").trim());
    if (
      form?.["flaresolverr.enabled"] === "true" &&
      !env("flaresolverr.url") &&
      value("flaresolverr.url") === ""
    ) {
      found["flaresolverr.url"] = t("can't be blank");
    }
    for (const key of ["flaresolverr.timeout", "flaresolverr.max_timeout"] as const) {
      if (value(key) !== "" && Number(value(key)) <= 0) {
        found[key] = t("must be greater than %{number}", { number: 0 });
      }
    }
    const [timeout, maximum] = [value("flaresolverr.timeout"), value("flaresolverr.max_timeout")];
    if (timeout !== "" && maximum !== "" && Number(maximum) < Number(timeout)) {
      found["flaresolverr.max_timeout"] ??= t("must be greater than or equal to timeout");
    }
    return found;
  };

  const field = (
    key: FlareSolverrKey,
    label: string,
    type: "checkbox" | "text" | "number",
    placeholder?: string,
  ) => {
    const env = rows?.[key]?.source === "environment_variable";
    return (
      <div className="fieldset mb-2">
        <div className="flex items-center gap-2">
          <label htmlFor={`flaresolverr_${key.split(".")[1]}`} className="text-sm font-medium">
            {label}
          </label>
          <SourceBadge source={rows?.[key]?.source} />
          {env && (
            <span className="text-xs text-base-content/50">
              {t("read-only (set via environment)")}
            </span>
          )}
        </div>
        {type === "checkbox" ? (
          <input
            id={`flaresolverr_${key.split(".")[1]}`}
            type="checkbox"
            className="checkbox"
            disabled={env}
            checked={form?.[key] === "true"}
            onChange={(e) =>
              setForm((f) => ({ ...(f ?? {}), [key]: e.target.checked ? "true" : "false" }))
            }
          />
        ) : (
          <input
            id={`flaresolverr_${key.split(".")[1]}`}
            type={type}
            className="input w-full"
            placeholder={placeholder}
            disabled={env}
            value={form?.[key] ?? ""}
            onChange={(e) => setForm((f) => ({ ...(f ?? {}), [key]: e.target.value }))}
          />
        )}
        {invalid[key] && (
          <p role="alert" className="mt-1.5 text-sm text-error">
            {invalid[key]}
          </p>
        )}
      </div>
    );
  };

  return (
    <Modal
      id="flaresolverr-modal"
      icon="hero-shield-check"
      title="FlareSolverr"
      subtitle={t("Cloudflare bypass proxy")}
      onClose={onClose}
    >
      <form
        id="flaresolverr-form"
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          const found = problems();
          setInvalid(found);
          if (Object.keys(found).length === 0) {
            save.mutate();
          }
        }}
      >
        <p className="text-sm text-base-content/70 mb-4">
          {t(
            "FlareSolverr is a local proxy that solves Cloudflare challenges so Mydia can reach protected indexers. Configure the connection here, then enable Cloudflare bypass per-indexer in the list.",
          )}
        </p>
        {error && (
          <div role="alert" className="alert alert-error mb-2">
            {error}
          </div>
        )}
        {field("flaresolverr.enabled", t("Enabled"), "checkbox")}
        {field("flaresolverr.url", t("URL"), "text", "http://flaresolverr:8191")}
        {field("flaresolverr.timeout", t("Timeout (ms)"), "number")}
        {field("flaresolverr.max_timeout", t("Max Timeout (ms)"), "number")}
        {testResult && (
          <div
            role="status"
            className={`alert ${testResult.status === "healthy" ? "alert-success" : "alert-error"} mt-2`}
          >
            {testResult.status === "healthy"
              ? `${t("Healthy")}${testResult.version ? ` (${testResult.version})` : ""}`
              : testResult.error
                ? serverText(testResult.error)
                : t("Unhealthy")}
          </div>
        )}
        <div className="modal-action">
          <button
            id="flaresolverr-modal-test"
            type="button"
            className="btn btn-ghost gap-1.5"
            disabled={test.isPending}
            onClick={() => {
              setError(null);
              setTestResult(null);
              test.mutate();
            }}
          >
            <HeroIcon name="hero-signal" className="w-4 h-4" /> {t.pt("verb", "Test")}
          </button>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {t("Save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
