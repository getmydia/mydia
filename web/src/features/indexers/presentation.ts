import type { components } from "../../api/schema";
import type { Flash } from "../../components/Flash";
import type { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import type { CardigannEngineKind, CardigannEngineStatus } from "./api";

export type Translate = ReturnType<typeof useT>;
export type ParsedQuality = components["schemas"]["ParsedQuality"];
export type SearchResult = components["schemas"]["IndexerSearchResult"];
export type TrackerTerms = components["schemas"]["TrackerTerms"];
export type TrackerRule = components["schemas"]["TrackerRuleConfig"];
export type CardigannDefinition = components["schemas"]["IndexerCardigannDefinition"];
export type PausedIndexer = components["schemas"]["IndexerPausedIndexer"];
type FlareSolverrTestResult = components["schemas"]["FlareSolverrTestResult"];
type PausedIndexerRetest = components["schemas"]["IndexerPausedIndexerRetest"];
export type IndexerHealth = components["schemas"]["IndexerHealth"];

export type ResultTypeKind = components["schemas"]["ReleaseKind"];
export type ResultTypeSource = components["schemas"]["ReleaseKindSource"];

export function indexerTypeLabel(t: Translate, type: string): string {
  switch (type) {
    case "prowlarr":
      return "Prowlarr";
    case "jackett":
      return "Jackett";
    case "newznab":
      return "Newznab";
    case "public":
      return t.pt("indexer type", "Public");
    case "cardigann":
      return "Cardigann";
    default:
      return type;
  }
}

export function indexerTypeBadgeClass(type: string): string {
  switch (type) {
    case "prowlarr":
      return "badge-primary";
    case "jackett":
      return "badge-secondary";
    case "newznab":
      return "badge-accent";
    default:
      return "badge-ghost";
  }
}

export function healthStatusLabel(t: Translate, status: string): string {
  switch (status) {
    case "healthy":
      return t("Healthy");
    case "unhealthy":
      return t("Unhealthy");
    case "disabled":
      return t("Disabled");
    case "degraded":
      return t("Degraded");
    case "needs_login":
      return t("Needs login");
    case "unknown":
      return t("Unknown");
    default:
      return status;
  }
}

export function healthStatusBadgeClass(status: string): string {
  switch (status) {
    case "healthy":
      return "badge-success";
    case "unhealthy":
      return "badge-error";
    case "degraded":
    case "needs_login":
      return "badge-warning";
    default:
      return "badge-ghost";
  }
}

export function libraryTypeLabel(t: Translate, type: string): string {
  switch (type) {
    case "public":
      return t.pt("indexer type", "Public");
    case "private":
      return t.pt("indexer type", "Private");
    case "semi-private":
      return t.pt("indexer type", "Semi-Private");
    default:
      return type;
  }
}

export function libraryTypeBadgeClass(type: string): string {
  switch (type) {
    case "public":
      return "badge-success";
    case "private":
      return "badge-error";
    case "semi-private":
      return "badge-warning";
    default:
      return "badge-ghost";
  }
}

export function needsLibraryConfig(definition: CardigannDefinition): boolean {
  if (definition.type === "public") {
    return false;
  }
  if (definition.type !== "private" && definition.type !== "semi-private") {
    return false;
  }
  const config = definition.config;
  if (config === null || config === undefined) {
    return true;
  }
  return typeof config === "object" && !Array.isArray(config) && Object.keys(config).length === 0;
}

/** `Health.health_result` details' version, when present. */
export function healthVersion(health: IndexerHealth | null | undefined): string | null {
  if (!health || typeof health.details !== "object" || health.details === null) {
    return null;
  }
  if (!("version" in health.details)) {
    return null;
  }
  const { version } = health.details;
  return typeof version === "string" && version !== "" ? version : null;
}

/** The indexers Prowlarr holds back right now; a lapsed pause is dropped (`active_paused/2`). */
export function pausedIndexers(
  health: IndexerHealth | null | undefined,
  now = Date.now(),
): PausedIndexer[] {
  const details = health?.details;
  if (!details || typeof details !== "object" || !("paused_indexers" in details)) {
    return [];
  }
  const paused = details.paused_indexers;
  return Array.isArray(paused)
    ? (paused as PausedIndexer[]).filter((p) => Date.parse(p.disabled_till) > now)
    : [];
}

/** `paused_remaining/2`: "<1m", "12m", "3h" or "1d". */
function pausedRemaining(t: Translate, till: string, now: number): string {
  const seconds = Math.floor((Date.parse(till) - now) / 1000);
  if (seconds < 60) {
    return t.pt("pause time left", "<1m");
  }
  if (seconds < 3600) {
    return t.pt("pause time left", "%{minutes}m", { minutes: Math.floor(seconds / 60) });
  }
  if (seconds < 86_400) {
    return t.pt("pause time left", "%{hours}h", { hours: Math.floor(seconds / 3600) });
  }
  return t.pt("pause time left", "%{days}d", { days: Math.floor(seconds / 86_400) });
}

/** `paused_list/1`: "Amber Tracker (12m left), Birch Tracker (3h left)". */
export function pausedList(t: Translate, paused: PausedIndexer[], now = Date.now()): string {
  return paused
    .map((p) =>
      t("%{name} (%{remaining} left)", {
        name: p.name,
        remaining: pausedRemaining(t, p.disabled_till, now),
      }),
    )
    .join(", ");
}

/** "2 indexers paused by Prowlarr: Amber Tracker (12m left), Birch Tracker (3h left)". */
export function pausedSummary(t: Translate, paused: PausedIndexer[], now = Date.now()): string {
  const heading = t.nt(
    "%{count} indexer paused by Prowlarr",
    "%{count} indexers paused by Prowlarr",
    paused.length,
  );
  return `${heading}: ${pausedList(t, paused, now)}`;
}

/**
 * `retest_flash/1`: "recovered" is claimed only when Prowlarr no longer lists
 * the indexer as paused, so the message never contradicts the row beside it.
 */
export function retestFlash(
  t: Translate,
  result: PausedIndexerRetest,
): { kind: "info" | "error"; text: string } {
  if (result.outcomes.length === 0) {
    return { kind: "info", text: t("No paused indexers to retest") };
  }
  const stillPaused = new Set(result.paused.map((p) => p.id));
  let recovered = true;
  const texts = result.outcomes.map(({ indexer, status, error }) => {
    const { name } = indexer;
    if (status !== "ok") {
      recovered = false;
      return t("%{name} still failing: %{message}", { name, message: error ?? "" });
    }
    if (stillPaused.has(indexer.id)) {
      recovered = false;
      return t("%{name} passed its test but Prowlarr still lists it as paused", { name });
    }
    return t("%{name} recovered", { name });
  });
  return { kind: recovered ? "info" : "error", text: texts.join(". ") };
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

export function healthScore(result: Pick<SearchResult, "seeders" | "leechers">): number {
  if (result.seeders === null || result.seeders === undefined) {
    return 0;
  }
  const leechers = result.leechers ?? 0;
  const total = result.seeders + leechers;
  if (total <= 0) {
    return 0;
  }
  if (result.seeders === 0) {
    return 0.1;
  }
  return Math.min(1, result.seeders / total + result.seeders / 100);
}

/** `SearchResult.info_page_url/1`: only absolute http(s) URLs without credential or download path segments. */
export function infoPageUrl(raw: string | null | undefined): string | null {
  if (!raw) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed) {
    return null;
  }
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    return null;
  }
  if (!url.hostname) {
    return null;
  }
  if (url.username !== "" || url.password !== "") {
    return null;
  }
  const segments = url.pathname.toLowerCase().split(/[/.]+/);
  const blocked = ["rss", "download", "dl", "passkey", "rsskey", "torrent_pass", "authkey"];
  if (segments.some((segment) => blocked.includes(segment))) {
    return null;
  }
  return trimmed;
}

