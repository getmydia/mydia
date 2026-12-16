import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  BLACKLIST_PAGE_SIZE,
  type ReleaseBlacklistInput,
  type ReleaseBlacklistView,
  blacklistQuery,
  blockBlacklistForever,
  cleanupBlacklist,
  createBlacklist,
  deleteBlacklist,
  downloadsKeys,
} from "./api";
import { failureReasonLabel, formatDateTime, redactUrl } from "./format";

function errorText(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

const KNOWN_REASONS = [
  "client_reported_failure",
  "no_peers",
  "missing_files",
  "rejected_content",
  "provider_error",
  "rejected_by_user",
] as const;

export function AdminReleaseBlacklistPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [failureReason, setFailureReason] = useState("");
  const [page, setPage] = useState(1);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [adding, setAdding] = useState(false);
  const [blocking, setBlocking] = useState<ReleaseBlacklistView | null>(null);
  const [removing, setRemoving] = useState<ReleaseBlacklistView | null>(null);

  useEffect(() => {
    document.title = `${t("Release Blacklist")} · Mydia`;
  }, [t]);

  const list = useQuery(blacklistQuery(failureReason, page));
  const data = list.data;
  const rows = data?.data ?? [];
  const total = data?.total ?? 0;
  const totalPages = total > 0 ? Math.ceil(total / BLACKLIST_PAGE_SIZE) : 1;

  const refresh = () =>
    queryClient.invalidateQueries({ queryKey: [...downloadsKeys.all, "release-blacklist"] });

  const cleanup = useMutation({
    mutationFn: cleanupBlacklist,
    onSuccess: (deleted) => {
      setFlash({
        kind: "info",
        text:
          deleted > 0
            ? t.nt(
                "Removed %{count} expired blacklist row",
                "Removed %{count} expired blacklist rows",
                deleted,
                { count: deleted },
              )
            : t("No expired blacklist rows to remove"),
      });
      void refresh();
    },
    onError: (e) => setFlash({ kind: "error", text: errorText(e, t("Failed to update blacklist row.")) }),
  });

  const blockForever = useMutation({
    mutationFn: (row: ReleaseBlacklistView) => blockBlacklistForever(row.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Release will be blocked forever.") });
      setBlocking(null);
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Failed to update blacklist row.")) });
      setBlocking(null);
      void refresh();
    },
  });

  const remove = useMutation({
    mutationFn: (row: ReleaseBlacklistView) => deleteBlacklist(row.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Release removed from blacklist.") });
      setRemoving(null);
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: errorText(e, t("Blacklist row not found.")) });
      setRemoving(null);
      void refresh();
    },
  });

  const changeReason = (value: string) => {
    setFailureReason(value);
    setPage(1);
  };

  const reasonOptions = [...new Set([...(data?.failure_reasons ?? []), ...KNOWN_REASONS])].sort();

  return (
    <div className="space-y-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div className="flex items-center gap-2">
          <h1 className="text-3xl font-bold">{t("Release Blacklist")}</h1>
          {total > 0 && <span className="badge badge-ghost">{total}</span>}
        </div>
        <div className="flex flex-wrap gap-2">
          <button
            type="button"
            id="cleanup-blacklist"
            className="btn btn-sm btn-ghost"
            disabled={cleanup.isPending}
            onClick={() => cleanup.mutate()}
          >
            <Icon name="trash" className="h-4 w-4" />
            {t("Cleanup expired")}
          </button>
          <button
            type="button"
            id="new-blacklist-entry"
            className="btn btn-sm btn-primary"
            onClick={() => setAdding(true)}
          >
            <Icon name="plus-circle" className="h-4 w-4" />
            {t("Block release")}
          </button>
        </div>
      </div>

      <p id="blacklist-ttl-note" className="text-sm text-base-content/70">
        {t("Releases that failed to download are temporarily blocked so the next search avoids them.")}{" "}
        {t(
          'Default TTL is 30 days. Use "Block Forever" to make a block permanent, or "Remove" to lift it immediately.',
        )}
      </p>

      <FlashBanner flash={flash} />

      <div className="flex flex-col gap-4 md:flex-row md:items-end">
        <div className="flex flex-1 flex-col gap-2 sm:flex-row sm:items-end">
          <div className="w-full sm:max-w-xs">
            <label htmlFor="failure-reason-filter" className="label-text mb-1 block">
              {t("Failure reason")}
            </label>
            <select
              id="failure-reason-filter"
              className="select select-bordered w-full"
              value={failureReason}
              onChange={(e) => changeReason(e.target.value)}
            >
              <option value="">{t.pt("selection", "All")}</option>
              {reasonOptions.map((reason) => (
                <option key={reason} value={reason}>
                  {failureReasonLabel(t, reason)}
                </option>
              ))}
            </select>
          </div>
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
        </div>
        <div className="text-sm text-base-content/70">
          {t.nt(
            "Showing %{shown} of %{count} row",
            "Showing %{shown} of %{count} rows",
            total,
            { shown: rows.length, count: total },
          )}
        </div>
      </div>

      {list.isLoading && <p className="text-base-content/60">{t("Loading…")}</p>}

      {list.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load release blacklist")}</span>
          <button type="button" className="btn btn-sm" onClick={() => void list.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {data && rows.length === 0 && (
        <p id="blacklist-empty" className="py-6 text-base-content/70">
          {t("No releases are currently blacklisted.")}
        </p>
      )}

      {data && rows.length > 0 && (
        <div className="overflow-x-auto rounded-box bg-base-200">
          <table id="blacklist" className="table">
            <thead>
              <tr>
                <th>{t("Title")}</th>
                <th>{t("Indexer")}</th>
                <th>{t("GUID")}</th>
                <th>{t("Reason")}</th>
                <th>{t("Added")}</th>
                <th>{t("Expires")}</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => {
                const expired = row.expires_at != null && new Date(row.expires_at).getTime() < Date.now();
                return (
                  <tr key={row.id} id={`blacklist-row-${row.id}`}>
                    <td className="max-w-md truncate font-mono text-xs" title={row.title}>
                      {row.title}
                    </td>
                    <td>{row.indexer}</td>
                    <td className="max-w-xs truncate font-mono text-xs" title={redactUrl(row.guid)}>
                      {redactUrl(row.guid)}
                    </td>
                    <td>
                      <span
                        className="badge badge-warning badge-sm"
                        title={row.failure_reason}
                      >
                        {failureReasonLabel(t, row.failure_reason)}
                      </span>
                    </td>
                    <td className="text-xs">{formatDateTime(row.inserted_at)}</td>
                    <td className="text-xs">
                      {row.expires_at == null ? (
                        <span className="badge badge-error badge-sm">{t("forever")}</span>
                      ) : expired ? (
                        t("expired")
                      ) : (
                        formatDateTime(row.expires_at)
                      )}
                    </td>
                    <td>
                      <div className="flex flex-wrap items-center justify-end gap-1">
                        {row.expires_at != null && (
                          <button
                            type="button"
                            id={`block-forever-${row.id}`}
                            className="btn btn-ghost btn-xs"
                            onClick={() => setBlocking(row)}
                          >
                            {t("Block forever")}
                          </button>
                        )}
                        <button
                          type="button"
                          id={`remove-${row.id}`}
                          className="btn btn-ghost btn-xs text-error"
                          onClick={() => setRemoving(row)}
                        >
                          {t("Remove")}
                        </button>
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {total > BLACKLIST_PAGE_SIZE && (
        <div className="flex items-center justify-between">
          <button
            type="button"
            id="prev-page-btn"
            className="btn btn-ghost btn-sm"
            disabled={page <= 1}
            onClick={() => setPage((p) => Math.max(1, p - 1))}
          >
            {t("Previous")}
          </button>
          <span className="text-sm text-base-content/70">
            {t("Page %{page} of %{total}", { page, total: totalPages })}
          </span>
          <button
            type="button"
            id="next-page-btn"
            className="btn btn-ghost btn-sm"
            disabled={page >= totalPages}
            onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
          >
            {t("Next")}
          </button>
        </div>
      )}

      {adding && (
        <AddBlacklistModal
          onClose={() => setAdding(false)}
          onSaved={() => {
            setAdding(false);
            setFlash({ kind: "info", text: t("Release added to blacklist") });
            setPage(1);
            void refresh();
          }}
        />
      )}

      {blocking && (
        <Modal
          id="block-forever-modal"
          title={t("Block forever")}
          onClose={() => setBlocking(null)}
        >
          <p className="text-base-content/80">{t("Block this release forever?")}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setBlocking(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              id="block-forever-submit"
              className="btn btn-primary"
              disabled={blockForever.isPending}
              onClick={() => blockForever.mutate(blocking)}
            >
              {t("Block forever")}
            </button>
          </div>
        </Modal>
      )}

      {removing && (
        <Modal
          id="remove-blacklist-modal"
          title={t("Remove this release from the blacklist?")}
          onClose={() => setRemoving(null)}
        >
          <p className="break-all font-mono text-sm">{removing.title}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setRemoving(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              id="remove-blacklist-submit"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(removing)}
            >
              {t("Remove")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function AddBlacklistModal({
  onClose,
  onSaved,
}: {
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [title, setTitle] = useState("");
  const [indexer, setIndexer] = useState("");
  const [guid, setGuid] = useState("");
  const [failureReason, setFailureReason] = useState("rejected_by_user");
  const [infoHash, setInfoHash] = useState("");
  const [fallbackGuid, setFallbackGuid] = useState("");
  const [ttlDays, setTtlDays] = useState("");
  const [error, setError] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: async () => {
      const ttl = Number.parseInt(ttlDays, 10);
      const input: ReleaseBlacklistInput = {
        title: title.trim(),
        indexer: indexer.trim(),
        guid: guid.trim(),
        failure_reason: failureReason.trim(),
        ...(infoHash.trim() ? { info_hash: infoHash.trim() } : {}),
        ...(fallbackGuid.trim() ? { fallback_guid: fallbackGuid.trim() } : {}),
        ...(Number.isFinite(ttl) ? { ttl_days: ttl } : {}),
      };
      return createBlacklist(input);
    },
    onSuccess: onSaved,
    onError: (e) => setError(errorText(e, t("Could not add release to blacklist"))),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!title.trim()) {
      setError(t("title can't be blank"));
      return;
    }
    if (!indexer.trim()) {
      setError(t("indexer can't be blank"));
      return;
    }
    if (!guid.trim()) {
      setError(t("guid can't be blank"));
      return;
    }
    if (!failureReason.trim()) {
      setError(t("failure_reason can't be blank"));
      return;
    }
    save.mutate();
  };

  return (
    <Modal id="new-blacklist-modal" title={t("Block release")} onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-3">
        <div>
          <label htmlFor="blacklist-title" className="label-text mb-1 block">
            {t("Title")}
          </label>
          <input
            id="blacklist-title"
            className="input input-bordered w-full"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
          />
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div>
            <label htmlFor="blacklist-indexer" className="label-text mb-1 block">
              {t("Indexer")}
            </label>
            <input
              id="blacklist-indexer"
              className="input input-bordered w-full"
              value={indexer}
              onChange={(e) => setIndexer(e.target.value)}
            />
          </div>
          <div>
            <label htmlFor="blacklist-reason" className="label-text mb-1 block">
              {t("Failure reason")}
            </label>
            <input
              id="blacklist-reason"
              className="input input-bordered w-full"
              list="blacklist-reason-options"
              value={failureReason}
              onChange={(e) => setFailureReason(e.target.value)}
            />
            <datalist id="blacklist-reason-options">
              {KNOWN_REASONS.map((reason) => (
                <option key={reason} value={reason} />
              ))}
            </datalist>
          </div>
        </div>
        <div>
          <label htmlFor="blacklist-guid" className="label-text mb-1 block">
            {t("GUID")}
          </label>
          <input
            id="blacklist-guid"
            className="input input-bordered w-full"
            value={guid}
            onChange={(e) => setGuid(e.target.value)}
          />
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          <div>
            <label htmlFor="blacklist-info-hash" className="label-text mb-1 block">
              {t("Info hash")}
            </label>
            <input
              id="blacklist-info-hash"
              className="input input-bordered w-full"
              value={infoHash}
              onChange={(e) => setInfoHash(e.target.value)}
            />
          </div>
          <div>
            <label htmlFor="blacklist-fallback-guid" className="label-text mb-1 block">
              {t("Fallback GUID")}
            </label>
            <input
              id="blacklist-fallback-guid"
              className="input input-bordered w-full"
              value={fallbackGuid}
              onChange={(e) => setFallbackGuid(e.target.value)}
            />
          </div>
        </div>
        <div>
          <label htmlFor="blacklist-ttl" className="label-text mb-1 block">
            {t("TTL (days)")}
          </label>
          <input
            id="blacklist-ttl"
            type="number"
            min={1}
            className="input input-bordered w-full"
            placeholder="30"
            value={ttlDays}
            onChange={(e) => setTtlDays(e.target.value)}
          />
        </div>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {t("Block release")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
