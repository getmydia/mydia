import { useMutation } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import {
  type MediaServerConfigInput,
  type MediaServerConfigView,
  createConfig,
  testNewConfig,
  updateConfig,
} from "./api";
import { watchSyncDirection, watchSyncEnabled } from "./presentation";

function connectionSettingsOf(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

export function ServerFormModal({
  server,
  onClose,
  onSaved,
}: {
  server: MediaServerConfigView | null;
  onClose: () => void;
  onSaved: (saved: MediaServerConfigView) => void;
}) {
  const t = useT();
  const editing = server !== null;
  const existingSettings = connectionSettingsOf(server?.connection_settings);

  const [name, setName] = useState(server?.name ?? "");
  const [serverType, setServerType] = useState(server?.type ?? "jellyfin");
  const [url, setUrl] = useState(server?.url ?? "");
  const [token, setToken] = useState(server?.token ?? "");
  const [enabled, setEnabled] = useState(server?.enabled ?? true);
  const [syncWatched, setSyncWatched] = useState(
    server ? watchSyncEnabled(server.connection_settings) : false,
  );
  const [direction, setDirection] = useState(
    watchSyncDirection(server?.connection_settings),
  );
  const [error, setError] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);

  const save = useMutation({
    mutationFn: (input: MediaServerConfigInput) =>
      editing ? updateConfig(server.id, input) : createConfig(input),
    onSuccess: (saved) => {
      onSaved(saved);
    },
    onError: (err) => {
      setError(err instanceof ApiFailure && err.message ? err.message : t("An error occurred"));
    },
  });

  const test = useMutation({
    mutationFn: () =>
      testNewConfig({
        name: name.trim() || null,
        type: serverType || "jellyfin",
        url: url.trim() || null,
        token: token || null,
      }),
    onSuccess: (health) => {
      if (health.status === "healthy") {
        setTestResult({ ok: true, text: t("Connection successful!") });
      } else {
        setTestResult({
          ok: false,
          text: t("Connection failed: %{reason}", {
            reason: health.error ?? health.status,
          }),
        });
      }
    },
    onError: (err) => {
      setTestResult({
        ok: false,
        text: t("Connection failed: %{reason}", {
          reason: err instanceof ApiFailure && err.message ? err.message : t("An error occurred"),
        }),
      });
    },
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setError(null);
    if (!name.trim() || !url.trim() || (!editing && !token.trim())) {
      setError(t("Name, URL and token are required."));
      return;
    }
    const settings: Record<string, unknown> = {
      ...existingSettings,
      sync_watched: syncWatched,
      sync_watched_direction: direction,
    };
    // Generated schema types this object as empty, though the API accepts a JSON object.
    const connectionSettings = settings as MediaServerConfigInput["connection_settings"];
    const input: MediaServerConfigInput = {
      name: name.trim(),
      type: serverType,
      url: url.trim(),
      enabled,
      connection_settings: connectionSettings,
    };
    if (token.trim()) input.token = token;
    save.mutate(input);
  };

  return (
    <Modal
      id="media-server-modal"
      title={editing ? t("Edit Media Server") : t("Add Media Server")}
      subtitle={editing ? t("Update server configuration") : t("Connect a Jellyfin server")}
      onClose={onClose}
    >
      <form onSubmit={submit} className="space-y-4" noValidate>
        {error && (
          <div role="alert" className="alert alert-error">
            <span>{error}</span>
          </div>
        )}
        {testResult && (
          <div role={testResult.ok ? "status" : "alert"} className={`alert ${testResult.ok ? "alert-success" : "alert-error"}`}>
            <span>{testResult.text}</span>
          </div>
        )}

        <div className="grid grid-cols-1 gap-3">
          <label className="form-control w-full">
            <span className="label-text text-sm">{t("Type")}</span>
            <select
              className="select select-bordered w-full"
              value={serverType}
              onChange={(e) => setServerType(e.target.value)}
              disabled={editing}
            >
              <option value="jellyfin">Jellyfin</option>
            </select>
          </label>
          <label className="form-control w-full">
            <span className="label-text text-sm">{t("Name")}</span>
            <input
              className="input input-bordered w-full"
              value={name}
              onChange={(e) => setName(e.target.value)}
              required
            />
          </label>
        </div>

        <div className="card border border-base-300 bg-base-200/50">
          <div className="card-body gap-3 p-4">
            <h4 className="text-sm font-medium text-base-content/70">{t("Connection Details")}</h4>
            <label className="form-control w-full">
              <span className="label-text text-sm">{t("Server URL")}</span>
              <input
                className="input input-bordered w-full"
                placeholder="http://192.168.1.100:8096"
                value={url}
                onChange={(e) => setUrl(e.target.value)}
              />
            </label>
            <span className="-mt-2 ml-1 text-xs text-base-content/50">
              {t("Full URL including port (default: 8096)")}
            </span>
            <label className="form-control w-full">
              <span className="label-text text-sm">{t("API Token")}</span>
              <input
                type="password"
                className="input input-bordered w-full"
                value={token}
                onChange={(e) => setToken(e.target.value)}
              />
            </label>
            <span className="-mt-2 ml-1 text-xs text-base-content/50">
              {t("API Key from Dashboard → Advanced → API Keys")}
            </span>
            <label className="label cursor-pointer justify-start gap-2">
              <input
                type="checkbox"
                className="toggle toggle-success toggle-sm"
                checked={enabled}
                onChange={(e) => setEnabled(e.target.checked)}
              />
              <span className="label-text text-sm">{t("Enabled")}</span>
            </label>
          </div>
        </div>

        <div className="card border border-base-300 bg-base-200/50">
          <div className="card-body gap-3 p-4">
            <h4 className="text-sm font-medium text-base-content/70">{t("Watched Status Sync")}</h4>
            <label className="label cursor-pointer justify-start gap-3">
              <input
                type="checkbox"
                className="toggle toggle-primary toggle-sm"
                aria-label={t("Enable watched sync")}
                checked={syncWatched}
                onChange={(e) => setSyncWatched(e.target.checked)}
              />
              <div>
                <span className="label-text">{t("Enable watched sync")}</span>
                <p className="text-xs text-base-content/50">
                  {t("Sync watched status between Mydia and this server every 30 minutes")}
                </p>
              </div>
            </label>
            <label className="form-control w-full">
              <span className="label-text text-sm">{t("Sync Direction")}</span>
              <select
                className="select select-bordered select-sm w-full"
                aria-label={t("Sync Direction")}
                value={direction}
                onChange={(e) => setDirection(e.target.value)}
              >
                <option value="bidirectional">{t("Bidirectional")}</option>
                <option value="import">{t("Import only (server → Mydia)")}</option>
                <option value="export">{t("Export only (Mydia → server)")}</option>
              </select>
            </label>
          </div>
        </div>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="btn btn-outline btn-secondary"
            onClick={() => test.mutate()}
            disabled={test.isPending}
          >
            {test.isPending ? t("Testing...") : t("Test Connection")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {editing ? t("Save Changes") : t("Add Server")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