export type QualityBadge = { text: string; color: string };

/** `MydiaWeb.SearchLive.QualityBadges.get_quality_badges/1`. */
export function qualityBadges(quality: ParsedQuality | null | undefined): QualityBadge[] {
  if (!quality) {
    return [];
  }
  const badges: QualityBadge[] = [];
  if (quality.resolution) {
    badges.push({ text: quality.resolution, color: "badge-primary" });
  }
  if (quality.source) {
    badges.push({ text: quality.source, color: "badge-secondary" });
  }
  if (quality.codec) {
    badges.push({ text: quality.codec, color: "badge-accent" });
  }
  if (quality.audio) {
    badges.push({ text: quality.audio, color: "badge-ghost" });
  }
  if (quality.hdr_format || quality.dolby_vision) {
    badges.push({ text: "HDR", color: "badge-warning" });
  }
  if (quality.proper) {
    badges.push({ text: "PROPER", color: "badge-success" });
  }
  if (quality.repack) {
    badges.push({ text: "REPACK", color: "badge-info" });
  }
  return badges;
}

/** `SearchResult.quality_description/1`, or null when there is no quality information. */
export function qualityDescription(quality: ParsedQuality | null | undefined): string | null {
  if (!quality) {
    return null;
  }
  const parts = [
    quality.resolution,
    quality.source,
    quality.codec,
    quality.audio,
    quality.hdr_format || quality.dolby_vision ? "HDR" : null,
    quality.proper ? "PROPER" : null,
    quality.repack ? "REPACK" : null,
  ].filter((part): part is string => Boolean(part));
  return parts.length > 0 ? parts.join(" ") : null;
}

