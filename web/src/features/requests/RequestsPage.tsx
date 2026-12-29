import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { useTitles } from "../metadata/titles";
import { Hero } from "../small_admin/Hero";
import { AppLink } from "../small_admin/kit";
import { type MediaRequestView, myRequestsQuery, type StatusFilter } from "./api";
import {
  formatRequestDate,
  isDetailable,
  mediaTypeLabel,
  RequestDetailActions,
  requestItem,
  requestPosterSrc,
  statusBadgeClass,
  statusLabel,
} from "./requestUi";
import { useSeeRequests } from "./updates";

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

/** `MyRequestsLive`: the signed-in user's own requests. */
export function RequestsPage() {
  const t = useT();
  const display = useTimeDisplay();
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const titles = useTitles({ recommend: false });

  useEffect(() => {
    document.title = `${t("My Requests")} · Mydia`;
  }, [t]);

  const requests = useQuery(myRequestsQuery(statusFilter, "all"));
  const items = requests.data ?? [];
  const isNew = useSeeRequests(statusFilter === "all" ? requests.data : undefined);

  const showDetails = (request: MediaRequestView) => {
    const item = requestItem(request);
    if (item) {
      titles.openTitleWith(item, (close) => (
        <RequestDetailActions request={request} onClose={close} />
      ));
    }
  };

  const tabLabel = (tab: StatusFilter) =>
    tab === "all"
      ? t("All")
      : tab === "pending"
        ? t("Pending")
        : tab === "approved"
          ? t("Approved")
          : t("Rejected");

  return (
    <div>
      <div className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6">
        <div>
          <h1 id="my-requests-heading" className="text-3xl font-bold">
            {t("My Requests")}
          </h1>
          <p className="text-base-content/70 mt-1">{t("View the status of your media requests")}</p>
        </div>
        <div className="flex gap-2 max-sm:flex-wrap">
          <AppLink to="/discover?type=movie" className="btn btn-primary btn-sm">
            <Hero name="plus" className="w-4 h-4" /> {t("Request Movie")}
          </AppLink>
          <AppLink to="/discover?type=tv_show" className="btn btn-primary btn-sm">
            <Hero name="plus" className="w-4 h-4" /> {t("Request Series")}
          </AppLink>
        </div>
      </div>

      <div role="tablist" className="tabs tabs-border mb-6">
        {STATUS_TABS.map((tab) => (
          <button
            key={tab}
            type="button"
            role="tab"
            className={`tab ${statusFilter === tab ? "tab-active" : ""}`}
            onClick={() => setStatusFilter(tab)}
          >
            {tabLabel(tab)}
          </button>
        ))}
      </div>

      {requests.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {requests.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {!requests.isPending && !requests.isError && items.length === 0 && (
        <div className="text-center py-12">
          <Hero name="inbox" className="w-16 h-16 mx-auto text-base-content/30 mb-4" />
          <h3 className="text-lg font-semibold mb-2">{t("No requests found")}</h3>
          <p className="text-base-content/70 mb-6">{emptyFilterMessage(t, statusFilter)}</p>
          <div className="flex gap-2 justify-center max-sm:flex-wrap">
            <AppLink to="/discover?type=movie" className="btn btn-primary">
              <Hero name="plus" className="w-5 h-5" /> {t("Request Movie")}
            </AppLink>
            <AppLink to="/discover?type=tv_show" className="btn btn-primary">
              <Hero name="plus" className="w-5 h-5" /> {t("Request Series")}
            </AppLink>
          </div>
        </div>
      )}

      {items.length > 0 && (
        <div id="my-requests-list" className="space-y-4">
          {items.map((request) => (
            <RequestCard
              key={request.id}
              request={request}
              isNew={isNew(request)}
              onSelect={() => showDetails(request)}
              display={display}
            />
          ))}
        </div>
      )}

      {titles.dialogs}
    </div>
  );
}

function RequestCard({
  request,
  isNew,
  onSelect,
  display,
}: {
  request: MediaRequestView;
  isNew: boolean;
  onSelect: () => void;
  display: ReturnType<typeof useTimeDisplay>;
}) {
  const t = useT();
  const detailable = isDetailable(request);
  const poster = requestPosterSrc(request);
  const img = (
    <img
      src={poster}
      alt=""
      loading="lazy"
      className="w-full aspect-[2/3] object-cover bg-base-300"
    />
  );
  return (
    <div className="card bg-base-100 shadow-lg" id={`request-${request.id}`}>
      <div className="card-body">
        <div className="flex gap-4">
          {detailable ? (
            <button
              type="button"
              onClick={onSelect}
              aria-label={t("View details for %{title}", { title: request.title })}
              className="shrink-0 w-16 md:w-24 rounded-lg overflow-hidden transition hover:opacity-80 focus:outline-none focus:ring-2 focus:ring-primary"
            >
              {img}
            </button>
          ) : (
            <div className="shrink-0 w-16 md:w-24 rounded-lg overflow-hidden">{img}</div>
          )}

          <div className="flex-1 min-w-0">
            <h3 className="card-title">
              {detailable ? (
                <button type="button" onClick={onSelect} className="link link-hover text-left">
                  {request.title}
                </button>
              ) : (
                <span>{request.title}</span>
              )}
              {request.year != null && (
                <span className="text-base-content/70 font-normal">({request.year})</span>
              )}
            </h3>

            <div className="flex flex-wrap items-center gap-2 mt-1">
              <span className={`badge badge-sm ${statusBadgeClass(request.status)}`}>
                {statusLabel(t, request.status)}
              </span>
              {isNew && (
                <span className="badge badge-sm badge-primary">
                  {t.pt("request decided since the last visit", "New")}
                </span>
              )}
              <span className="badge badge-sm badge-ghost">
                {mediaTypeLabel(t, request.media_type)}
              </span>
            </div>

            <div className="mt-4 space-y-2 text-sm">
              <div className="flex items-center gap-2 text-base-content/70">
                <Hero name="calendar" className="w-4 h-4" />
                <span>
                  {t("Requested on %{date}", {
                    date: formatRequestDate(t, request.inserted_at, display),
                  })}
                </span>
              </div>
              {request.status === "approved" && (
                <div className="flex items-start gap-2 text-success">
                  <Hero name="check-circle" className="w-4 h-4 mt-0.5" />
                  <div>
                    <div>
                      {t("Approved on %{date}", {
                        date: formatRequestDate(t, request.approved_at, display),
                      })}
                    </div>
                    {request.admin_notes && (
                      <div className="text-xs mt-1">
                        {t("Admin notes: %{notes}", { notes: request.admin_notes })}
                      </div>
                    )}
                  </div>
                </div>
              )}
              {request.status === "rejected" && (
                <div className="flex items-start gap-2 text-error">
                  <Hero name="x-circle" className="w-4 h-4 mt-0.5" />
                  <div>
                    <div>
                      {t("Rejected on %{date}", {
                        date: formatRequestDate(t, request.rejected_at, display),
                      })}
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
              )}
            </div>

            {request.status === "approved" && request.media_item_id && (
              <div className="card-actions mt-4">
                <AppLink to={`/media/${request.media_item_id}`} className="btn btn-sm btn-success">
                  <Hero name="arrow-top-right-on-square" className="w-4 h-4" />{" "}
                  {t("View in Library")}
                </AppLink>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
