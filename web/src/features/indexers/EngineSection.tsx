import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useId, useRef, useState } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import type { Flash } from "../accounts/adminUi";
import { EnvLockBadge } from "./adminChrome";
import {
  type CardigannEngineKind,
  type CardigannEngineStatus,
  type CardigannTransition,
  changeCardigannEngine,
  chooseCardigannEngine,
  indexersKeys,
  removeCardigannEngineCache,
  retryCardigannEngine,
} from "./api";
import { HeroIcon } from "./heroicon";
import { errorText, formatSize, type Translate } from "./presentation";

const DOCS_URL =
  "https://docs.mydia.dev/latest/using/how-to/cardigann-indexers/#using-the-prowlarr-based-engine-experimental";

type Engine = {
  key: CardigannEngineKind;
  badge: string | null;
  subline: string;
  pros: string[];
  cons: string[];
};

function engineName(t: Translate, engine: CardigannEngineKind): string {
  return engine === "builtin" ? t("Built-in") : t("Prowlarr-based");
}

function engineChoices(t: Translate): Engine[] {
  return [
    {
      key: "builtin",
      badge: null,
      subline: t("Mydia's own Cardigann engine."),
      pros: [t("Nothing to download"), t("No extra memory"), t("Fastest searches")],
      cons: [t("Results can differ from Prowlarr's on some trackers")],
    },
    {
      key: "prowlarr",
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
        // Every platform's published file is within these sizes, in the 1,048,576-byte
        // megabytes the progress and the cached size are shown in.
        t("One-time download of about 26 MB, 107 to 126 MB on disk"),
        t("Uses more memory and is slightly slower per search"),
        t("Experimental"),
      ],
    },
  ];
}

function transitionTitle(t: Translate, { state }: CardigannTransition): string {
  switch (state) {
    case "pending":
      return t("Preparing the Prowlarr-based engine");
    case "downloading":
      return t("Downloading the Prowlarr-based engine");
    case "loading":
      return t("Loading the Prowlarr-based engine");
    case "failed":
      return t("The Prowlarr-based engine is not available");
  }
}

/**
 * `CardigannEngineComponents.engine_section/1`: the engine summary line, the
 * picker behind "Change", and how far a switch is.
 */
