import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useRef, useState } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ApiFailure } from "../accounts/adminUi";
import { EnvLockBadge } from "./adminChrome";
import {
  type CardigannEngineKind,
  type CardigannEngineStatus,
  type CardigannTransition,
  changeCardigannEngine,
  chooseCardigannEngine,
  type IndexerCardigannDefinition,
  indexersKeys,
  removeCardigannEngineCache,
  retryCardigannEngine,
} from "./api";
import { HeroIcon } from "./heroicon";
import { engineName, formatSize, shownEngine, type Translate } from "./presentation";

const DOCS_URL =
  "https://docs.mydia.dev/latest/using/how-to/cardigann-indexers/#using-the-prowlarr-based-engine-experimental";

type Engine = {
  key: CardigannEngineKind;
  badge: string | null;
  subline: string;
  pros: string[];
  cons: string[];
};

function engineChoices(t: Translate): Engine[] {
  return [
    {
      key: "builtin",
      badge: null,
      subline: t("Mydia's own Cardigann engine."),
      pros: [t("Nothing to download"), t("No extra memory")],
      cons: [t("Results can differ from Prowlarr's on some trackers")],
    },
    {
      key: "prowlarr",
      badge: t("Recommended for private trackers"),
      subline: t("Runs Prowlarr's own Cardigann code inside Mydia. No Prowlarr server involved."),
      pros: [
        t("Logs in to private trackers with Prowlarr's own code"),
        t("Runs Prowlarr's own engine, so results match Prowlarr closely"),
        t("Fails over to a mirror when a tracker's link is down"),
      ],
      cons: [
        // Every platform's published file is within these sizes, in the 1,048,576-byte
        // megabytes the progress and the cached size are shown in.
        t("One-time download of about 26 MB, 107 to 126 MB on disk"),
        t("Uses more memory, mostly while it searches"),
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
 * Why an action failed. It is shown until the engine moves on from the stage
 * `seen`, which is `null` while the page catches up after a refusal: what it
 * learns then is what the refusal was about.
 */
type Problem = { text: string; seen: string | null };

/** Everything but the progress, which would change several times a second. */
function stage(status: CardigannEngineStatus): string {
  const { enabled, locked, desired, active, transition } = status;
  return [enabled, locked, desired, active, transition?.state].join(" ");
}

/** The server's reason, or `null` when it never answered. */
function refusal(t: Translate, error: unknown): string | null {
  if (!(error instanceof ApiFailure)) {
    return null;
  }
  // A missing permission is answered without the usual envelope.
  const { message } = (error.cause ?? {}) as { message?: unknown };
  const said = error.message || (typeof message === "string" && message);
  return said ? serverText(said) : t("Unknown error");
}

/**
 * `CardigannEngineComponents.engine_section/1`: the engine summary line, the
 * picker behind "Change", and how far a switch is.
 */
export function EngineSection({
  status,
  definitions,
  onFlash,
}: {
  status: CardigannEngineStatus;
  /** The trackers in the library. */
  definitions: IndexerCardigannDefinition[];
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
  // Shown here and not at the top of the page, which a phone has scrolled away.
  const [problem, setProblem] = useState<Problem | null>(null);
  // Not `status`, which is a moment behind a write that has just happened.
  const known = () =>
    stage(queryClient.getQueryData<CardigannEngineStatus>(indexersKeys.engine()) ?? status);
  if (problem?.seen != null && problem.seen !== known()) {
    setProblem(null);
  }
  const transition = status.transition ?? null;

  const alike = {
    // One at a time, so the answer to an earlier choice cannot come last.
    scope: { id: "cardigann-engine" },
    // By default a browser without a network would hold the request back and
    // send it later, with no word about it.
    networkMode: "always",
  } as const;
  const starting = () => {
    onFlash(null);
    setProblem(null);
  };
  const failed = (error: unknown, tell: (reason: string) => string) => {
    const reason = refusal(t, error);
    const told: Problem =
      reason === null
        ? {
            text: t("Could not reach the server. Check your connection and try again."),
            seen: known(),
          }
        : { text: tell(reason), seen: null };
    setProblem(told);
    // A refusal means that this page shows an old state. This also gives up on
    // a load that is still running and would bring one.
    void queryClient.invalidateQueries({ queryKey: indexersKeys.engine() }).then(() => {
      if (told.seen === null) {
        setProblem((problem) => (problem === told ? { ...told, seen: known() } : problem));
      }
    });
  };
  const choose = useMutation({
    ...alike,
    mutationFn: (engine: CardigannEngineKind) =>
      changeCardigannEngine(queryClient, () => chooseCardigannEngine(engine)),
    onMutate: starting,
    // `starting` cannot do it: a choice made while another one is on its way
    // starts before that one is refused.
    onSuccess: () => setProblem(null),
    onError: (error) =>
      failed(error, (reason) => t("Could not switch engine: %{reason}", { reason })),
  });
  // The buttons of the next two disappear once they worked, which would send the
  // keyboard back to the top of the page. Someone who went elsewhere stays there.
  const pressed = useRef<HTMLElement | null>(null);
  useEffect(() => {
    if (pressed.current && !pressed.current.isConnected) {
      pressed.current = null;
      if (document.activeElement === document.body) {
        section.current?.focus({ preventScroll: true });
      }
    }
  });
  const retry = useMutation({
    ...alike,
    mutationFn: () => changeCardigannEngine(queryClient, retryCardigannEngine),
    onMutate: starting,
    onError: (error) => failed(error, (reason) => reason),
  });
  const removeCache = useMutation({
    ...alike,
    mutationFn: (_bytes: number) => changeCardigannEngine(queryClient, removeCardigannEngineCache),
    onMutate: starting,
    onSuccess: (_status, bytes) => {
      onFlash({
        kind: "info",
        text: t("Removed the cached Prowlarr-based engine (%{size})", { size: formatSize(bytes) }),
      });
    },
    onError: (error) => failed(error, (reason) => reason),
  });

  const pick = (engine: CardigannEngineKind) => {
    // The end of the switch must not take the cards away from under the keyboard.
    setExpanded(true);
    setPicked(engine);
    // Called for the last of several quick choices only.
    choose.mutate(engine, { onSettled: () => setPicked(null) });
  };
  const selected = picked ?? status.desired;
  const shown = shownEngine(status);
  const switching = transition !== null && transition.state !== "failed";
  const open = expanded || transition !== null;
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
        {status.locked && (
          <>
            <EnvLockBadge tip={t("Set by CARDIGANN_ENGINE")} />
            <span className="text-xs opacity-70">{t("Set by CARDIGANN_ENGINE")}</span>
          </>
        )}
        <span className="text-sm opacity-70">
          {t("Engine:")}{" "}
          <span id="cardigann-engine-active" className="font-medium">
            {engineName(t, shown)}
          </span>
        </span>
        {!transition && !status.locked && (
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
            ? [transitionTitle(t, transition), transition.error && serverText(transition.error)]
                .filter(Boolean)
                .join(". ")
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
              "Library indexers are disabled by the ENABLE_CARDIGANN environment variable. The chosen engine is used once they are enabled.",
            )}
          </span>
        </div>
      )}
      {open && (
        <div
          id="cardigann-engine-cards"
          role="radiogroup"
          aria-labelledby={headingId}
          className="grid gap-3 sm:grid-cols-2"
        >
          {engineChoices(t).map((engine) => (
            <EngineCard
              key={engine.key}
              engine={engine}
              selected={engine.key === selected}
              active={status.enabled && engine.key === status.active}
              switching={switching && engine.key === "prowlarr"}
              locked={status.locked}
              onlyHere={definitions
                .filter(
                  ({ enabled, verified_engines: [first, second] }) =>
                    enabled && first === engine.key && !second,
                )
                .map(({ name }) => name)}
              onChoose={() => pick(engine.key)}
            />
          ))}
        </div>
      )}
      {(open || status.locked) && cacheBytes != null && (
        <button
          id="cardigann-engine-remove-cache"
          type="button"
          className="btn btn-ghost btn-xs text-start max-sm:h-auto max-sm:py-1"
          // Disabling it would lose the keyboard's place if this fails.
          aria-disabled={removeCache.isPending}
          onClick={(event) => {
            if (!removeCache.isPending) {
              pressed.current = event.currentTarget;
              removeCache.mutate(cacheBytes);
            }
          }}
        >
          <HeroIcon name="hero-trash" className="w-3 h-3" />
          {t("Remove cached Prowlarr-based engine (%{size})", { size: formatSize(cacheBytes) })}
        </button>
      )}
      {problem && (
        <div id="cardigann-engine-problem" role="alert" className="alert alert-error flex">
          <HeroIcon name="hero-x-circle" className="w-5 h-5 shrink-0" />
          <span className="min-w-0 [overflow-wrap:anywhere]">{problem.text}</span>
        </div>
      )}
      {transition && (
        <TransitionPanel
          transition={transition}
          locked={status.locked}
          retrying={retry.isPending}
          onRetry={(button) => {
            pressed.current = button;
            retry.mutate();
          }}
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
  onlyHere,
  onChoose,
}: {
  engine: Engine;
  selected: boolean;
  active: boolean;
  switching: boolean;
  locked: boolean;
  /** The enabled trackers that were verified on this engine and not on the other. */
  onlyHere: string[];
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
            aria-describedby={`${id}-state ${id}-badge ${id}-subline ${id}-points`}
            checked={selected}
            disabled={locked}
            onChange={onChoose}
          />
          <span id={`${id}-name`} className="font-medium whitespace-nowrap">
            {engineName(t, engine.key)}
          </span>
          {(active || switching) && (
            <span
              id={`${id}-state`}
              className={`badge badge-sm ${switching ? "badge-info" : "badge-success"}`}
            >
              {switching ? t("Switching") : t("Active")}
            </span>
          )}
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
              <span>
                <span className="sr-only">{t("Drawback:")}</span> {con}
              </span>
            </li>
          ))}
          {onlyHere.length > 0 && (
            <li className="flex gap-2">
              <HeroIcon name="hero-check" className="w-4 h-4 text-success shrink-0" />
              <span className="min-w-0 [overflow-wrap:anywhere]">
                {t("Only verified on this engine: %{names}.", { names: onlyHere.join(", ") })}
              </span>
            </li>
          )}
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
  locked,
  retrying,
  onRetry,
}: {
  transition: CardigannTransition;
  locked: boolean;
  retrying: boolean;
  onRetry: (button: HTMLElement) => void;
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
            <p>{transition.error && serverText(transition.error)}</p>
            <p className="text-xs opacity-80">{t("Searches keep using the built-in engine.")}</p>
            <p className="text-xs opacity-80">
              {transition.retry_at
                ? t("Next attempt at %{time}.", {
                    time: formatDisplay(transition.retry_at, "time", display),
                  })
                : t("Mydia will not try again by itself.")}
              {!transition.retry_at && !locked && ` ${t("Choose Built-in to end the switch.")}`}
            </p>
          </div>
          <button
            id="cardigann-engine-retry"
            type="button"
            className="btn btn-sm self-start sm:self-center"
            aria-disabled={retrying}
            onClick={(event) => {
              if (!retrying) {
                onRetry(event.currentTarget);
              }
            }}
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