/** `Mydia.Indexers.QualityParser.quality_score/1`. */
export function qualityScore(quality: ParsedQuality | null | undefined): number {
  if (!quality) {
    return 0;
  }
  return (
    resolutionScore(quality.resolution) +
    sourceScore(quality.source) +
    codecScore(quality.codec) +
    audioScore(quality.audio) +
    (quality.hdr_format || quality.dolby_vision ? 100 : 0) +
    (quality.proper ? 25 : 0) +
    (quality.repack ? 15 : 0)
  );
}

function resolutionScore(resolution: string | null | undefined): number {
  return (
    { "2160p": 1000, "1080p": 800, "720p": 600, "576p": 400, "480p": 300, "360p": 200 }[
      resolution ?? ""
    ] ?? 0
  );
}

function sourceScore(source: string | null | undefined): number {
  return (
    {
      REMUX: 500,
      BluRay: 450,
      "WEB-DL": 400,
      WEBRip: 350,
      HDTV: 300,
      DVDRip: 250,
      DVD: 200,
      SDTV: 150,
      PDTV: 150,
      Telecine: 100,
      Telesync: 75,
      Screener: 50,
      CAM: 25,
      Workprint: 25,
    }[source ?? ""] ?? 0
  );
}

function codecScore(codec: string | null | undefined): number {
  return (
    {
      x265: 150,
      "H.265": 150,
      AV1: 140,
      x264: 100,
      "H.264": 100,
      VP9: 80,
      XviD: 50,
      DivX: 40,
    }[codec ?? ""] ?? 0
  );
}

function audioScore(audio: string | null | undefined): number {
  if (!audio) {
    return 0;
  }
  const tier = audio.replace(/ \d\.\d$/, "");
  return (
    {
      "TrueHD Atmos": 200,
      "DTS:X": 190,
      TrueHD: 180,
      "DTS-HD MA": 170,
      "DTS-HD": 160,
      DTS: 150,
      "EAC3 Atmos": 150,
      EAC3: 140,
      "DD+": 130,
      AC3: 120,
      "DD 5.1": 120,
      AAC: 100,
      "DD 2.0": 90,
      MP3: 80,
      Opus: 100,
    }[tier] ?? 0
  );
}

export function resultTypeLabel(t: Translate, kind: ResultTypeKind): string {
  switch (kind) {
    case "movies":
      return t("Movies");
    case "series":
      return t("TV Series");
    default:
      return t("Unknown");
  }
}

export function resultTypeSourceHint(t: Translate, source: ResultTypeSource): string {
  switch (source) {
    case "category":
      return t("From indexer category");
    case "title":
      return t("Guessed from release title");
    default:
      return t("Type could not be detected");
  }
}

