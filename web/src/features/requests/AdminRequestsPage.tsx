import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal, check } from "../accounts/adminUi";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { Icon } from "../system/icons";
import {
  type ApproveRequestInput,
  type MediaRequestView,
  type MediaTypeFilter,
  type RejectRequestInput,
  type StatusFilter,
  adminRequestsQuery,
  approveRequest,
  rejectRequest,
  requestStatsQuery,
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
  userDisplayLabel,
} from "./requestUi";

type QualityProfileSummary = components["schemas"]["QualityProfileView"];

const STATUS_OPTIONS: StatusFilter[] = ["pending", "all", "approved", "rejected"];

function adminEmptyMessage(t: ReturnType<typeof useT>, status: StatusFilter): string {
  switch (status) {
    case "pending":
      return t("No pending requests at this time. Great job keeping up!");
    case "approved":
      return t("No Approved requests found.");
    case "rejected":
      return t("No Rejected requests found.");
    default:
      return t("No requests found.");
  }
}

function NameSentence({
  sentence,
  name,
  email,
}: {
  sentence: string;
  name: string;
  email?: string | null;
}) {
  const marker = "\uE000";
  const parts = sentence.split(marker);
  if (parts.length < 2) return <span>{sentence}</span>;
  return (
    <span>
      {parts[0]}
      {parts.slice(1).map((rest, idx) => (
        <span key={idx}>
          <strong title={email ?? undefined}>{name}</strong>
          {rest}
        </span>
      ))}
    </span>
  );
}

