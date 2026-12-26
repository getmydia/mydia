import { posterUrl } from "../../app/media";
import { formatDisplay, type TimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import type { Item } from "../metadata/DiscoverParts";
import { Hero } from "../small_admin/Hero";
import { AppLink } from "../small_admin/kit";
import type { MediaRequestView, RequestMediaType, RequestStatus, RequestUserView } from "./api";

type T = ReturnType<typeof useT>;

export function statusBadgeClass(status: RequestStatus | string): string {
  switch (status) {
    case "pending":
      return "badge-warning";
    case "approved":
      return "badge-success";
    case "rejected":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

export function statusLabel(t: T, status: RequestStatus | string): string {
  switch (status) {
    case "pending":
      return t("Pending Review");
    case "approved":
      return t("Approved");
    case "rejected":
      return t("Rejected");
    default:
      return t("Unknown");
  }
}

export function mediaTypeLabel(t: T, mediaType: RequestMediaType | string): string {
  switch (mediaType) {
    case "movie":
      return t("Movie");
    case "tv_show":
      return t("TV Show");
    default:
      return mediaType;
  }
}

export function requestPosterSrc(request: MediaRequestView): string {
  return posterUrl(request.poster_url ?? request.poster_path, "w185");
}

export function isDetailable(request: MediaRequestView): boolean {
  return request.tmdb_id != null || request.tvdb_id != null;
}

export function formatRequestDate(
  t: T,
  iso: string | null | undefined,
  display: TimeDisplay,
): string {
  if (!iso) {
    return t("N/A");
  }
  return formatDisplay(iso, "datetime", display);
}

export function userDisplayLabel(t: T, user: RequestUserView | null | undefined): string {
  if (!user) {
    return t("Unknown");
  }
  return user.display_name || user.username || user.email || t("Unknown");
}

/** `MediaRequestHelpers.to_search_result/1`: the request as the title popup's item (TMDB wins). */
export function requestItem(request: MediaRequestView): Item | null {
  const id = request.tmdb_id ?? request.tvdb_id;
  if (id == null) {
    return null;
  }
  return {
    provider: request.tmdb_id != null ? "tmdb" : "tvdb",
    provider_id: String(id),
    id,
    media_type: request.media_type,
    title: request.title,
    original_title: request.original_title,
    year: request.year,
    poster_path: request.poster_url ?? request.poster_path,
    genre_ids: [],
    origin_country: [],
    ignored: false,
    library_item_id: request.media_item_id,
  };
}

/**
 * The title popup's buttons for a request. They replace Add to Library, which would add the title
 * without the choices the approval form offers.
 */
export function RequestDetailActions({
  request,
  onClose,
  onApprove,
  onReject,
}: {
  request: MediaRequestView;
  onClose: () => void;
  /** Left out where the viewer cannot decide on requests. */
  onApprove?: () => void;
  onReject?: () => void;
}) {
  const t = useT();
  const pending = request.status === "pending";
  return (
    <>
      <button type="button" className="btn btn-ghost" onClick={onClose}>
        {t("Close")}
      </button>
      {request.media_item_id && (
        <AppLink to={`/media/${request.media_item_id}`} className="btn btn-primary">
          <Hero name="arrow-top-right-on-square" className="w-4 h-4" /> {t("View in Library")}
        </AppLink>
      )}
      {pending && onReject && (
        <button
          type="button"
          className="btn btn-error"
          onClick={() => {
            onClose();
            onReject();
          }}
        >
          <Hero name="x-mark" className="w-4 h-4" /> {t("Reject")}
        </button>
      )}
      {pending && onApprove && (
        <button
          type="button"
          className="btn btn-success"
          onClick={() => {
            onClose();
            onApprove();
          }}
        >
          <Hero name="check" className="w-4 h-4" /> {t("Approve")}
        </button>
      )}
    </>
  );
}
