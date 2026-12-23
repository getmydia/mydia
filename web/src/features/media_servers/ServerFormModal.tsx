import { useMutation } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ApiFailure, errorText } from "../accounts/adminUi";
import { labelledError } from "../accounts/messages";
import { Hero } from "../small_admin/Hero";
import { AdminModal, AdminModalActions, FormInput } from "../small_admin/kit";
import {
  createConfig,
  type MediaServerConfigInput,
  type MediaServerConfigView,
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
  const serverType = server?.type ?? "jellyfin";
  const [url, setUrl] = useState(server?.url ?? "");
  const [token, setToken] = useState(server?.token ?? "");
  const [enabled, setEnabled] = useState(server?.enabled ?? true);
  const [syncWatched, setSyncWatched] = useState(
    server ? watchSyncEnabled(server.connection_settings) : false,
  );
  const [direction, setDirection] = useState(watchSyncDirection(server?.connection_settings));
  const [error, setError] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);

  const save = useMutation({
    mutationFn: (input: MediaServerConfigInput) =>
      editing ? updateConfig(server.id, input) : createConfig(input),
    onSuccess: (saved) => {
      onSaved(saved);
    },
    onError: (err) => {
      setError(
        labelledError(
          err instanceof ApiFailure && err.message ? err.message : t("An error occurred"),
          { name: t("Name"), url: t("Server URL"), token: t("API Token") },
        ),
      );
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
            reason: serverText(health.error ?? health.status),
          }),
        });
      }
    },
    onError: (err) => {
      setTestResult({
        ok: false,
        text: t("Connection failed: %{reason}", {
          reason: errorText(err, t("An error occurred")),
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
    if (token.trim()) {
      input.token = token;
    }
    save.mutate(input);
  };

  return (
    <AdminModal
      id="media-server-modal"
      icon={serverType === "jellyfin" ? "tv" : "server-stack"}
      title={editing ? t("Edit Media Server") : t("Add Media Server")}
      subtitle={editing ? t("Update server configuration") : t("Connect a Jellyfin server")}
      onClose={onClose}
      headerAside={
        <label className="label cursor-pointer gap-2">
          <span className="label-text text-sm">{t("Enabled")}</span>
          <input
            type="checkbox"
            className="toggle toggle-success toggle-sm"
            checked={enabled}
            onChange={(e) => setEnabled(e.target.checked)}
          />
        </label>
      }
    >
      <form id="media-server-form" onSubmit={submit} noValidate>
        {error && (
          <div role="alert" className="alert alert-error mb-4">
            <span>{error}</span>
          </div>
        )}
        {testResult && (
          <div
            role={testResult.ok ? "status" : "alert"}
            className={`alert mb-4 ${testResult.ok ? "alert-success" : "alert-error"}`}
          >
            <span>{testResult.text}</span>
          </div>
        )}
        <div className="space-y-5">
          <div className="grid grid-cols-6 gap-3">
            <div className="col-span-6">
              <FormInput
                type="text"
                label={t("Name")}
                required
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
          </div>

          <div className="divider my-1" />

          <div className="card bg-base-200/50 border border-base-300">
            <div className="card-body p-4 gap-4">
              <div className="flex items-center gap-2 text-sm font-medium text-base-content/70">
                <Hero name="link" className="w-4 h-4" /> {t("Connection Details")}
              </div>

              <div className="space-y-4">
                <div>
                  <FormInput
                    type="text"
                    label={t("Server URL")}
                    placeholder="http://192.168.1.100:8096"
                    required
                    value={url}
                    onChange={(e) => setUrl(e.target.value)}
                  />
                  <p className="text-xs text-base-content/50 mt-1 ml-1">
                    {t("Full URL including port (default: 8096)")}
                  </p>
                </div>

                <div>
                  <FormInput
                    type="password"
                    label={t("API Token")}
                    required
                    value={token}
                    onChange={(e) => setToken(e.target.value)}
                  />
                  <p className="text-xs text-base-content/50 mt-1 ml-1">
                    {t("API Key from Dashboard → Advanced → API Keys")}
                  </p>
                </div>
              </div>
            </div>
          </div>

          {serverType === "jellyfin" && (
            <div className="card bg-base-200/50 border border-base-300">
              <div className="card-body p-4 gap-4">
                <div className="flex items-center gap-2 text-sm font-medium text-base-content/70">
                  <Hero name="arrow-path" className="w-4 h-4" /> {t("Watched Status Sync")}
                </div>

                <div className="space-y-3">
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

                  <div>
                    {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
                    <label className="label">
                      <span className="label-text text-sm">{t("Sync Direction")}</span>
                    </label>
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
                  </div>
                </div>
              </div>
            </div>
          )}
        </div>

        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="btn btn-outline btn-secondary gap-2"
            onClick={() => test.mutate()}
            disabled={test.isPending}
          >
            {test.isPending ? (
              <>
                <span className="loading loading-spinner loading-sm" /> {t("Testing...")}
              </>
            ) : (
              <>
                <Hero name="signal" className="w-4 h-4" /> {t("Test Connection")}
              </>
            )}
          </button>
          <button
            type="submit"
            id="media-server-submit"
            className="btn btn-primary gap-2"
            disabled={save.isPending}
          >
            <Hero name="check" className="w-4 h-4" />
            {editing ? t("Save Changes") : t("Add Server")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}
