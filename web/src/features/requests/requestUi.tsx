import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { posterUrl } from "../../app/media";
import { getLocale, useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import type { MediaRequestView, MediaTypeFilter, RequestMediaType, RequestStatus, RequestUserView } from "./api";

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

export function formatRequestDate(t: T, iso: string | null | undefined): string {
  if (!iso) return t("N/A");
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return t("N/A");
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}

export function userDisplayLabel(t: T, user: RequestUserView | null | undefined): string {
  if (!user) return t("Unknown");
  return user.display_name || user.username || user.email || t("Unknown");
}

export function MediaTypeFilterSelect({
  value,
  onChange,
}: {
  value: MediaTypeFilter;
  onChange: (value: MediaTypeFilter) => void;
}) {
  const t = useT();
  return (
    <select
      aria-label={t("Filter by media type")}
      className="select select-bordered select-sm"
      value={value}
      onChange={(e) => onChange(e.target.value as MediaTypeFilter)}
    >
      <option value="all">{t.pt("selection", "All")}</option>
      <option value="movie">{t("Movie")}</option>
      <option value="tv_show">{t("TV Show")}</option>
    </select>
  );
}

// SIMPLIFIED(page:/requests): Detail modal displays stored request metadata, identifiers, and notes rather than fetching live TMDB/TVDB details from a relay endpoint.
export function RequestDetailModal({
  request,
  onClose,
  actions,
}: {
  request: MediaRequestView;
  onClose: () => void;
  actions?: ReactNode;
}) {
  const t = useT();
  return (
    <Modal id="request-detail-modal" title={request.title} onClose={onClose}>
      <div className="space-y-4">
        <div className="flex gap-4">
          <img
            src={requestPosterSrc(request)}
            alt=""
            className="w-24 shrink-0 rounded-lg aspect-[2/3] object-cover bg-base-300"
          />
          <div className="space-y-2 min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <span className={`badge badge-sm ${statusBadgeClass(request.status)}`}>
                {statusLabel(t, request.status)}
              </span>
              <span className="badge badge-sm badge-ghost">{mediaTypeLabel(t, request.media_type)}</span>
              {request.year != null && <span className="badge badge-sm badge-outline">{request.year}</span>}
            </div>
            {request.original_title && request.original_title !== request.title && (
              <p className="text-sm text-base-content/70">{request.original_title}</p>
            )}
            <div className="flex flex-wrap gap-2 text-xs text-base-content/70">
              {request.tmdb_id != null && <span className="badge badge-xs badge-outline">TMDB: {request.tmdb_id}</span>}
              {request.tvdb_id != null && <span className="badge badge-xs badge-outline">TVDB: {request.tvdb_id}</span>}
              {request.imdb_id && <span className="badge badge-xs badge-outline">IMDB: {request.imdb_id}</span>}
            </div>
            <p className="text-sm text-base-content/70">
              {t("Requested on %{date}", { date: formatRequestDate(t, request.inserted_at) })}
            </p>
          </div>
        </div>

        {request.requester_notes && (
          <div className="rounded-lg bg-base-200 p-3 text-sm">
            <div className="font-semibold text-xs text-base-content/70 mb-1">{t("Requester Notes")}</div>
            <p>{request.requester_notes}</p>
          </div>
        )}

        {request.rejection_reason && (
          <div className="alert alert-error text-sm">
            <span>{t("Reason: %{reason}", { reason: request.rejection_reason })}</span>
          </div>
        )}

        {request.admin_notes && (
          <div className="rounded-lg bg-base-200 p-3 text-sm">
            <span>{t("Admin notes: %{notes}", { notes: request.admin_notes })}</span>
          </div>
        )}

        <div className="modal-action flex-wrap">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Close")}
          </button>
          {request.media_item_id && (
            <Link to="/media/$id" params={{ id: request.media_item_id }} className="btn btn-primary">
              <Icon name="arrow-right-circle" className="h-4 w-4" />
              {t("View in Library")}
            </Link>
          )}
          {actions}
        </div>
      </div>
    </Modal>
  );
}
