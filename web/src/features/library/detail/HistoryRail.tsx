import { useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { useMe } from "../../../app/auth";
import { registerEventInvalidations } from "../../../app/events";
import { useT } from "../../../i18n";
import { formatDisplayDateTime, timeDisplayFor } from "../../downloads/format";
import { Icon } from "../../system/icons";
import { detail, eventTitle, presentation } from "../../system/presentation";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { formatFileSize } from "../PosterCard";
import { relativeShort, type T } from "./model";

type ActivityEvent = components["schemas"]["ActivityView"];

const VISIBLE = 5;
const historyKey = [...libraryKey, "history"] as const;

registerEventInvalidations("activity.created", [[...historyKey]]);

/** The item's events (`load_timeline_events/2`), without the metadata enrichment noise. */
export const historyQuery = (id: string) => ({
  queryKey: [...historyKey, id] as const,
  queryFn: async (): Promise<ActivityEvent[]> => {
    const { data, error } = await api.GET("/api/v1/system/activity", {
      params: { query: { media_item: id } },
    });
    if (error || !data) {
      throw new Error("could not load the item's history", { cause: error });
    }
    return data.items.filter((e) => {
      const reason = (e.metadata as Record<string, unknown>).reason;
      return !(
        e.type === "media_item.updated" &&
        typeof reason === "string" &&
        reason.includes("Metadata enriched")
      );
    });
  },
});

const text = (v: unknown) => (typeof v === "string" && v !== "" ? v : null);

/** `Formatters.format_download_quality/1`. */
function downloadQuality(t: T, quality: unknown): string {
  const q = (quality && typeof quality === "object" ? quality : {}) as Record<string, unknown>;
  return (
    [text(q.resolution), text(q.source), q.hdr ? "HDR" : null].filter(Boolean).join(" ") ||
    t("Unknown")
  );
}

/** `Formatters.format_metadata_for_display/1`. */
function EventBadges({ event }: { event: ActivityEvent }) {
  const t = useT();
  const m = event.metadata as Record<string, unknown>;
  if (event.type === "download.initiated" || event.type === "download.completed") {
    const nested = m.download_metadata as Record<string, unknown> | null | undefined;
    const quality = m.quality ?? nested?.quality;
    const indexer = text(m.indexer);
    return quality || indexer ? (
      <div className="mt-1 flex flex-wrap gap-1">
        {Boolean(quality) && (
          <span className="badge badge-primary badge-xs">{downloadQuality(t, quality)}</span>
        )}
        {indexer && <span className="badge badge-outline badge-xs">{indexer}</span>}
      </div>
    ) : null;
  }
  if (event.type === "media_file.imported") {
    const resolution = text(m.resolution);
    return resolution || typeof m.size === "number" ? (
      <div className="mt-1 flex flex-wrap gap-1">
        {resolution && <span className="badge badge-primary badge-xs">{resolution}</span>}
        {typeof m.size === "number" && (
          <span className="badge badge-ghost badge-xs">{formatFileSize(m.size)}</span>
        )}
      </div>
    ) : null;
  }
  const error = event.type === "download.failed" ? text(m.error_message) : null;
  return error ? (
    <div className="mt-1 line-clamp-2 w-full text-xs text-error">
      <HeroIcon name="exclamation-circle" className="inline h-3 w-3" /> {error}
    </div>
  ) : null;
}

/** `TimelineComponents.timeline_section/1`. */
export function HistorySection({ events }: { events: ActivityEvent[] }) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const display = timeDisplayFor(
    useMe().data?.preferences as Record<string, unknown> | null | undefined,
  );
  const shown = expanded ? events : events.slice(0, VISIBLE);
  const hidden = Math.max(events.length - VISIBLE, 0);
  return (
    <section id="timeline-section" className="card mb-4 bg-base-200 shadow-lg md:mb-6">
      <div className="card-body p-4 md:p-6">
        <h2 className="card-title mb-3 text-lg md:mb-4 md:text-xl">{t("History")}</h2>
        <div className="relative">
          <div className="absolute top-0 bottom-0 left-4 w-0.5 bg-base-content/15" />
          <ul className="flex flex-col gap-3">
            {shown.map((event) => {
              const p = presentation(event);
              const title = eventTitle(t, event);
              const description = detail(event) ?? t("Event occurred");
              return (
                <li key={event.id} className="relative flex items-start gap-3">
                  <div className="z-10 flex h-8 w-8 shrink-0 items-center justify-center rounded-full border-2 border-base-content/20 bg-base-100">
                    <Icon name={p.icon} className={`h-4 w-4 ${p.color}`} />
                  </div>
                  <div className="min-w-0 flex-1 pt-0.5">
                    <div className="flex items-baseline justify-between gap-2">
                      <span className="truncate text-sm font-semibold" title={title}>
                        {title}
                      </span>
                      <time
                        dateTime={event.inserted_at}
                        className="shrink-0 text-xs whitespace-nowrap text-base-content/50"
                        title={formatDisplayDateTime(event.inserted_at, display)}
                      >
                        {relativeShort(t, event.inserted_at)}
                      </time>
                    </div>
                    <div className="truncate text-xs text-base-content/70" title={description}>
                      {description}
                    </div>
                    <EventBadges event={event} />
                  </div>
                </li>
              );
            })}
          </ul>
        </div>
        {hidden > 0 && (
          <button
            id="timeline-toggle"
            type="button"
            aria-expanded={expanded}
            className="btn btn-ghost btn-sm mt-2 -mb-1 justify-start self-start"
            onClick={() => setExpanded(!expanded)}
          >
            {expanded ? t("Show less") : t("Show %{count} more", { count: hidden })}
          </button>
        )}
      </div>
    </section>
  );
}
