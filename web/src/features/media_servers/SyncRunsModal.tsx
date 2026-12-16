import { useQuery } from "@tanstack/react-query";
import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import { type MediaServerConfigView, listConfigSyncRuns, mediaServersKeys } from "./api";
import { formatDateTime, humanizeSkip, runLabel, runStatusBadgeClass } from "./presentation";

export function SyncRunsModal({
  server,
  onClose,
}: {
  server: MediaServerConfigView;
  onClose: () => void;
}) {
  const t = useT();
  const runs = useQuery({
    queryKey: mediaServersKeys.configRuns(server.id),
    queryFn: () => listConfigSyncRuns(server.id),
  });
  const items = runs.data ?? [];

  return (
    <Modal
      id="sync-runs-modal"
      title={t("Sync runs")}
      subtitle={server.name}
      onClose={onClose}
    >
      <div className="mt-4 space-y-3">
        {runs.isPending && (
          <span className="loading loading-spinner" aria-label={t("Loading...")} />
        )}
        {runs.isError && (
          <div role="alert" className="alert alert-error">
            <span>{t("An error occurred")}</span>
          </div>
        )}
        {runs.isSuccess && items.length === 0 && (
          <p className="py-6 text-center text-sm text-base-content/70">{t("No sync runs yet")}</p>
        )}
        {items.length > 0 && (
          <div className="overflow-x-auto">
            <table className="table table-xs">
              <thead>
                <tr>
                  <th>{t("Status")}</th>
                  <th>{t("Direction")}</th>
                  <th>{t("Started")}</th>
                  <th>{t("Finished")}</th>
                  <th>{t("Counts")}</th>
                </tr>
              </thead>
              <tbody>
                {items.map((run) => (
                  <tr key={run.id}>
                    <td>
                      <span className={`badge badge-sm ${runStatusBadgeClass(run.status)}`}>
                        {runLabel(t, run)}
                      </span>
                      {run.status === "skipped" && run.skip_reason && (
                        <div className="text-warning">{humanizeSkip(t, run.skip_reason)}</div>
                      )}
                      {run.error && <div className="text-error/80 break-words">{run.error}</div>}
                    </td>
                    <td>{run.direction ?? "—"}</td>
                    <td>{formatDateTime(run.started_at)}</td>
                    <td>{formatDateTime(run.finished_at)}</td>
                    <td className="font-mono text-xs">
                      {run.counts && typeof run.counts === "object"
                        ? JSON.stringify(run.counts)
                        : "—"}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