export function AdminRequestsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("pending");
  const [mediaTypeFilter, setMediaTypeFilter] = useState<MediaTypeFilter>("all");
  const [requesterFilter, setRequesterFilter] = useState<string | null>(null);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [detailRequest, setDetailRequest] = useState<MediaRequestView | null>(null);
  const [approving, setApproving] = useState<MediaRequestView | null>(null);
  const [rejecting, setRejecting] = useState<MediaRequestView | null>(null);

  useEffect(() => {
    document.title = `${t("Manage Requests")} · Mydia`;
  }, [t]);

  const requests = useQuery(adminRequestsQuery(statusFilter, mediaTypeFilter, requesterFilter));
  const stats = useQuery(requestStatsQuery());

  const refresh = () => queryClient.invalidateQueries({ queryKey: requestsKeys.all });

  const approveMutation = useMutation({
    mutationFn: ({ id, input }: { id: string; input: ApproveRequestInput }) => approveRequest(id, input),
    onSuccess: (updated) => {
      setApproving(null);
      setFlash({
        kind: "info",
        text: t("Request approved! %{title} has been added to the library.", { title: updated.title }),
      });
      void refresh();
    },
    onError: (err) => {
      const msg = err instanceof ApiFailure && err.message ? err.message : t("Failed to approve request");
      setFlash({ kind: "error", text: msg });
    },
  });

  const rejectMutation = useMutation({
    mutationFn: ({ id, input }: { id: string; input: RejectRequestInput }) => rejectRequest(id, input),
    onSuccess: () => {
      setRejecting(null);
      setFlash({ kind: "info", text: t("Request rejected successfully.") });
      void refresh();
    },
    onError: (err) => {
      const msg = err instanceof ApiFailure && err.message ? err.message : t("Failed to reject request");
      setFlash({ kind: "error", text: msg });
    },
  });

  const items = requests.data ?? [];
  const selectedUserStat = stats.data?.users.find((u) => u.user_id === requesterFilter);

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div className="flex items-center gap-3">
          <h1 id="admin-page-title" className="text-3xl font-bold">
            {t("Manage Requests")}
          </h1>
          {requests.data && <span className="badge badge-neutral">{items.length}</span>}
        </div>
      </div>

      <FlashBanner flash={flash} />

      {stats.data && (
        <section aria-labelledby="request-stats-title" className="space-y-3">
          <h2 id="request-stats-title" className="sr-only">
            {t("Request Statistics")}
          </h2>
          <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
            <StatCard title={t("Total")} value={stats.data.total} />
            <StatCard title={t.pt("request status", "Pending")} value={stats.data.pending} tone="text-warning" />
            <StatCard title={t.pt("request status", "Approved")} value={stats.data.approved} tone="text-success" />
            <StatCard title={t.pt("request status", "Rejected")} value={stats.data.rejected} tone="text-error" />
          </div>

          {stats.data.users.length > 0 && (
            <div className="rounded-lg bg-base-200 p-4">
              <div className="mb-2 flex items-center justify-between gap-2">
                <h3 className="text-sm font-semibold">{t("Requests by User")}</h3>
                {requesterFilter && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-xs"
                    onClick={() => setRequesterFilter(null)}
                  >
                    {t("All Users")}
                  </button>
                )}
              </div>
              <div className="flex flex-wrap gap-2">
                {stats.data.users.map((entry) => {
                  const active = requesterFilter === entry.user_id;
                  const label = userDisplayLabel(t, entry.user);
                  return (
                    <button
                      key={entry.user_id}
                      type="button"
                      aria-pressed={active}
                      className={`btn btn-sm ${active ? "btn-primary" : "btn-ghost bg-base-100"}`}
                      onClick={() => setRequesterFilter(active ? null : entry.user_id)}
                    >
                      <span>{label}</span>
                      <span className="badge badge-xs">{entry.total}</span>
                      {entry.pending > 0 && (
                        <span className="badge badge-xs badge-warning">{entry.pending}</span>
                      )}
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </section>
      )}

      <div className="flex flex-wrap items-center justify-between gap-4">
        <div role="tablist" aria-label={t("Filter requests by status")} className="tabs tabs-boxed">
          {STATUS_OPTIONS.map((option) => {
            const label =
              option === "pending"
                ? t.pt("request status", "Pending")
                : option === "all"
                  ? t.pt("selection", "All")
                  : option === "approved"
                    ? t.pt("request status", "Approved")
                    : t.pt("request status", "Rejected");
            return (
              <button
                key={option}
                type="button"
                role="tab"
                aria-selected={statusFilter === option}
                className={`tab ${statusFilter === option ? "tab-active" : ""}`}
                onClick={() => setStatusFilter(option)}
              >
                {label}
              </button>
            );
          })}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {selectedUserStat && (
            <button
              type="button"
              className="badge badge-primary gap-1 py-3 cursor-pointer"
              onClick={() => setRequesterFilter(null)}
            >
              {userDisplayLabel(t, selectedUserStat.user)} ×
            </button>
          )}
          <MediaTypeFilterSelect value={mediaTypeFilter} onChange={setMediaTypeFilter} />
        </div>
      </div>

      {requests.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {requests.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {!requests.isPending && !requests.isError && items.length === 0 && (
        <div className="rounded-lg bg-base-200 p-8 text-center text-base-content/70">
          {adminEmptyMessage(t, statusFilter)}
        </div>
      )}

      {items.length > 0 && (
        <div id="requests" className="space-y-3">
          {items.map((request) => {
            const detailable = isDetailable(request);
            const poster = requestPosterSrc(request);
            const requesterName = userDisplayLabel(t, request.requester);
            return (
              <div key={request.id} id={`request-${request.id}`} className="card bg-base-100 shadow-sm">
                <div className="card-body p-4">
                  <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
                    <div className="flex gap-3 min-w-0 flex-1">
                      {detailable ? (
                        <button
                          type="button"
                          onClick={() => setDetailRequest(request)}
                          aria-label={t("View details for %{title}", { title: request.title })}
                          className="w-10 shrink-0 overflow-hidden rounded transition hover:opacity-80 focus:outline-none focus:ring-2 focus:ring-primary"
                        >
                          <img
                            src={poster}
                            alt=""
                            loading="lazy"
                            className="aspect-[2/3] w-full bg-base-300 object-cover"
                          />
                        </button>
                      ) : (
                        <div className="w-10 shrink-0 overflow-hidden rounded">
                          <img
                            src={poster}
                            alt=""
                            loading="lazy"
                            className="aspect-[2/3] w-full bg-base-300 object-cover"
                          />
                        </div>
                      )}

                      <div className="min-w-0 flex-1 space-y-1">
                        <div className="flex flex-wrap items-center gap-2 font-semibold">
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
                            <span className="font-normal text-base-content/60">({request.year})</span>
                          )}
                        </div>

                        <div className="text-sm text-base-content/70">
                          <NameSentence
                            sentence={t("Requested by %{name} on %{date}", {
                              name: "\uE000",
                              date: formatRequestDate(t, request.inserted_at),
                            })}
                            name={requesterName}
                            email={request.requester?.email}
                          />
                        </div>

                        {request.requester_notes && (
                          <p className="text-xs text-base-content/70">{request.requester_notes}</p>
                        )}

                        <div className="flex flex-wrap items-center gap-1.5 pt-1">
                          <span className={`badge badge-sm badge-outline ${statusBadgeClass(request.status)}`}>
                            {statusLabel(t, request.status)}
                          </span>
                          <span className="badge badge-sm badge-outline">
                            {mediaTypeLabel(t, request.media_type)}
                          </span>
                          {request.tvdb_id != null && (
                            <span className="badge badge-sm badge-outline">TVDB: {request.tvdb_id}</span>
                          )}
                          {request.tmdb_id != null && (
                            <span className="badge badge-sm badge-outline">TMDB: {request.tmdb_id}</span>
                          )}
                        </div>

                        {request.status === "approved" && (
                          <div className="flex items-start gap-2 pt-2 text-sm text-success">
                            <Icon name="check-circle" className="mt-0.5 h-4 w-4 shrink-0" />
                            <div>
                              <div>
                                {request.approved_by ? (
                                  <NameSentence
                                    sentence={t("Approved by %{name} on %{date}", {
                                      name: "\uE000",
                                      date: formatRequestDate(t, request.approved_at),
                                    })}
                                    name={userDisplayLabel(t, request.approved_by)}
                                    email={request.approved_by.email}
                                  />
                                ) : (
                                  t("Approved automatically on %{date}", {
                                    date: formatRequestDate(t, request.approved_at),
                                  })
                                )}
                              </div>
                              {request.admin_notes && (
                                <div className="mt-1 text-xs">
                                  {t("Admin notes: %{notes}", { notes: request.admin_notes })}
                                </div>
                              )}
                            </div>
                          </div>
                        )}

                        {request.status === "rejected" && (
                          <div className="flex items-start gap-2 pt-2 text-sm text-error">
                            <Icon name="x-circle" className="mt-0.5 h-4 w-4 shrink-0" />
                            <div>
                              <div>
                                <NameSentence
                                  sentence={t("Rejected by %{name} on %{date}", {
                                    name: "\uE000",
                                    date: formatRequestDate(t, request.rejected_at),
                                  })}
                                  name={userDisplayLabel(t, request.approved_by)}
                                  email={request.approved_by?.email}
                                />
                              </div>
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
                    </div>

                    <div className="join shrink-0 self-start">
                      {detailable && (
                        <button
                          type="button"
                          className="btn btn-ghost btn-sm join-item"
                          title={t("Details")}
                          aria-label={t("Details")}
                          onClick={() => setDetailRequest(request)}
                        >
                          <Icon name="eye" className="h-4 w-4" />
                        </button>
                      )}
                      {request.status === "approved" && request.media_item_id && (
                        <Link
                          to="/media/$id"
                          params={{ id: request.media_item_id }}
                          className="btn btn-ghost btn-sm join-item"
                          title={t("View in Library")}
                          aria-label={t("View in Library")}
                        >
                          <Icon name="arrow-right-circle" className="h-4 w-4" />
                        </Link>
                      )}
                      {request.status === "pending" && (
                        <>
                          <button
                            type="button"
                            className="btn btn-success btn-sm join-item"
                            title={t("Approve")}
                            aria-label={t("Approve")}
                            onClick={() => setApproving(request)}
                          >
                            {t("Approve")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-error btn-sm join-item"
                            title={t("Reject")}
                            aria-label={t("Reject")}
                            onClick={() => setRejecting(request)}
                          >
                            {t("Reject")}
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {detailRequest && (
        <RequestDetailModal
          request={detailRequest}
          onClose={() => setDetailRequest(null)}
          actions={
            detailRequest.status === "pending" ? (
              <>
                <button
                  type="button"
                  className="btn btn-error"
                  onClick={() => {
                    const req = detailRequest;
                    setDetailRequest(null);
                    setRejecting(req);
                  }}
                >
                  {t("Reject")}
                </button>
                <button
                  type="button"
                  className="btn btn-success"
                  onClick={() => {
                    const req = detailRequest;
                    setDetailRequest(null);
                    setApproving(req);
                  }}
                >
                  {t("Approve")}
                </button>
              </>
            ) : undefined
          }
        />
      )}

      {approving && (
        <ApproveRequestModal
          request={approving}
          submitting={approveMutation.isPending}
          onClose={() => setApproving(null)}
          onSubmit={(input) => approveMutation.mutate({ id: approving.id, input })}
        />
      )}

      {rejecting && (
        <RejectRequestModal
          request={rejecting}
          submitting={rejectMutation.isPending}
          onClose={() => setRejecting(null)}
          onSubmit={(input) => rejectMutation.mutate({ id: rejecting.id, input })}
        />
      )}
    </div>
  );
}

function StatCard({ title, value, tone = "" }: { title: string; value: number; tone?: ReactNode }) {
  return (
    <div className="stat rounded-lg bg-base-200 p-3 sm:p-4">
      <div className="stat-title text-xs sm:text-sm">{title}</div>
      <div className={`stat-value text-xl ${String(tone)}`}>{value}</div>
    </div>
  );
}

// SIMPLIFIED(page:/admin/requests): Approval passes optional library_path_id, quality_profile_id, and monitored fields to POST /api/v1/requests/{id}/approve and does not block approval if no library paths are configured.
function ApproveRequestModal({
  request,
  submitting,
  onClose,
  onSubmit,
}: {
  request: MediaRequestView;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (input: ApproveRequestInput) => void;
}) {
  const t = useT();
  const me = useMe();
  const [libraryPathId, setLibraryPathId] = useState("");
  const [qualityProfileId, setQualityProfileId] = useState("");
  const [monitored, setMonitored] = useState(true);
  const [adminNotes, setAdminNotes] = useState("");

  const libraryPaths = useQuery({ ...libraryPathsQuery, retry: false });
  const qualityProfiles = useQuery({
    queryKey: ["admin", "quality", "profiles", "summary"] as const,
    queryFn: async (): Promise<QualityProfileSummary[]> => {
      const { data, error, response } = await api.GET("/api/v1/quality/profiles");
      check(response.ok, error);
      return data ?? [];
    },
    retry: false,
  });

  const matchingPaths = (libraryPaths.data ?? []).filter(
    (lp) => lp.type === "mixed" || lp.type === (request.media_type === "movie" ? "movies" : "series"),
  );
  const profiles = qualityProfiles.data ?? [];

  const preferredLibraryId =
    me.data?.preferences?.[
      request.media_type === "movie" ? "add_movie_library_path_id" : "add_series_library_path_id"
    ];
  const preferredLibrary =
    typeof preferredLibraryId === "string"
      ? matchingPaths.find((lp) => lp.id === preferredLibraryId)
      : undefined;

  useEffect(() => {
    if (!libraryPathId && matchingPaths.length > 0) {
      const def =
        preferredLibrary ??
        matchingPaths.find((lp) =>
          request.media_type === "movie" ? lp.default_for_movies : lp.default_for_series,
        ) ??
        matchingPaths[0];
      if (def) setLibraryPathId(def.id);
    }
  }, [libraryPathId, matchingPaths, preferredLibrary, request.media_type]);

  useEffect(() => {
    if (!qualityProfileId && profiles.length > 0) {
      const def = profiles.find((qp) => qp.is_default) ?? profiles[0];
      if (def) setQualityProfileId(def.id);
    }
  }, [qualityProfileId, profiles]);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    onSubmit({
      admin_notes: adminNotes.trim() || null,
      library_path_id: libraryPathId || null,
      quality_profile_id: qualityProfileId || null,
      monitored,
    });
  };

  return (
    <Modal id="approve-request-modal" title={t("Approve Request")} onClose={onClose}>
      <div className="alert alert-success mb-4">
        <Icon name="information-circle" className="h-5 w-5" />
        <div>
          <p className="font-semibold">{request.title}</p>
          <p className="text-sm">{t("This will create the media item in your library.")}</p>
        </div>
      </div>

      <form id="approve-form" onSubmit={handleSubmit} className="space-y-4">
        {matchingPaths.length > 0 && (
          <div className="form-control">
            <label className="label" htmlFor="approve-library-path">
              <span className="label-text font-semibold">{t("Library Path")}</span>
            </label>
            <select
              id="approve-library-path"
              className="select select-bordered w-full"
              value={libraryPathId}
              onChange={(e) => setLibraryPathId(e.target.value)}
            >
              {matchingPaths.map((lp) => (
                <option key={lp.id} value={lp.id}>
                  {lp.name} ({lp.path})
                </option>
              ))}
            </select>
          </div>
        )}

        {profiles.length > 0 && (
          <div className="form-control">
            <label className="label" htmlFor="approve-quality-profile">
              <span className="label-text font-semibold">{t("Quality Profile")}</span>
            </label>
            <select
              id="approve-quality-profile"
              className="select select-bordered w-full"
              value={qualityProfileId}
              onChange={(e) => setQualityProfileId(e.target.value)}
            >
              {profiles.map((qp) => (
                <option key={qp.id} value={qp.id}>
                  {qp.name}
                </option>
              ))}
            </select>
          </div>
        )}

        <label className="label cursor-pointer justify-start gap-3">
          <input
            type="checkbox"
            className="checkbox checkbox-sm"
            checked={monitored}
            onChange={(e) => setMonitored(e.target.checked)}
          />
          <span className="label-text">{t("Monitored")}</span>
        </label>

        <div className="form-control">
          <label className="label" htmlFor="approve-admin-notes">
            <span className="label-text font-semibold">{t("Admin Notes (Optional)")}</span>
          </label>
          <textarea
            id="approve-admin-notes"
            className="textarea textarea-bordered h-24 w-full"
            placeholder={t("Add any notes about this approval...")}
            value={adminNotes}
            onChange={(e) => setAdminNotes(e.target.value)}
          />
        </div>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-success" disabled={submitting}>
            {t("Approve & Add to Library")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function RejectRequestModal({
  request,
  submitting,
  onClose,
  onSubmit,
}: {
  request: MediaRequestView;
  submitting: boolean;
  onClose: () => void;
  onSubmit: (input: RejectRequestInput) => void;
}) {
  const t = useT();
  const [reason, setReason] = useState("");
  const [adminNotes, setAdminNotes] = useState("");

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    const trimmed = reason.trim();
    if (!trimmed) return;
    onSubmit({
      rejection_reason: trimmed,
      admin_notes: adminNotes.trim() || null,
    });
  };

  return (
    <Modal id="reject-request-modal" title={t("Reject Request")} onClose={onClose}>
      <div className="alert alert-error mb-4">
        <Icon name="information-circle" className="h-5 w-5" />
        <div>
          <p className="font-semibold">{request.title}</p>
          <p className="text-sm">{t("Please provide a reason for rejecting this request.")}</p>
        </div>
      </div>

      <form id="reject-form" onSubmit={handleSubmit} className="space-y-4">
        <div className="form-control">
          <label className="label" htmlFor="reject-reason">
            <span className="label-text font-semibold">{t("Rejection Reason")}</span>
            <span className="label-text-alt text-error">*</span>
          </label>
          <textarea
            id="reject-reason"
            className="textarea textarea-bordered h-24 w-full"
            placeholder={t("Explain why this request is being rejected...")}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            required
          />
        </div>

        <div className="form-control">
          <label className="label" htmlFor="reject-admin-notes">
            <span className="label-text font-semibold">{t("Admin Notes (Optional)")}</span>
          </label>
          <textarea
            id="reject-admin-notes"
            className="textarea textarea-bordered h-20 w-full"
            placeholder={t("Add any additional notes...")}
            value={adminNotes}
            onChange={(e) => setAdminNotes(e.target.value)}
          />
        </div>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-error" disabled={submitting || !reason.trim()}>
            {t("Reject Request")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
