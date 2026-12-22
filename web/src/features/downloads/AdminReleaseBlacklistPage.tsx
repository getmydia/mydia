import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useMe } from "../../app/auth";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner } from "../accounts/adminUi";
import { AdminTable, RowAction } from "./AdminList";
import { AdminPage } from "./AdminPage";
import {
  BLACKLIST_PAGE_SIZE,
  blacklistQuery,
  blockBlacklistForever,
  deleteBlacklist,
  downloadsKeys,
  type ReleaseBlacklistView,
} from "./api";
import { failureReasonLabel, formatDisplayDateTime, timeDisplayFor } from "./format";
import { HeroIcon } from "./heroIcons";

function errorText(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

/** `/admin/release-blacklist` (`AdminReleaseBlacklistLive.Index`). */
export function AdminReleaseBlacklistPage() {
  const t = useT();
  const me = useMe();
  const display = timeDisplayFor(me.data?.preferences);
  const queryClient = useQueryClient();
  const [failureReason, setFailureReason] = useState("");
  const [page, setPage] = useState(1);
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Release Blacklist")} · Mydia`;
  }, [t]);

  const list = useQuery(blacklistQuery(failureReason, page));
  const data = list.data;
  const rows = data?.data ?? [];
  const total = data?.total ?? 0;
  const totalPages = total > 0 ? Math.max(1, Math.ceil(total / BLACKLIST_PAGE_SIZE)) : 1;

  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: [...downloadsKeys.all, "release-blacklist"] });

  const blockForever = useMutation({
    mutationFn: (row: ReleaseBlacklistView) => blockBlacklistForever(row.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Release will be blocked forever.") });
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Failed to update blacklist row.")) });
      void refresh();
    },
  });

  const remove = useMutation({
    mutationFn: (row: ReleaseBlacklistView) => deleteBlacklist(row.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Release removed from blacklist.") });
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Blacklist row not found.")) });
      void refresh();
    },
  });

  const changeReason = (value: string) => {
    setFailureReason(value);
    setPage(1);
  };

  const expiresLabel = (row: ReleaseBlacklistView) => {
    if (row.expires_at == null) {
      return t("forever");
    }
    if (new Date(row.expires_at).getTime() < Date.now()) {
      return t("expired");
    }
    return formatDisplayDateTime(row.expires_at, display);
  };

  return (
    <AdminPage page="release_blacklist" count={data ? total : null}>
      <FlashBanner flash={flash} />

      <p id="blacklist-ttl-note" className="text-sm text-base-content/70">
        {t(
          "Releases that failed to download are temporarily blocked so the next search avoids them.",
        )}{" "}
        {t(
          'Default TTL is 30 days. Use "Block Forever" to make a block permanent, or "Remove" to lift it immediately.',
        )}
      </p>

      <div className="flex flex-col md:flex-row md:items-end gap-4">
        <form
          id="blacklist-filter-form"
          className="flex flex-col sm:flex-row gap-2 sm:items-end flex-1"
        >
          <label className="form-control w-full sm:max-w-xs">
            <span className="label label-text">{t("Failure reason")}</span>
            <select
              name="failure_reason"
              id="failure-reason-filter"
              className="select select-bordered"
              value={failureReason}
              onChange={(e) => changeReason(e.target.value)}
            >
              <option value="">{t.pt("selection", "All")}</option>
              {(data?.failure_reasons ?? []).map((reason) => (
                <option key={reason} value={reason}>
                  {failureReasonLabel(t, reason)}
                </option>
              ))}
            </select>
          </label>
          {failureReason !== "" && (
            <button
              type="button"
              id="clear-filter-btn"
              className="btn btn-ghost btn-sm"
              onClick={() => changeReason("")}
            >
              {t("Clear filter")}
            </button>
          )}
        </form>
        <div className="text-sm text-base-content/70">
          {t.nt("Showing %{shown} of %{count} row", "Showing %{shown} of %{count} rows", total, {
            shown: rows.length,
            count: total,
          })}
        </div>
      </div>

      {list.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load release blacklist")}</span>
          <button type="button" className="btn btn-sm" onClick={() => void list.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {data && (
        <AdminTable
          id="blacklist"
          rows={rows}
          rowId={(row) => `blacklist-row-${row.id}`}
          empty={t("No releases are currently blacklisted.")}
          cols={[
            {
              label: t("Title"),
              className: "font-mono text-xs break-all sm:break-normal sm:max-w-md sm:truncate",
              render: (row) => <span title={row.title}>{row.title}</span>,
            },
            { label: t("Indexer"), render: (row) => row.indexer },
            {
              label: "GUID",
              className: "font-mono text-xs break-all sm:break-normal sm:max-w-xs sm:truncate",
              render: (row) => <span title={row.redacted_guid}>{row.redacted_guid}</span>,
            },
            {
              label: t("Reason"),
              render: (row) => (
                <span
                  className="badge badge-warning badge-sm max-sm:shrink max-sm:min-w-0 max-sm:whitespace-normal max-sm:text-left"
                  title={row.failure_reason}
                >
                  {failureReasonLabel(t, row.failure_reason)}
                </span>
              ),
            },
            {
              label: t("Added"),
              className: "text-xs",
              render: (row) => formatDisplayDateTime(row.inserted_at, display),
            },
            {
              label: t("Expires"),
              className: "text-xs",
              render: (row) => (
                <span
                  className={
                    row.expires_at == null ? "badge badge-error badge-sm" : "text-base-content/80"
                  }
                >
                  {expiresLabel(row)}
                </span>
              ),
            },
          ]}
          action={(row) => (
            <>
              {row.expires_at != null && (
                <RowAction
                  id={`block-forever-${row.id}`}
                  icon="lock-closed"
                  title={t("Block forever")}
                  onClick={() => {
                    if (window.confirm(t("Block this release forever?"))) {
                      blockForever.mutate(row);
                    }
                  }}
                />
              )}
              <RowAction
                id={`remove-${row.id}`}
                icon="trash"
                title={t("Remove")}
                destructive
                onClick={() => {
                  if (window.confirm(t("Remove this release from the blacklist?"))) {
                    remove.mutate(row);
                  }
                }}
              />
            </>
          )}
        />
      )}

      {total > BLACKLIST_PAGE_SIZE && (
        <div className="flex items-center justify-between">
          <button
            type="button"
            id="prev-page-btn"
            className="btn btn-sm btn-ghost"
            disabled={page <= 1}
            onClick={() => setPage((p) => Math.max(1, p - 1))}
          >
            <HeroIcon name="chevron-left" className="w-4 h-4" /> {t("Previous")}
          </button>
          <span className="text-sm text-base-content/70">
            {t("Page %{page} of %{total}", { page, total: totalPages })}
          </span>
          <button
            type="button"
            id="next-page-btn"
            className="btn btn-sm btn-ghost"
            disabled={page >= totalPages}
            onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
          >
            {t("Next")} <HeroIcon name="chevron-right" className="w-4 h-4" />
          </button>
        </div>
      )}
    </AdminPage>
  );
}