export function EngineSection({
  status,
  onFlash,
}: {
  status: CardigannEngineStatus;
  onFlash: (flash: Flash | null) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const headingId = useId();
  const section = useRef<HTMLElement>(null);
  const [expanded, setExpanded] = useState(false);
  // Until the server answers. The mutation's own state arrives a tick late, and
  // React would put the radio back for that long.
  const [picked, setPicked] = useState<CardigannEngineKind | null>(null);
  const transition = status.transition ?? null;

  // One at a time, so the answer to an earlier choice cannot come last.
  const scope = { id: "cardigann-engine" };
  const failed = (text: string) => {
    onFlash({ kind: "error", text });
    // A refusal means that this page shows an old state.
    void queryClient.invalidateQueries({ queryKey: indexersKeys.engine() });
  };
  const choose = useMutation({
    scope,
    mutationFn: (engine: CardigannEngineKind) =>
      changeCardigannEngine(queryClient, () => chooseCardigannEngine(engine)),
    onMutate: () => onFlash(null),
    onError: (error) =>
      failed(
        t("Could not switch engine: %{reason}", { reason: errorText(error, t("Unknown error")) }),
      ),
  });
  // The buttons of these two disappear once they worked, which would send the
  // keyboard back to the top of the page.
  const keepPlace = () => section.current?.focus();
  const retry = useMutation({
    scope,
    mutationFn: () => changeCardigannEngine(queryClient, retryCardigannEngine),
    onMutate: () => onFlash(null),
    onSuccess: keepPlace,
    onError: (error) => failed(errorText(error, t("An error occurred"))),
  });
  const removeCache = useMutation({
    scope,
    mutationFn: (_bytes: number) => changeCardigannEngine(queryClient, removeCardigannEngineCache),
    onMutate: () => onFlash(null),
    onSuccess: (_status, bytes) => {
      onFlash({
        kind: "info",
        text: t("Removed the cached Prowlarr-based engine (%{size})", { size: formatSize(bytes) }),
      });
      keepPlace();
    },
    onError: (error) => failed(errorText(error, t("An error occurred"))),
  });

  const pick = (engine: CardigannEngineKind) => {
    setPicked(engine);
    // Called for the last of several quick choices only.
    choose.mutate(engine, { onSettled: () => setPicked(null) });
  };
  const selected = picked ?? status.desired;
  // While library indexers are disabled no engine runs, and the choice waits.
  const shown = status.enabled ? status.active : status.desired;
  const switching = transition !== null && transition.state !== "failed";
  const cacheBytes = status.active === "builtin" && !transition ? status.cache_bytes : null;

  return (
    <section
      ref={section}
      id="cardigann-engine"
      tabIndex={-1}
      aria-labelledby={headingId}
      className="rounded-box bg-base-200/50 p-3 space-y-3"
    >
      <div className="flex flex-wrap items-center gap-2 min-h-6">
        <HeroIcon name="hero-cpu-chip" className="w-4 h-4 opacity-70" />
        <h3 id={headingId} className="font-semibold text-sm">
          {t("How library indexers run")}
        </h3>
        {status.locked && <EnvLockBadge tip={t("Set by CARDIGANN_ENGINE")} />}
        <span className="text-sm opacity-70">
          {t("Engine:")}{" "}
          <span id="cardigann-engine-active" className="font-medium">
            {engineName(t, shown)}
          </span>
        </span>
        {!transition && (
          <button
            id="cardigann-engine-toggle"
            type="button"
            aria-expanded={expanded}
            onClick={() => setExpanded((v) => !v)}
            className="btn btn-ghost btn-xs text-primary"
          >
            {expanded ? t("Done") : t("Change")}
          </button>
        )}
        <a
          href={DOCS_URL}
          target="_blank"
          rel="noreferrer"
          className="link link-hover text-xs opacity-70 ml-auto max-sm:inline-flex max-sm:items-center max-sm:min-h-6"
        >
          {t("How they compare")}
        </a>
        {/* Apart from the panel, so the progress in it is not read out on every event. */}
        <p role="status" className="sr-only">
          {transition
            ? [transitionTitle(t, transition), transition.error].filter(Boolean).join(" ")
            : `${t("Engine:")} ${engineName(t, shown)}`}
        </p>
      </div>
      <p className="text-xs opacity-70">
        {t(
          "Runs the tracker definitions in this library inside Mydia. Separate from Prowlarr connections, and needs no Prowlarr install.",
        )}
      </p>
      {!status.enabled && (
        <div id="cardigann-engine-disabled" className="alert alert-info">
          <HeroIcon name="hero-information-circle" className="w-5 h-5" />
          <span className="min-w-0 [overflow-wrap:anywhere]">
            {t(
              "Library indexers are disabled by ENABLE_CARDIGANN. The chosen engine is used once they are enabled.",
            )}
          </span>
        </div>
      )}
      {(expanded || transition) && (
        <div id="cardigann-engine-cards" className="space-y-3">
          <div role="radiogroup" aria-labelledby={headingId} className="grid gap-3 sm:grid-cols-2">
            {engineChoices(t).map((engine) => (
              <EngineCard
                key={engine.key}
                engine={engine}
                selected={engine.key === selected}
                active={status.enabled && engine.key === status.active}
                switching={switching && engine.key === "prowlarr"}
                locked={status.locked}
                onChoose={() => pick(engine.key)}
              />
            ))}
          </div>
          {cacheBytes != null && (
            <button
              id="cardigann-engine-remove-cache"
              type="button"
              className="btn btn-ghost btn-xs text-start max-sm:h-auto max-sm:py-1"
              disabled={removeCache.isPending}
              onClick={() => removeCache.mutate(cacheBytes)}
            >
              <HeroIcon name="hero-trash" className="w-3 h-3" />
              {t("Remove cached Prowlarr-based engine (%{size})", { size: formatSize(cacheBytes) })}
            </button>
          )}
        </div>
      )}
      {transition && (
        <TransitionPanel
          transition={transition}
          retrying={retry.isPending}
          onRetry={() => retry.mutate()}
        />
      )}
    </section>
  );
}

function EngineCard({
  engine,
  selected,
  active,
  switching,
  locked,
  onChoose,
}: {
  engine: Engine;
  selected: boolean;
  active: boolean;
  switching: boolean;
  locked: boolean;
  onChoose: () => void;
}) {
  const t = useT();
  const id = `cardigann-engine-${engine.key}`;
  return (
    <label
      htmlFor={id}
      className={[
        "card card-border bg-base-100 transition-colors",
        selected ? "border-primary" : "",
        locked ? "cursor-not-allowed opacity-70" : "cursor-pointer hover:border-primary/60",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <div className="card-body p-4 gap-2">
        <div className="flex flex-wrap items-center gap-2">
          {/* Named by the engine alone: the label is the whole card. */}
          <input
            type="radio"
            name="engine"
            id={id}
            value={engine.key}
            className="radio radio-primary radio-sm"
            aria-labelledby={`${id}-name`}
            aria-describedby={`${id}-subline ${id}-points`}
            checked={selected}
            disabled={locked}
            onChange={onChoose}
          />
          <span id={`${id}-name`} className="font-medium whitespace-nowrap">
            {engineName(t, engine.key)}
          </span>
          {active && <span className="badge badge-success badge-sm">{t("Active")}</span>}
          {switching && <span className="badge badge-info badge-sm">{t("Switching")}</span>}
          {engine.badge && (
            <span id={`${id}-badge`} className="badge badge-primary badge-sm">
              {engine.badge}
            </span>
          )}
        </div>
        <p id={`${id}-subline`} className="text-xs opacity-70 grow-0">
          {engine.subline}
        </p>
        <ul id={`${id}-points`} className="text-sm space-y-1">
          {engine.pros.map((pro) => (
            <li key={pro} className="flex gap-2">
              <HeroIcon name="hero-plus-circle" className="w-4 h-4 text-success shrink-0" />
              {pro}
            </li>
          ))}
          {engine.cons.map((con) => (
            <li key={con} className="flex gap-2 opacity-80">
              <HeroIcon name="hero-minus-circle" className="w-4 h-4 text-warning shrink-0" />
              {con}
            </li>
          ))}
        </ul>
      </div>
    </label>
  );
}

/** `5.0 / 26.4 MB`, or `5.0 MB` when the server did not say how much there is. */
function downloaded({ bytes, total }: CardigannTransition): string {
  const mb = (n: number) => (n / 1_048_576).toFixed(1);
  if (bytes == null) {
    return "";
  }
  return total ? `${mb(bytes)} / ${mb(total)} MB` : `${mb(bytes)} MB`;
}

function TransitionPanel({
  transition,
  retrying,
  onRetry,
}: {
  transition: CardigannTransition;
  retrying: boolean;
  onRetry: () => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const title = transitionTitle(t, transition);
  if (transition.state === "failed") {
    return (
      <div
        id="cardigann-engine-transition"
        className="alert alert-warning flex items-start sm:items-center"
      >
        <HeroIcon name="hero-exclamation-triangle" className="w-5 h-5 shrink-0" />
        <div className="grow min-w-0 flex flex-col sm:flex-row sm:items-center gap-3">
          <div className="grow min-w-0 [overflow-wrap:anywhere]">
            <p className="font-medium">{title}</p>
            <p>{transition.error}</p>
            <p className="text-xs opacity-80">{t("Searches keep using the built-in engine.")}</p>
            {transition.retry_at && (
              <p className="text-xs opacity-80">
                {t("Next attempt at %{time}.", {
                  time: formatDisplay(transition.retry_at, "time", display),
                })}
              </p>
            )}
          </div>
          <button
            id="cardigann-engine-retry"
            type="button"
            className="btn btn-sm self-start sm:self-center"
            disabled={retrying}
            onClick={onRetry}
          >
            {t("Retry now")}
          </button>
        </div>
      </div>
    );
  }
  // Without a value the bar is indeterminate.
  const known = transition.state === "downloading" && transition.total;
  return (
    <div id="cardigann-engine-transition" className="space-y-2">
      <progress
        className="progress progress-primary w-full"
        aria-label={title}
        {...(known ? { value: transition.bytes ?? 0, max: known } : {})}
      />
      <p className="text-sm">
        {title} <span className="tabular-nums whitespace-nowrap">{downloaded(transition)}</span>
      </p>
      <p className="text-xs opacity-70">
        {t("Built-in keeps serving searches until the Prowlarr-based engine is ready.")}
      </p>
    </div>
  );
}
