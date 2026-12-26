import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { check, errorText } from "../accounts/adminUi";
import { useTitles } from "../metadata/titles";
import { WebhookLine } from "../plugins/PluginSuggestion";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { generalQuery } from "../settings/SettingsPage";
import { AdminPage } from "../small_admin/AdminPage";
import { Hero } from "../small_admin/Hero";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  RowAction,
  RowActionLink,
  RowActions,
  SegmentedControl,
} from "../small_admin/kit";
import {
  type ApproveRequestInput,
  adminRequestsQuery,
  approveRequest,
  type MediaRequestView,
  type RejectRequestInput,
  rejectRequest,
  requestsKeys,
  type StatusFilter,
} from "./api";
import {
  formatRequestDate,
  isDetailable,
  mediaTypeLabel,
  RequestDetailActions,
  requestItem,
  requestPosterSrc,
  statusBadgeClass,
  statusLabel,
  userDisplayLabel,
} from "./requestUi";

type QualityProfileSummary = components["schemas"]["QualityProfileView"];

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

/** `user_sentence/1`: a translated sentence with the user's name in `<strong>` (email as tooltip). */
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
  const [lead, ...rest] = sentence.split(marker);
  return (
    <>
      {lead}
      {rest.map((segment, idx) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: segments of one translated sentence split at the name marker; their position is their identity
        <span key={idx}>
          <strong title={email ?? undefined}>{name}</strong>
          {segment}
        </span>
      ))}
    </>
  );
}

