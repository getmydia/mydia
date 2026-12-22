import type { components } from "../../../api/schema";
import type { useT } from "../../../i18n";
import { shortDate } from "../dateNames";
import { statusLabel } from "../PosterCard";

export type Detail = components["schemas"]["LibraryMediaDetail"];
export type Episode = components["schemas"]["LibraryEpisode"];
export type MediaFile = components["schemas"]["LibraryMediaFile"];
export type T = ReturnType<typeof useT>;

const RESOLUTION_RANK: Record<string, number> = {
  "480p": 1,
  "720p": 2,
  "1080p": 3,
  "2160p": 4,
  "4K": 4,
};

/** `Helpers.get_best_media_file/1`: the highest resolution, the first of equals. */
export function bestFile(files: MediaFile[]): MediaFile | undefined {
  const rank = (f: MediaFile) => RESOLUTION_RANK[f.resolution ?? ""] ?? 0;
  let best: MediaFile | undefined;
  for (const f of files) {
    if (!best || rank(f) > rank(best)) {
      best = f;
    }
  }
  return best;
}

/** `Helpers.flutter_player_url/3`: the web player, opened on one file. */
export function playerUrl(
  type: "movie" | "episode",
  id: string,
  fileId?: string,
  title?: string | null,
): string {
  const query = new URLSearchParams();
  if (title) {
    query.set("title", title);
  }
  if (fileId) {
    query.set("fileId", fileId);
  }
  const text = query.toString();
  return `/player/#/player/${type}/${id}${text ? `?${text}` : ""}`;
}

/** `MediaFile.display_name/1`. */
export function fileName(t: T, f: MediaFile): string {
  return (f.relative_path ?? f.path ?? "").split("/").pop() || t("Unknown file");
}

/** `AudioTrackComponents.shorten_codec/1`. */
export function shortenCodec(codec: string | null | undefined): string | null {
  if (!codec) {
    return null;
  }
  return codec
    .replace(/\s*\([^)]*\)/g, "")
    .replaceAll("Dolby Digital Plus", "DD+")
    .replaceAll("Dolby Digital", "DD")
    .replaceAll("DTS-HD MA", "DTS-MA");
}

/** `Formatters.format_relative_time_short/1`. */
export function relativeShort(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t.pt("relative time", "now");
  }
  if (diff < 3600) {
    return t("%{count}m", { count: Math.floor(diff / 60) });
  }
  if (diff < 86_400) {
    return t("%{count}h", { count: Math.floor(diff / 3600) });
  }
  if (diff < 2_592_000) {
    return t("%{count}d", { count: Math.floor(diff / 86_400) });
  }
  if (diff < 31_536_000) {
    return t("%{count}mo", { count: Math.floor(diff / 2_592_000) });
  }
  return t("%{count}y", { count: Math.floor(diff / 31_536_000) });
}

const DAY_MS = 86_400_000;

function airDateDetail(t: T, airDate: string | null | undefined, now: number): string {
  if (!airDate) {
    return t("Air date to be announced");
  }
  const today = Math.floor(now / DAY_MS);
  const days = Math.floor(Date.parse(`${airDate}T00:00:00Z`) / DAY_MS) - today;
  if (days <= 0) {
    return t.pt("download", "Missing");
  }
  if (days === 1) {
    return t("Airs tomorrow");
  }
  return days <= 7
    ? t.nt("Airs in %{count} day", "Airs in %{count} days", days)
    : t("Airs %{date}", { date: shortDate(t, airDate) });
}

/** `StatusLabels.episode_detail/1`. */
export function episodeDetail(t: T, e: Episode, now = Date.now()): string {
  const count = e.files.length;
  const quality = bestFile(e.files)?.resolution;
  let text: string;
  if (count > 0) {
    text = quality
      ? t.nt(
          "Downloaded (%{count} file • %{quality})",
          "Downloaded (%{count} files • %{quality})",
          count,
          { quality },
        )
      : t.nt("Downloaded (%{count} file)", "Downloaded (%{count} files)", count);
  } else if (e.status === "downloading") {
    text = statusLabel(t, { state: e.status, monitored: true });
  } else {
    text = airDateDetail(t, e.air_date, now);
  }
  return e.monitored ? text : t.pt("availability", "%{status} · Not monitored", { status: text });
}

/** `Helpers.episode_status_tooltip/1`: the status, then the files on disk. */
export function episodeTooltip(t: T, e: Episode): string {
  const status = episodeDetail(t, e);
  if (e.files.length === 0) {
    return status;
  }
  const names = e.files.map((f) => `• ${fileName(t, f)} (${f.resolution ?? "?"})`).join("\n");
  return `${status}\n\n${t("Files:")}\n${names}`;
}

/** `MydiaWeb.Languages`: the offered languages, in menu order. */
export const LANGUAGES: [string, string][] = [
  ["en", "English"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["zh", "Chinese"],
  ["hi", "Hindi"],
  ["ru", "Russian"],
  ["ar", "Arabic"],
  ["th", "Thai"],
  ["tr", "Turkish"],
  ["pl", "Polish"],
  ["nl", "Dutch"],
  ["sv", "Swedish"],
  ["da", "Danish"],
  ["no", "Norwegian"],
  ["fi", "Finnish"],
];

/** A language code's name, or the code itself when it is not offered. */
export const languageName = (code: string) =>
  LANGUAGES.find(([known]) => known === code)?.[1] ?? code;

/** `DownloadAudioComponents.choice_label/2`. */
export function audioChoiceLabel(t: T, choice: string, original: string | null): string {
  if (choice !== "original") {
    return languageName(choice);
  }
  return original
    ? t("Original (%{language})", { language: languageName(original) })
    : t("Original");
}

export const AVAILABILITY_LEVELS = ["announced", "in_cinemas", "released"] as const;

/** `MinimumAvailabilityLabels.label/1`. */
export function availabilityLabel(t: T, level: string): string {
  return (
    { announced: t("Announced"), in_cinemas: t("In cinemas"), released: t("Released") }[level] ??
    level
  );
}
