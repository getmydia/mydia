import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import { AdminPage } from "../small_admin/AdminPage";
import { Hero } from "../small_admin/Hero";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  AdminSection,
  ConfigSourceBadge,
  RowAction,
  RowActions,
} from "../small_admin/kit";
import { configKey, configQuery, type RemoteConfig, statusKey, statusQuery } from "./queries";

type T = ReturnType<typeof useT>;
type Update = components["schemas"]["ConfigUpdate"];

/** A failed `PUT /config`: the status and, for a refused relay URL, the offender. */
class UpdateFailure extends Error {
  constructor(
    readonly status: number,
    readonly badUrl: string | null,
  ) {
    super(String(status));
  }
}

const connectionTypeLabel = (t: T, kind: string | null | undefined) =>
  kind === "direct"
    ? t.pt("connection type", "Direct")
    : kind === "relay"
      ? t.pt("connection type", "Relay")
      : kind === "mixed"
        ? t.pt("connection type", "Mixed")
        : null;
const connectionTypeClass = (kind: string | null | undefined) =>
  kind === "direct"
    ? "text-success font-medium"
    : kind === "relay"
      ? "text-warning font-medium"
      : kind === "mixed"
        ? "text-primary font-medium"
        : "";

/** `:erlang.phash2/1` stand-in: a stable DOM id suffix for a URL. */
function urlKey(url: string): number {
  let h = 0;
  for (const ch of url) {
    h = (Math.imul(h, 31) + ch.charCodeAt(0)) >>> 0;
  }
  return h;
}

function sourceOf(source: string): "env" | "database" | "yaml" | "default" {
  return source === "env" || source === "database" || source === "yaml" ? source : "default";
}

function DirectUrlModal({
  onClose,
  onAdd,
  busy,
}: {
  onClose: () => void;
  onAdd: (url: string) => void;
  busy: boolean;
}) {
  const t = useT();
  const [url, setUrl] = useState("");
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (url.trim()) {
      onAdd(url.trim());
    }
  };
  return (
    <AdminModal
      id="direct-url-modal"
      icon="link"
      title={t("Add direct URL")}
      subtitle={t("Where this server can be reached directly, e.g. on the same network")}
      onClose={onClose}
    >
      <form id="direct-url-form" onSubmit={submit}>
        <input
          type="url"
          name="url"
          placeholder="https://mydia.local:4000"
          className="input input-bordered w-full"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={url === "" || busy}>
            {t.pt("direct url", "Add")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}

function RelayForm({
  config,
  save,
  busy,
}: {
  config: RemoteConfig;
  save: (urls: string[]) => void;
  busy: boolean;
}) {
  const t = useT();
  const locked = config.relay_urls_source === "env";
  const [value, setValue] = useState(config.relay_urls.join(", "));
  useEffect(() => setValue(config.relay_urls.join(", ")), [config.relay_urls]);
  return (
    <>
      <form
        id="relay-urls-form"
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          save(value.split(","));
        }}
      >
        <div className="flex-1">
          <div className="fieldset mb-2">
            <label>
              <input
                type="text"
                name="relay_urls"
                placeholder="https://relay.example.com"
                autoComplete="off"
                className="w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100"
                value={value}
                disabled={locked}
                onChange={(e) => setValue(e.target.value)}
              />
            </label>
          </div>
        </div>
        {!locked && (
          <button id="relay-urls-save" type="submit" className="btn btn-primary" disabled={busy}>
            {t("Save")}
          </button>
        )}
      </form>
      {locked && (
        <p id="relay-urls-env-note" className="text-xs text-base-content/60">
          {t("Set by %{var}. Remove the variable to change it here.", { var: "IROH_RELAY_URL" })}
        </p>
      )}
    </>
  );
}

