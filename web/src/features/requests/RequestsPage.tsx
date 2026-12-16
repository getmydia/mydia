import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal, failureText } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type CreateRequestInput,
  type MediaRequestView,
  type MediaTypeFilter,
  type RequestMediaType,
  type StatusFilter,
  cancelRequest,
  createRequest,
  myRequestsQuery,
  requestsKeys,
} from "./api";
import {
  MediaTypeFilterSelect,
  RequestDetailModal,
  formatRequestDate,
  isDetailable,
  mediaTypeLabel,
  requestPosterSrc,
  statusBadgeClass,
  statusLabel,
} from "./requestUi";

const STATUS_TABS: StatusFilter[] = ["all", "pending", "approved", "rejected"];

function emptyFilterMessage(t: ReturnType<typeof useT>, status: StatusFilter): string {
  switch (status) {
    case "pending":
      return t("No Pending Review requests found.");
    case "approved":
      return t("No Approved requests found.");
    case "rejected":
      return t("No Rejected requests found.");
    default:
      return t("You haven't submitted any requests yet. Start by searching for media to request!");
  }
}

export function RequestsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [mediaTypeFilter, setMediaTypeFilter] = useState<MediaTypeFilter>("all");
  const [flash, setFlash] = useState<Flash | null>(null);
  const [detailRequest, setDetailRequest] = useState<MediaRequestView | null>(null);
  const [showCreateModal, setShowCreateModal] = useState(false);
  const [canceling, setCanceling] = useState<MediaRequestView | null>(null);

  useEffect(() => {
    document.title = `${t("My Requests")} · Mydia`;
  }, [t]);

  const requests = useQuery(myRequestsQuery(statusFilter, mediaTypeFilter));

  const refresh = () => queryClient.invalidateQueries({ queryKey: requestsKeys.all });

  const createMutation = useMutation({
    mutationFn: (input: CreateRequestInput) => createRequest(input),
    onSuccess: (created) => {
      setShowCreateModal(false);
      setFlash({ kind: "info", text: t("Request submitted for %{title}", { title: created.title }) });
      void refresh();
    },
    onError: (err) => {
      const msg = failureText(
        err,
        {
          "A request for this title is already pending": t("A request for this title is already pending"),
          "Title is already in the library": t("Title is already in the library"),
        },
        err instanceof ApiFailure && err.message ? err.message : t("Failed to submit request"),
      );
      setFlash({ kind: "error", text: msg });
    },
  });

  const cancelMutation = useMutation({
    mutationFn: (id: string) => cancelRequest(id),
    onSuccess: () => {
      setCanceling(null);
      setFlash({ kind: "info", text: t("Request cancelled") });
      void refresh();
    },
    onError: (err) => {
      setCanceling(null);
      const msg = err instanceof ApiFailure && err.message ? err.message : t("Failed to cancel request");
      setFlash({ kind: "error", text: msg });
    },
  });

  const items = requests.data ?? [];

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 id="my-requests-heading" className="text-3xl font-bold">
            {t("My Requests")}
          </h1>
          <p className="mt-1 text-base-content/70">{t("View the status of your media requests")}</p>
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className="btn btn-primary btn-sm" onClick={() => setShowCreateModal(true)}>
            <Icon name="plus-circle" className="h-4 w-4" />
            {t("New Request")}
          </button>
          <Link to="/discover" className="btn btn-outline btn-sm">
            <Icon name="magnifying-glass" className="h-4 w-4" />
            {t("Request Movie")}
          </Link>
          <Link to="/discover" search={{ type: "tv_show" }} className="btn btn-outline btn-sm">
            <Icon name="magnifying-glass" className="h-4 w-4" />
            {t("Request Series")}
          </Link>
        </div>
      </div>

      <FlashBanner flash={flash} />

      <div className="flex flex-wrap items-center justify-between gap-4">
        <div role="tablist" aria-label={t("Filter requests by status")} className="tabs tabs-border">
          {STATUS_TABS.map((tab) => {
            const label =
              tab === "all"
                ? t("All")
                : tab === "pending"
                  ? t("Pending")
                  : tab === "approved"
                    ? t("Approved")
                    : t("Rejected");
            return (
              <button
                key={tab}
                type="button"
                role="tab"
                aria-selected={statusFilter === tab}
                className={`tab ${statusFilter === tab ? "tab-active" : ""}`}
                onClick={() => setStatusFilter(tab)}
              >
                {label}
              </button>
            );
          })}
        </div>

        <MediaTypeFilterSelect value={mediaTypeFilter} onChange={setMediaTypeFilter} />
      </div>

      {requests.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {requests.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {!requests.isPending && !requests.isError && items.length === 0 && (
        <div className="py-12 text-center">
          <Icon name="inbox" className="mx-auto mb-4 h-16 w-16 text-base-content/30" />
          <h3 className="mb-2 text-lg font-semibold">{t("No requests found")}</h3>
          <p className="mb-6 text-base-content/70">{emptyFilterMessage(t, statusFilter)}</p>
          <div className="flex flex-wrap justify-center gap-2">
            <button type="button" className="btn btn-primary" onClick={() => setShowCreateModal(true)}>
              <Icon name="plus-circle" className="h-5 w-5" />
              {t("New Request")}
            </button>
            <Link to="/discover" className="btn btn-outline">
              {t("Request Movie")}
            </Link>
            <Link to="/discover" search={{ type: "tv_show" }} className="btn btn-outline">
              {t("Request Series")}
            </Link>
          </div>
        </div>
      )}

      {items.length > 0 && (
        <div id="my-requests-list" className="space-y-4">
          {items.map((request) => {
            const detailable = isDetailable(request);
            const poster = requestPosterSrc(request);
            return (
              <div key={request.id} id={`request-${request.id}`} className="card bg-base-100 shadow-lg">
                <div className="card-body">
                  <div className="flex gap-4">
                    {detailable ? (
                      <button
                        type="button"
                        onClick={() => setDetailRequest(request)}
                        aria-label={t("View details for %{title}", { title: request.title })}
                        className="w-16 shrink-0 overflow-hidden rounded-lg transition hover:opacity-80 focus:outline-none focus:ring-2 focus:ring-primary md:w-24"
                      >
                        <img
                          src={poster}
                          alt=""
                          loading="lazy"
                          className="aspect-[2/3] w-full bg-base-300 object-cover"
                        />
                      </button>
                    ) : (
                      <div className="w-16 shrink-0 overflow-hidden rounded-lg md:w-24">
                        <img
                          src={poster}
                          alt=""
                          loading="lazy"
                          className="aspect-[2/3] w-full bg-base-300 object-cover"
                        />
                      </div>
                    )}

                    <div className="min-w-0 flex-1">
                      <h3 className="card-title flex-wrap">
                        {detailable ? (
                          <button
                            type="button"
                            onClick={() => setDetailRequest(request)}
                            className="link link-hover text-left"
                          >
                            {request.title}
                          </button>
                        ) : (
                          <span>{request.title}</span>
                        )}
                        {request.year != null && (
                          <span className="font-normal text-base-content/70">({request.year})</span>
                        )}
                      </h3>

                      <div className="mt-1 flex flex-wrap items-center gap-2">
                        <span className={`badge badge-sm ${statusBadgeClass(request.status)}`}>
                          {statusLabel(t, request.status)}
                        </span>
                        <span className="badge badge-sm badge-ghost">{mediaTypeLabel(t, request.media_type)}</span>
                      </div>

                      <div className="mt-4 space-y-2 text-sm">
                        <div className="flex items-center gap-2 text-base-content/70">
                          <Icon name="calendar" className="h-4 w-4" />
                          <span>{t("Requested on %{date}", { date: formatRequestDate(t, request.inserted_at) })}</span>
                        </div>
                        {request.requester_notes && (
                          <p className="text-xs text-base-content/70">{request.requester_notes}</p>
                        )}
                        {request.status === "approved" && (
                          <div className="flex items-start gap-2 text-success">
                            <Icon name="check-circle" className="mt-0.5 h-4 w-4 shrink-0" />
                            <div>
                              <div>{t("Approved on %{date}", { date: formatRequestDate(t, request.approved_at) })}</div>
                              {request.admin_notes && (
                                <div className="mt-1 text-xs">
                                  {t("Admin notes: %{notes}", { notes: request.admin_notes })}
                                </div>
                              )}
                            </div>
                          </div>
                        )}
                        {request.status === "rejected" && (
                          <div className="flex items-start gap-2 text-error">
                            <Icon name="x-circle" className="mt-0.5 h-4 w-4 shrink-0" />
                            <div>
                              <div>{t("Rejected on %{date}", { date: formatRequestDate(t, request.rejected_at) })}</div>
                              {request.rejection_reason && (
                                <div className="mt-1 text-xs">
                                  {t("Reason: %{reason}", { reason: request.rejection_reason })}
                                </div>
                              )}
                              {request.admin_notes && (
                                <div className="mt-1 text-xs">
                                  {t("Admin notes: %{notes}", { notes: request.admin_notes })}
                                </div>
                              )}
                            </div>
                          </div>
                        )}
                      </div>

                      <div className="card-actions mt-4">
                        {request.status === "approved" && request.media_item_id && (
                          <Link
                            to="/media/$id"
                            params={{ id: request.media_item_id }}
                            className="btn btn-success btn-sm"
                          >
                            <Icon name="arrow-right-circle" className="h-4 w-4" />
                            {t("View in Library")}
                          </Link>
                        )}
                        {request.status === "pending" && (
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm text-error"
                            onClick={() => setCanceling(request)}
                          >
                            <Icon name="x-circle" className="h-4 w-4" />
                            {t("Cancel Request")}
                          </button>
                        )}
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {detailRequest && <RequestDetailModal request={detailRequest} onClose={() => setDetailRequest(null)} />}

      {showCreateModal && (
        <NewRequestModal
          submitting={createMutation.isPending}
          onClose={() => setShowCreateModal(false)}
          onSubmit={(input) => createMutation.mutate(input)}
        />
      )}

      {canceling && (
        <Modal id="cancel-request-modal" title={t("Cancel Request")} onClose={() => setCanceling(null)}>
          <p className="text-sm">
            {t("Are you sure you want to cancel your request for %{title}?", { title: canceling.title })}
          </p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setCanceling(null)}>
              {t("Keep Request")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={cancelMutation.isPending}
              onClick={() => cancelMutation.mutate(canceling.id)}
            >
              {t("Confirm Cancel")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function NewRequestModal({
  submitting,
  onClose,
  onSubmit,
}: {
  submitting: boolean;
  onClose: () => void;
  onSubmit: (input: CreateRequestInput) => void;
}) {
  const t = useT();
  const [title, setTitle] = useState("");
  const [mediaType, setMediaType] = useState<RequestMediaType>("movie");
  const [year, setYear] = useState("");
  const [tmdbId, setTmdbId] = useState("");
  const [notes, setNotes] = useState("");

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmedTitle = title.trim();
    if (!trimmedTitle) return;
    const parsedYear = year.trim() ? Number.parseInt(year.trim(), 10) : null;
    const parsedTmdb = tmdbId.trim() ? Number.parseInt(tmdbId.trim(), 10) : null;
    onSubmit({
      title: trimmedTitle,
      media_type: mediaType,
      year: parsedYear != null && Number.isFinite(parsedYear) ? parsedYear : null,
      tmdb_id: parsedTmdb != null && Number.isFinite(parsedTmdb) ? parsedTmdb : null,
      requester_notes: notes.trim() || null,
    });
  };

  return (
    <Modal id="new-request-modal" title={t("New Request")} onClose={onClose}>
      <form onSubmit={handleSubmit} className="space-y-4">
        <div className="form-control">
          <label className="label" htmlFor="new-request-title">
            <span className="label-text font-semibold">{t("Title")}</span>
          </label>
          <input
            id="new-request-title"
            type="text"
            className="input input-bordered w-full"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            required
          />
        </div>

        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <div className="form-control">
            <label className="label" htmlFor="new-request-type">
              <span className="label-text font-semibold">{t("Media Type")}</span>
            </label>
            <select
              id="new-request-type"
              className="select select-bordered w-full"
              value={mediaType}
              onChange={(e) => setMediaType(e.target.value as RequestMediaType)}
            >
              <option value="movie">{t("Movie")}</option>
              <option value="tv_show">{t("TV Show")}</option>
            </select>
          </div>
          <div className="form-control">
            <label className="label" htmlFor="new-request-year">
              <span className="label-text font-semibold">{t("Year")}</span>
            </label>
            <input
              id="new-request-year"
              type="number"
              className="input input-bordered w-full"
              value={year}
              onChange={(e) => setYear(e.target.value)}
            />
          </div>
        </div>

        <div className="form-control">
          <label className="label" htmlFor="new-request-tmdb">
            <span className="label-text font-semibold">{t("TMDB ID (Optional)")}</span>
          </label>
          <input
            id="new-request-tmdb"
            type="number"
            className="input input-bordered w-full"
            value={tmdbId}
            onChange={(e) => setTmdbId(e.target.value)}
          />
        </div>

        <div className="form-control">
          <label className="label" htmlFor="new-request-notes">
            <span className="label-text font-semibold">{t("Notes (Optional)")}</span>
          </label>
          <textarea
            id="new-request-notes"
            className="textarea textarea-bordered h-20 w-full"
            value={notes}
            onChange={(e) => setNotes(e.target.value)}
          />
        </div>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={submitting || !title.trim()}>
            {t("Submit Request")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
