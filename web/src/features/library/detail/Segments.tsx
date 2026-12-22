import { useMutation, useQuery } from "@tanstack/react-query";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { answer, useRefreshLibrary } from "./request";

type T = ReturnType<typeof useT>;
type Span = components["schemas"]["LibrarySegmentSpan"];

/** What the seasons' skip segments read as; nothing is asked for while the item has no files. */
export function useSegments(itemId: string, enabled: boolean) {
  return useQuery({
    queryKey: [...libraryKey, "segments", itemId],
    enabled,
    queryFn: () =>
      answer(api.GET("/api/v1/library/items/{id}/segments", { params: { path: { id: itemId } } })),
  }).data;
}

function state(t: T, value: string): { label: string; cls: string } {
  switch (value) {
    case "detected":
      return { label: t.pt("segment detection", "Detected"), cls: "badge-success" };
    case "partial":
      return { label: t.pt("segment detection", "Partial"), cls: "badge-warning" };
    case "not_found":
      return { label: t.pt("segment detection", "Not found"), cls: "badge-ghost" };
    case "failed":
      return { label: t.pt("segment detection", "Failed"), cls: "badge-error" };
    default:
      return { label: t.pt("segment detection", "Pending"), cls: "badge-ghost" };
  }
}

function clock(ms: number): string {
  const seconds = Math.floor(ms / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The median span; when only some files carry one, how many do. */
function span(t: T, value: Span | null | undefined, total: number): string {
  if (!value) {
    return "-";
  }
  const text = t("%{start} to %{stop}", {
    start: clock(value.start_ms),
    stop: clock(value.end_ms),
  });
  return value.files >= total
    ? text
    : t("%{span} (%{files} of %{total})", { span: text, files: value.files, total });
}

/** `SegmentComponents.segment_status_row/1`. */
export function SegmentRow({
  itemId,
  season,
  status,
  canEdit,
}: {
  itemId: string;
  season: number;
  status: components["schemas"]["LibrarySeasonSegments"] | undefined;
  canEdit: boolean;
}) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const reanalyze = useMutation({
    mutationFn: () =>
      answer(
        api.POST("/api/v1/library/items/{id}/seasons/{season}/segments", {
          params: { path: { id: itemId, season } },
        }),
      ),
    onSuccess: () => {
      flash("info", t("Season %{number} queued for segment re-analysis", { number: season }));
      refresh();
    },
    onError: () => flash("error", t("An error occurred")),
  });
  const { label, cls } = state(t, status?.state ?? "pending");
  const files = status?.files ?? 0;
  return (
    <div
      id={`segment-status-season-${season}`}
      className="mb-3 flex flex-wrap items-center gap-2 text-xs"
    >
      <span className="text-base-content/60">{t("Skip segments")}</span>
      <span id={`segment-state-season-${season}`} className={`badge badge-sm ${cls}`}>
        {label}
      </span>
      <span id={`segment-intro-season-${season}`} className="text-base-content/60">
        {t("Intro %{span}", { span: span(t, status?.intro, files) })}
      </span>
      <span id={`segment-credits-season-${season}`} className="text-base-content/60">
        {t("Credits %{span}", { span: span(t, status?.credits, files) })}
      </span>
      {status?.sources.map((source) => (
        <span key={source} className="badge badge-ghost badge-sm">
          {source}
        </span>
      ))}
      {canEdit && (
        <div
          className="ml-auto sm:tooltip sm:tooltip-bottom"
          data-tip={t("Re-analyze skip segments")}
        >
          <button
            id={`segment-reanalyze-season-${season}`}
            type="button"
            className="btn btn-ghost btn-xs"
            disabled={reanalyze.isPending}
            onClick={() => reanalyze.mutate()}
          >
            <HeroIcon name="arrow-path" className="h-3 w-3" /> {t("Re-analyze")}
          </button>
        </div>
      )}
    </div>
  );
}

/** `SegmentComponents.segment_unavailable_note/1`: once, instead of a row per season. */
export function SegmentsUnavailable() {
  const t = useT();
  return (
    <div
      id="segment-detection-unavailable"
      className="flex items-center gap-1 text-xs text-base-content/60"
    >
      <HeroIcon name="information-circle" className="h-4 w-4" />
      {t("Detection unavailable: chromaprint not installed")}
    </div>
  );
}