/** `/admin/remote-access` (`AdminRemoteAccessLive.Index`). */
export function AdminRemoteAccessPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const config = useQuery(configQuery);
  const status = useQuery(statusQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [adding, setAdding] = useState(false);

  useEffect(() => {
    document.title = `${t("Configuration - Remote Access")} · Mydia`;
  }, [t]);

  const update = useMutation({
    mutationFn: async (body: Update): Promise<RemoteConfig> => {
      const { data, error, response } = await api.PUT("/api/v1/remote-access/config", { body });
      if (!data) {
        const detail = (error as { details?: { relay_urls?: string[] } } | undefined)?.details
          ?.relay_urls?.[0];
        throw new UpdateFailure(
          response.status,
          detail?.match(/^(.*) is not an https URL$/)?.[1] ?? null,
        );
      }
      return data;
    },
    onSuccess: (data) => {
      queryClient.setQueryData(configKey, data);
      void queryClient.invalidateQueries({ queryKey: statusKey });
    },
  });
  /** Runs an update and flashes `ok`, or the reason it failed. */
  const run = (body: Update, ok: string, failed: string, locked: string, after?: () => void) =>
    update.mutate(body, {
      onSuccess: () => {
        after?.();
        setFlash({ kind: "info", text: ok });
      },
      onError: (e) => {
        after?.();
        const f = e instanceof UpdateFailure ? e : null;
        setFlash({
          kind: "error",
          text: f?.badUrl
            ? t("%{url} is not an https URL.", { url: f.badUrl })
            : f?.status === 403
              ? locked
              : failed,
        });
      },
    });

  const c = config.data;
  const s = status.data;
  const enabled = c?.enabled ?? false;
  const running = enabled && (s?.enabled ?? false);
  const pairingAvailable = running && (c?.relay_connected ?? false);
  const locked = c?.enabled_source === "env";
  const peers = s?.connected_peers ?? 0;
  const connection = connectionTypeLabel(t, c?.connection_type);

  const setDirect = (urls: string[], ok: string, failed: string, after?: () => void) =>
    run({ direct_urls: urls }, ok, failed, failed, after);

  return (
    <AdminPage page="remote_access">
      <FlashBanner flash={flash} />
      {config.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {c && (
        <>
          <div className="flex items-center justify-between">
            <div className="flex items-center gap-3">
              <div
                className={`w-10 h-10 rounded-xl flex items-center justify-center transition-colors ${
                  enabled && pairingAvailable ? "bg-success/15" : "bg-base-300"
                }`}
              >
                <Hero
                  name="signal"
                  className={`w-5 h-5 ${enabled && pairingAvailable ? "text-success" : "opacity-50"}`}
                />
              </div>
              <div>
                <div className="font-semibold">{t("Allow player connections")}</div>
                <p className="text-xs text-base-content/50">
                  {!enabled
                    ? t("Connect mobile apps from anywhere")
                    : pairingAvailable
                      ? t("Players can connect via P2P")
                      : running
                        ? t("Connecting to relay...")
                        : t("Initializing...")}
                </p>
              </div>
            </div>
            <div className="flex items-center gap-2">
              <ConfigSourceBadge source={sourceOf(c.enabled_source)} size="xs" />
              <input
                type="checkbox"
                id="remote-access-toggle"
                className="toggle toggle-success"
                checked={enabled}
                disabled={locked || update.isPending}
                onChange={(e) =>
                  run(
                    { enabled: e.target.checked },
                    e.target.checked ? t("Remote access enabled") : t("Remote access disabled"),
                    t("Failed to update remote access setting"),
                    t("Remote access is set by ENABLE_REMOTE_ACCESS and cannot be changed here."),
                  )
                }
              />
            </div>
          </div>
          {locked && (
            <p id="remote-access-env-note" className="text-xs text-base-content/60">
              {t("Set by %{var}. Remove the variable to change it here.", {
                var: "ENABLE_REMOTE_ACCESS",
              })}
            </p>
          )}

          {enabled ? (
            <>
              <div className="space-y-3">
                <div
                  id="p2p-status"
                  className="flex flex-col gap-2 p-4 bg-base-200 rounded-box border border-base-300"
                >
                  <div className="flex items-center gap-3">
                    <div
                      className={`w-3 h-3 rounded-full shrink-0 ${pairingAvailable ? "bg-success" : "bg-warning animate-pulse"}`}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="font-medium text-sm">
                        {pairingAvailable
                          ? t("P2P Online")
                          : running
                            ? t("P2P Connecting...")
                            : t("P2P Starting...")}
                      </div>
                      <div className="text-xs text-base-content/50">
                        {c.relay_connected ? (
                          <span className="text-success">{t("Relay connected")}</span>
                        ) : (
                          <span className="text-warning">{t("Relay disconnected")}</span>
                        )}
                        {peers > 0 && (
                          <>
                            <span className="mx-1">·</span>
                            <span>
                              {t.nt("%{count} device online", "%{count} devices online", peers)}
                            </span>
                            {connection && (
                              <>
                                <span className="mx-1">·</span>
                                <span className={connectionTypeClass(c.connection_type)}>
                                  {connection}
                                </span>
                              </>
                            )}
                          </>
                        )}
                      </div>
                    </div>

                    {c.node_id && (
                      <button
                        type="button"
                        className="link link-hover hidden lg:flex items-center gap-1.5 text-xs text-base-content/40 hover:text-base-content/60"
                        title={t("Copy Node ID: %{id}", { id: c.node_id })}
                        onClick={() => {
                          void navigator.clipboard?.writeText(c.node_id ?? "");
                          setFlash({ kind: "info", text: t("Node ID copied to clipboard") });
                        }}
                      >
                        <code className="font-mono">{c.node_id.slice(0, 8)}</code>
                        <Hero name="clipboard-document" className="w-3 h-3" />
                      </button>
                    )}

                    <button
                      type="button"
                      className="btn btn-ghost btn-xs btn-square opacity-50 hover:opacity-100 shrink-0"
                      title={t("Refresh")}
                      onClick={() => {
                        void Promise.all([config.refetch(), status.refetch()]).then(() =>
                          setFlash({ kind: "info", text: t("Status refreshed") }),
                        );
                      }}
                    >
                      <Hero name="arrow-path" className="w-3.5 h-3.5" />
                    </button>
                  </div>

                  <div className="flex items-center gap-2 pt-1 border-t border-base-300/50 mt-1">
                    <Hero name="server-stack" className="w-3 h-3 text-base-content/40 shrink-0" />
                    <span className="text-xs text-base-content/40">{t("Relay:")}</span>
                    <code className="text-xs font-mono text-base-content/50 truncate flex-1">
                      {c.relay_url ?? t("(connecting...)")}
                    </code>
                    <a
                      href="https://www.iroh.computer/"
                      target="_blank"
                      rel="noopener noreferrer"
                      className="text-xs text-base-content/30 hover:text-secondary transition-colors shrink-0"
                      title={t("P2P powered by iroh")}
                    >
                      iroh
                    </a>
                  </div>
                </div>
              </div>

              <AdminSection
                id="direct-urls"
                title={t("Direct URLs")}
                icon="link"
                count={c.direct_urls.length}
                actions={
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    onClick={() => setAdding(true)}
                  >
                    <Hero name="plus" className="w-4 h-4" /> {t("Add URL")}
                  </button>
                }
              >
                <p className="text-xs text-base-content/60">
                  {t(
                    "Direct URLs allow the app to bypass the relay when on the same network for faster streaming.",
                  )}
                </p>
                <AdminList
                  id="direct-urls-list"
                  items={c.direct_urls}
                  empty={t("No manual URLs yet. Add one so the player can skip the relay.")}
                  row={(url) => (
                    <AdminRow
                      key={url}
                      id={`direct-url-${urlKey(url)}`}
                      title={<code className="font-mono text-sm break-all">{url}</code>}
                      actions={
                        <RowActions>
                          <RowAction
                            icon="trash"
                            title={t("Remove URL")}
                            destructive
                            onClick={() =>
                              setDirect(
                                c.direct_urls.filter((u) => u !== url),
                                t("Direct URL removed successfully"),
                                t("Failed to remove direct URL: %{reason}", {
                                  reason: t("unknown error"),
                                }),
                              )
                            }
                          />
                        </RowActions>
                      }
                    />
                  )}
                />
              </AdminSection>

              <AdminSection
                id="detected-urls"
                title={t("Auto-detected URLs")}
                icon="signal"
                count={c.detected_direct_urls.length}
              >
                <AdminList
                  id="detected-urls-list"
                  items={c.detected_direct_urls}
                  empty={t("No URLs detected. Check the server's network configuration.")}
                  row={(url) => (
                    <AdminRow
                      key={url}
                      id={`detected-url-${urlKey(url)}`}
                      title={<code className="font-mono text-sm break-all">{url}</code>}
                      badges={<span className="badge badge-sm badge-outline">{t("Auto")}</span>}
                    />
                  )}
                />
              </AdminSection>

              <AdminSection
                id="custom-relay"
                title={t("Custom relay")}
                icon="server-stack"
                actions={<ConfigSourceBadge source={sourceOf(c.relay_urls_source)} size="xs" />}
              >
                <p className="text-xs text-base-content/60">
                  {t(
                    "Use your own iroh relay instead of Mydia's. Separate several with commas. Leave empty for the default. iroh's public relays stay in the list, and the lowest-latency relay is used.",
                  )}
                </p>
                <RelayForm
                  config={c}
                  busy={update.isPending}
                  save={(urls) =>
                    run(
                      { relay_urls: urls },
                      t("Relay saved"),
                      t("Failed to save the relay"),
                      t("The relay is set by IROH_RELAY_URL and cannot be changed here."),
                    )
                  }
                />
              </AdminSection>

              <div className="alert bg-info/10 border-info/20 py-2.5">
                <Hero name="light-bulb" className="w-5 h-5 text-primary" />
                <div className="text-xs">
                  <span className="font-semibold">{t("Tip:")}</span>{" "}
                  {t(
                    "Use %{tailscale} for secure access from anywhere. Add your Tailscale address, for example %{example}.",
                    {
                      tailscale: "Tailscale",
                      example: "http://mydia.tail1234.ts.net:4000",
                    },
                  )}{" "}
                  <a
                    href="https://tailscale.com"
                    target="_blank"
                    rel="noopener"
                    className="link link-info font-medium"
                  >
                    {t("About Tailscale")}
                  </a>
                </div>
              </div>
            </>
          ) : (
            <div className="alert">
              <Hero name="device-phone-mobile" className="w-6 h-6 opacity-40" />
              <div>
                <div className="font-medium">{t("Connect Players from Anywhere")}</div>
                <div className="text-sm opacity-70">
                  {t(
                    "Enable remote access so your phone and tablet can connect to this Mydia server.",
                  )}
                </div>
              </div>
            </div>
          )}
        </>
      )}
      {adding && c && (
        <DirectUrlModal
          busy={update.isPending}
          onClose={() => setAdding(false)}
          onAdd={(url) =>
            setDirect(
              [...new Set([...c.direct_urls, url])],
              t("Direct URL added successfully"),
              t("Failed to add direct URL: %{reason}", { reason: t("unknown error") }),
              () => setAdding(false),
            )
          }
        />
      )}
    </AdminPage>
  );
}