/** `AdminRequestsLive`: approve or reject media requests. */
export function AdminRequestsPage() {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const me = useMe();
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("pending");
  const titles = useTitles({ recommend: false });
  const [approving, setApproving] = useState<MediaRequestView | null>(null);
  const [rejecting, setRejecting] = useState<MediaRequestView | null>(null);

  const requests = useQuery(adminRequestsQuery(statusFilter, "all", null));

  const refresh = () => queryClient.invalidateQueries({ queryKey: requestsKeys.all });

  const approveMutation = useMutation({
    mutationFn: ({ id, input }: { id: string; input: ApproveRequestInput }) =>
      approveRequest(id, input),
    onSuccess: (updated) => {
      setApproving(null);
      showFlash({
        kind: "info",
        text: t("Request approved! %{title} has been added to the library.", {
          title: updated.title,
        }),
      });
      void refresh();
    },
    onError: (err) => {
      const msg = errorText(err, t("Failed to approve request"));
      showFlash({ kind: "error", text: msg });
    },
  });

  const rejectMutation = useMutation({
    mutationFn: ({ id, input }: { id: string; input: RejectRequestInput }) =>
      rejectRequest(id, input),
    onSuccess: () => {
      setRejecting(null);
      showFlash({ kind: "info", text: t("Request rejected successfully.") });
      void refresh();
    },
    onError: (err) => {
      const msg = errorText(err, t("Failed to reject request"));
      showFlash({ kind: "error", text: msg });
    },
  });

  const items = requests.data ?? [];

  const showDetails = (request: MediaRequestView) => {
    const item = requestItem(request);
    if (item) {
      titles.openTitleWith(item, (close) => (
        <RequestDetailActions
          request={request}
          onClose={close}
          onApprove={() => setApproving(request)}
          onReject={() => setRejecting(request)}
        />
      ));
    }
  };

  return (
    <AdminPage page="requests" count={requests.data ? items.length : undefined}>
      {me.data && <WebhookLine user={me.data} />}
      <SegmentedControl<StatusFilter>
        id="requests-status-filter"
        value={statusFilter}
        label={t("Filter requests by status")}
        onChange={setStatusFilter}
        options={[
          { value: "pending", label: t.pt("request status", "Pending") },
          { value: "all", label: t.pt("selection", "All") },
          { value: "approved", label: t.pt("request status", "Approved") },
          { value: "rejected", label: t.pt("request status", "Rejected") },
        ]}
      />

      {requests.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {requests.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {!requests.isPending && !requests.isError && (
        <AdminList
          id="requests"
          items={items}
          empty={adminEmptyMessage(t, statusFilter)}
          row={(request) => (
            <RequestRow
              key={request.id}
              request={request}
              display={display}
              onDetails={() => showDetails(request)}
              onApprove={() => setApproving(request)}
              onReject={() => setRejecting(request)}
            />
          )}
        />
      )}

      {titles.dialogs}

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
    </AdminPage>
  );
}

function RequestRow({
  request,
  display,
  onDetails,
  onApprove,
  onReject,
}: {
  request: MediaRequestView;
  display: ReturnType<typeof useTimeDisplay>;
  onDetails: () => void;
  onApprove: () => void;
  onReject: () => void;
}) {
  const t = useT();
  const detailable = isDetailable(request);
  const img = (
    <img
      src={requestPosterSrc(request)}
      alt=""
      loading="lazy"
      className="w-full aspect-[2/3] object-cover bg-base-300"
    />
  );
  const marker = "\uE000";
  return (
    <AdminRow
      id={`request-${request.id}`}
      title={
        <>
          {detailable ? (
            <>
              <button
                type="button"
                onClick={onDetails}
                aria-label={t("View details for %{title}", { title: request.title })}
                className="shrink-0 w-10 rounded overflow-hidden transition hover:opacity-80 focus:outline-none focus:ring-2 focus:ring-primary"
              >
                {img}
              </button>
              <button type="button" onClick={onDetails} className="link link-hover text-left">
                {request.title}
              </button>
            </>
          ) : (
            <>
              <div className="shrink-0 w-10 rounded overflow-hidden">{img}</div>
              <span>{request.title}</span>
            </>
          )}
          {request.year != null && (
            <span className="font-normal text-base-content/60">({request.year})</span>
          )}
        </>
      }
      descriptor={
        <NameSentence
          sentence={t("Requested by %{name} on %{date}", {
            name: marker,
            date: formatRequestDate(t, request.inserted_at, display),
          })}
          name={userDisplayLabel(t, request.requester)}
          email={request.requester?.email}
        />
      }
      details={<RequestOutcome request={request} display={display} />}
      badges={
        <>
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
        </>
      }
      actions={
        <RowActions>
          {detailable && <RowAction icon="eye" title={t("Details")} onClick={onDetails} />}
          {request.status === "approved" && request.media_item_id && (
            <RowActionLink
              to={`/media/${request.media_item_id}`}
              icon="arrow-top-right-on-square"
              title={t("View in Library")}
            />
          )}
          {request.status === "pending" && (
            <RowAction icon="check" title={t("Approve")} onClick={onApprove} />
          )}
          {request.status === "pending" && (
            <RowAction icon="x-mark" title={t("Reject")} destructive onClick={onReject} />
          )}
        </RowActions>
      }
    />
  );
}

function RequestOutcome({
  request,
  display,
}: {
  request: MediaRequestView;
  display: ReturnType<typeof useTimeDisplay>;
}) {
  const t = useT();
  const marker = "\uE000";
  if (request.status === "approved") {
    return (
      <div className="flex items-start gap-2 text-success">
        <Hero name="check-circle" className="w-4 h-4 mt-0.5" />
        <div>
          <div>
            {request.approved_by ? (
              <NameSentence
                sentence={t("Approved by %{name} on %{date}", {
                  name: marker,
                  date: formatRequestDate(t, request.approved_at, display),
                })}
                name={userDisplayLabel(t, request.approved_by)}
                email={request.approved_by.email}
              />
            ) : (
              t("Approved automatically on %{date}", {
                date: formatRequestDate(t, request.approved_at, display),
              })
            )}
          </div>
          {request.admin_notes && (
            <div className="text-xs mt-1">
              {t("Admin notes: %{notes}", { notes: request.admin_notes })}
            </div>
          )}
        </div>
      </div>
    );
  }
  if (request.status === "rejected") {
    return (
      <div className="flex items-start gap-2 text-error">
        <Hero name="x-circle" className="w-4 h-4 mt-0.5" />
        <div>
          <div>
            <NameSentence
              sentence={t("Rejected by %{name} on %{date}", {
                name: marker,
                date: formatRequestDate(t, request.rejected_at, display),
              })}
              name={userDisplayLabel(t, request.approved_by)}
              email={request.approved_by?.email}
            />
          </div>
          {request.rejection_reason && (
            <div className="text-xs mt-1">
              {t("Reason: %{reason}", { reason: request.rejection_reason })}
            </div>
          )}
          {request.admin_notes && (
            <div className="text-xs mt-1">
              {t("Admin notes: %{notes}", { notes: request.admin_notes })}
            </div>
          )}
        </div>
      </div>
    );
  }
  return null;
}

type SeasonMonitoring = "all" | "first" | "future" | "none";

const asBool = (value: unknown) => (typeof value === "boolean" ? value : undefined);

const asSeasonMonitoring = (value: unknown): SeasonMonitoring | undefined =>
  value === "all" || value === "first" || value === "future" || value === "none"
    ? value
    : undefined;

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
  const prefs = (me.data?.preferences ?? {}) as Record<string, unknown>;
  const [libraryPathId, setLibraryPathId] = useState("");
  const [qualityProfileId, setQualityProfileId] = useState("");
  const [pickedMonitored, setMonitored] = useState<boolean>();
  const [pickedSeasonMonitoring, setSeasonMonitoring] = useState<SeasonMonitoring>();
  const [pickedSearchOnAdd, setSearchOnAdd] = useState<boolean>();
  const [adminNotes, setAdminNotes] = useState("");

  // As the server's `AddDefaults`: the admin's choice here, their preference,
  // the instance setting, then the hard fallback.
  const settings = useQuery({ ...generalQuery, retry: false });
  const instance = (key: string) =>
    settings.data?.categories.flatMap((c) => c.rows).find((row) => row.key === key)?.value;
  const monitored =
    pickedMonitored ??
    asBool(prefs.add_monitored) ??
    asBool(instance("media.monitor_by_default")) ??
    true;
  const seasonMonitoring =
    pickedSeasonMonitoring ??
    asSeasonMonitoring(prefs.add_season_monitoring) ??
    asSeasonMonitoring(instance("media.default_season_monitoring")) ??
    "all";
  const searchOnAdd =
    pickedSearchOnAdd ??
    asBool(prefs.add_search_on_add) ??
    asBool(instance("media.auto_search_on_add")) ??
    true;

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
    (lp) =>
      lp.type === "mixed" || lp.type === (request.media_type === "movie" ? "movies" : "series"),
  );
  const libraryName = (lp: (typeof matchingPaths)[number]) => lp.name?.trim() || lp.path;
  /** The name alone; the path only tells libraries sharing a name apart. */
  const libraryLabel = (lp: (typeof matchingPaths)[number]) => {
    const name = libraryName(lp);
    const shared = matchingPaths.filter((other) => libraryName(other) === name).length > 1;
    return shared && name !== lp.path ? `${name} (${lp.path})` : name;
  };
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
      if (def) {
        setLibraryPathId(def.id);
      }
    }
  }, [libraryPathId, matchingPaths, preferredLibrary, request.media_type]);

  useEffect(() => {
    if (!qualityProfileId && profiles.length > 0) {
      const def =
        profiles.find((qp) => qp.id === prefs.add_quality_profile_id) ??
        profiles.find((qp) => qp.is_default) ??
        profiles[0];
      if (def) {
        setQualityProfileId(def.id);
      }
    }
  }, [qualityProfileId, profiles, prefs.add_quality_profile_id]);

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault();
    onSubmit({
      admin_notes: adminNotes.trim() || null,
      library_path_id: libraryPathId || null,
      quality_profile_id: qualityProfileId || null,
      monitored,
      ...(request.media_type === "tv_show" ? { season_monitoring: seasonMonitoring } : {}),
      search_on_add: searchOnAdd,
    });
  };

  return (
    <AdminModal
      id="approve-request-modal"
      icon="check-circle"
      title={t("Approve Request")}
      onClose={onClose}
    >
      <div className="alert alert-success mb-4">
        <Hero name="information-circle" className="w-5 h-5" />
        <div>
          <p className="font-semibold">{request.title}</p>
          <p className="text-sm">{t("This will create the media item in your library.")}</p>
        </div>
      </div>

      <form id="approve-form" onSubmit={handleSubmit}>
        <div className="form-control mb-4">
          <label className="label" htmlFor="approve-library-path">
            <span className="label-text font-semibold">{t("Library")}</span>
            <span className="label-text-alt text-error">*</span>
          </label>
          {matchingPaths.length === 0 ? (
            <div className="alert alert-warning">
              <Hero name="exclamation-triangle" className="w-5 h-5" />
              <span>
                {t("No library paths configured. Please configure a library path first.")}
              </span>
            </div>
          ) : (
            <select
              id="approve-library-path"
              className="select select-bordered"
              value={libraryPathId}
              onChange={(e) => setLibraryPathId(e.target.value)}
              required
            >
              <option value="">{t("Select a library...")}</option>
              {matchingPaths.map((lp) => (
                <option key={lp.id} value={lp.id}>
                  {libraryLabel(lp)}
                </option>
              ))}
            </select>
          )}
        </div>

        <div className="form-control mb-4">
          <label className="label" htmlFor="approve-quality-profile">
            <span className="label-text font-semibold">{t("Quality Profile")}</span>
          </label>
          <select
            id="approve-quality-profile"
            className="select select-bordered"
            value={qualityProfileId}
            onChange={(e) => setQualityProfileId(e.target.value)}
          >
            <option value="">{t("Use server default")}</option>
            {profiles.map((qp) => (
              <option key={qp.id} value={qp.id}>
                {qp.name}
              </option>
            ))}
          </select>
        </div>

        <div className="form-control mb-4">
          <label className="label cursor-pointer justify-start gap-4 whitespace-normal">
            <input
              type="checkbox"
              className="toggle toggle-primary"
              checked={monitored}
              onChange={(e) => setMonitored(e.target.checked)}
            />
            <div>
              <span className="label-text font-semibold">
                {request.media_type === "movie"
                  ? t("Monitor this movie")
                  : t("Monitor this series")}
              </span>
              <p className="text-xs text-base-content/60">
                {t("Automatically search for and download new releases")}
              </p>
            </div>
          </label>
        </div>

        {request.media_type === "tv_show" && (
          <div className="form-control mb-4">
            <label className="label" htmlFor="approve-season-monitoring">
              <span className="label-text font-semibold">{t("Season Monitoring")}</span>
            </label>
            <select
              id="approve-season-monitoring"
              className="select select-bordered"
              value={seasonMonitoring}
              onChange={(e) => setSeasonMonitoring(e.target.value as SeasonMonitoring)}
            >
              <option value="all">{t("Monitor All Seasons")}</option>
              <option value="first">{t("Monitor First Season Only")}</option>
              <option value="future">{t("Monitor Future Seasons")}</option>
              <option value="none">{t("Don't Monitor Any Seasons")}</option>
            </select>
          </div>
        )}

        <div className="form-control mb-4">
          <label className="label cursor-pointer justify-start gap-4 whitespace-normal">
            <input
              type="checkbox"
              className="toggle toggle-primary"
              aria-label={t("Search on Add")}
              checked={searchOnAdd}
              onChange={(e) => setSearchOnAdd(e.target.checked)}
            />
            <div>
              <span className="label-text font-semibold">{t("Search on Add")}</span>
              <p className="text-xs text-base-content/60">
                {t("Trigger an immediate search for this media after adding")}
              </p>
            </div>
          </label>
        </div>

        <div className="form-control mb-4">
          <label className="label" htmlFor="approve-admin-notes">
            <span className="label-text font-semibold">{t("Admin Notes (Optional)")}</span>
          </label>
          <textarea
            id="approve-admin-notes"
            className="textarea textarea-bordered h-24"
            placeholder={t("Add any notes about this approval...")}
            value={adminNotes}
            onChange={(e) => setAdminNotes(e.target.value)}
          />
        </div>

        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="submit"
            className="btn btn-success"
            disabled={submitting || settings.isPending || matchingPaths.length === 0}
          >
            <Hero name="check" className="w-5 h-5" /> {t("Approve & Add to Library")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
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
    if (!trimmed) {
      return;
    }
    onSubmit({
      rejection_reason: trimmed,
      admin_notes: adminNotes.trim() || null,
    });
  };

  return (
    <AdminModal
      id="reject-request-modal"
      icon="x-circle"
      title={t("Reject Request")}
      onClose={onClose}
      tone="error"
    >
      <div className="alert alert-error mb-4">
        <Hero name="information-circle" className="w-5 h-5" />
        <div>
          <p className="font-semibold">{request.title}</p>
          <p className="text-sm">{t("Please provide a reason for rejecting this request.")}</p>
        </div>
      </div>

      <form id="reject-form" onSubmit={handleSubmit}>
        <div className="form-control mb-4">
          <label className="label" htmlFor="reject-reason">
            <span className="label-text font-semibold">{t("Rejection Reason")}</span>
            <span className="label-text-alt text-error">*</span>
          </label>
          <textarea
            id="reject-reason"
            className="textarea textarea-bordered h-24"
            placeholder={t("Explain why this request is being rejected...")}
            value={reason}
            onChange={(e) => setReason(e.target.value)}
            required
          />
        </div>

        <div className="form-control mb-4">
          <label className="label" htmlFor="reject-admin-notes">
            <span className="label-text font-semibold">{t("Admin Notes (Optional)")}</span>
          </label>
          <textarea
            id="reject-admin-notes"
            className="textarea textarea-bordered h-20"
            placeholder={t("Add any additional notes...")}
            value={adminNotes}
            onChange={(e) => setAdminNotes(e.target.value)}
          />
        </div>

        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-error" disabled={submitting || !reason.trim()}>
            <Hero name="x-mark" className="w-5 h-5" /> {t("Reject Request")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}