export function resultTypeBadgeClass(kind: ResultTypeKind): string {
  switch (kind) {
    case "movies":
      return "badge-primary";
    case "series":
      return "badge-secondary";
    default:
      return "badge-neutral";
  }
}

export function formatRatio(ratio: number): string {
  return Number.isInteger(ratio) ? ratio.toFixed(1) : String(ratio);
}

export function formatSeedTime(t: Translate, seconds: number): string {
  if (seconds < 60) {
    return t("%{count}s", { count: seconds });
  }
  if (seconds > 0 && seconds % 86_400 === 0) {
    return t("%{count}d", { count: Math.floor(seconds / 86_400) });
  }
  if (seconds > 0 && seconds % 3600 === 0) {
    return t("%{count}h", { count: Math.floor(seconds / 3600) });
  }
  return t("%{count}m", { count: Math.floor(seconds / 60) });
}

/** `TrackerTermsComponents.terms_summary/1`. */
export function termsSummary(t: Translate, terms: TrackerTerms | null | undefined): string {
  if (!terms) {
    return t("No seeding rules reported");
  }
  const parts: string[] = [];
  if (terms.private === true) {
    parts.push(t("Private"));
  }
  if (terms.private === false) {
    parts.push(t("Public"));
  }
  if (terms.minimum_ratio !== null && terms.minimum_ratio !== undefined) {
    parts.push(t("Ratio %{ratio}", { ratio: formatRatio(terms.minimum_ratio) }));
  }
  if (terms.minimum_seed_time !== null && terms.minimum_seed_time !== undefined) {
    parts.push(t("Seed %{time}", { time: formatSeedTime(t, terms.minimum_seed_time) }));
  }
  return parts.length > 0 ? parts.join(" · ") : t("No seeding rules reported");
}

/** `TrackerTermsComponents.limits_summary/1`. */
export function limitsSummary(t: Translate, rule: TrackerRule | null | undefined): string | null {
  if (!rule) {
    return null;
  }
  const parts: string[] = [];
  if (rule.grab_limit !== null && rule.grab_limit !== undefined) {
    parts.push(t("%{count} grabs/day", { count: rule.grab_limit }));
  }
  if (rule.query_limit !== null && rule.query_limit !== undefined) {
    parts.push(t("%{count} searches/day", { count: rule.query_limit }));
  }
  return parts.length > 0 ? parts.join(" · ") : null;
}

export function engineName(t: Translate, engine: CardigannEngineKind): string {
  return engine === "builtin" ? t("Built-in") : t("Prowlarr-based");
}

/** The engine that serves searches. While library indexers are disabled none runs, and the choice waits. */
export function shownEngine({
  enabled,
  active,
  desired,
}: CardigannEngineStatus): CardigannEngineKind {
  return enabled ? active : desired;
}

export function libraryTestFlash(
  t: Translate,
  result: {
    success: boolean;
    status: string;
    message: string;
    response_time_ms?: number | null;
    error?: string | null;
  },
) {
  if (result.success && result.status === "degraded") {
    return {
      kind: "error" as const,
      text: t("%{message} (%{ms}ms)", {
        message: serverText(result.message),
        ms: result.response_time_ms ?? 0,
      }),
    };
  }
  if (result.success) {
    return {
      kind: "info" as const,
      text: t("%{message} (%{ms}ms)", {
        message: serverText(result.message),
        ms: result.response_time_ms ?? 0,
      }),
    };
  }
  return {
    kind: "error" as const,
    text: t("%{message}: %{error}", {
      message: serverText(result.message),
      error: result.error ? serverText(result.error) : t("Unknown error"),
    }),
  };
}

/** `FlareSolverrMessages.test_flash/1`: what the row's and the modal's Test buttons report. */
export function flaresolverrTestFlash(t: Translate, result: FlareSolverrTestResult): Flash {
  if (result.status === "healthy") {
    return {
      kind: "info",
      text: t("FlareSolverr connection successful! Version: %{version}", {
        version: result.version ?? t("unknown"),
      }),
    };
  }
  return {
    kind: "error",
    text: t("FlareSolverr test failed: %{reason}", {
      reason: result.error ? serverText(result.error) : t("Unknown error"),
    }),
  };
}
