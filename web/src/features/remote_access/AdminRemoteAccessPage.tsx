import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { type RemoteConfig, configKey, configQuery, statusKey, statusQuery } from "./queries";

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

function SourceBadge({ source }: { source: string }) {
  const t = useT();
  switch (source) {
    case "env":
      return <span className="badge badge-info badge-xs">ENV</span>;
    case "database":
      return <span className="badge badge-primary badge-xs">DB</span>;
    case "yaml":
      return <span className="badge badge-secondary badge-xs">YAML</span>;
    default:
      return <span className="badge badge-ghost badge-xs">{t("Default")}</span>;
  }
}

const connectionTypeLabel = (t: T, kind: string | null | undefined) =>
  kind === "direct" ? t.pt("connection type", "Direct") : kind === "relay" ? t.pt("connection type", "Relay") : kind === "mixed" ? t.pt("connection type", "Mixed") : null;
const connectionTypeClass = (kind: string | null | undefined) =>
  kind === "direct" ? "text-success font-medium" : kind === "relay" ? "text-warning font-medium" : kind === "mixed" ? "text-primary font-medium" : "";

function Section({ id, title, count, actions, children }: { id: string; title: string; count?: number; actions?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-title`} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={`${id}-title`} className="text-lg font-semibold">
          {title}
          {count !== undefined && <span className="badge badge-sm ml-2">{count}</span>}
        </h2>
        {actions}
      </div>
      {children}
    </section>
  );
}

function UrlList({ id, urls, empty, row }: { id: string; urls: string[]; empty: string; row: (url: string) => ReactNode }) {
  if (urls.length === 0) return <p className="rounded-box bg-base-200 p-4 text-sm text-base-content/60">{empty}</p>;
  return (
    <ul id={id} className="divide-y divide-base-300 rounded-box bg-base-200">
      {urls.map((url) => (
        <li key={url} className="flex items-center justify-between gap-2 p-3">
          <code className="break-all font-mono text-sm">{url}</code>
          {row(url)}
        </li>
      ))}
    </ul>
  );
}

function DirectUrlModal({ onClose, onAdd, busy }: { onClose: () => void; onAdd: (url: string) => void; busy: boolean }) {
  const t = useT();
  const [url, setUrl] = useState("");
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (url.trim()) onAdd(url.trim());
  };
  return (
    <Modal id="direct-url-modal" title={t("Add direct URL")} subtitle={t("Where this server can be reached directly, e.g. on the same network")} onClose={onClose}>
      <form id="direct-url-form" onSubmit={submit}>
        <input
          type="url"
          name="url"
          aria-label={t("Add direct URL")}
          placeholder="https://mydia.local:4000"
          className="input input-bordered w-full"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={url.trim() === "" || busy}>
            {t.pt("direct url", "Add")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function RelayForm({ config, save, busy }: { config: RemoteConfig; save: (urls: string[]) => void; busy: boolean }) {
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
        <input
          type="text"
          name="relay_urls"
          aria-label={t("Custom relay")}
          className="input input-bordered w-full flex-1"
          placeholder="https://relay.example.com"
          autoComplete="off"
          value={value}
          disabled={locked}
          onChange={(e) => setValue(e.target.value)}
        />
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
        const detail = (error as { details?: { relay_urls?: string[] } } | undefined)?.details?.relay_urls?.[0];
        throw new UpdateFailure(response.status, detail?.match(/^(.*) is not an https URL$/)?.[1] ?? null);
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
          text: f?.badUrl ? t("%{url} is not an https URL.", { url: f.badUrl }) : f?.status === 403 ? locked : failed,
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
    <div className="space-y-6 p-4">
      <div>
        <h1 className="text-3xl font-bold">{t("Remote Access")}</h1>
        <p className="mt-1 text-base-content/70">{t("Reach this server from the player outside your network")}</p>
      </div>
      <FlashBanner flash={flash} />
      {config.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {c && (
        <>
          <div className="flex items-center justify-between">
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
            <div className="flex items-center gap-2">
              <SourceBadge source={c.enabled_source} />
              <input
                type="checkbox"
                role="switch"
                id="remote-access-toggle"
                aria-label={t("Allow player connections")}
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
              {t("Set by %{var}. Remove the variable to change it here.", { var: "ENABLE_REMOTE_ACCESS" })}
            </p>
          )}

          {enabled ? (
            <>
              <div id="p2p-status" className="flex flex-col gap-2 rounded-box border border-base-300 bg-base-200 p-4">
                <div className="flex items-center gap-3">
                  <div className={`h-3 w-3 shrink-0 rounded-full ${pairingAvailable ? "bg-success" : "animate-pulse bg-warning"}`} />
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-medium">
                      {pairingAvailable ? t("P2P Online") : running ? t("P2P Connecting...") : t("P2P Starting...")}
                    </div>
                    <div className="text-xs text-base-content/50">
                      {c.relay_connected ? <span className="text-success">{t("Relay connected")}</span> : <span className="text-warning">{t("Relay disconnected")}</span>}
                      {peers > 0 && (
                        <>
                          <span className="mx-1">·</span>
                          <span>{t.nt("%{count} device online", "%{count} devices online", peers)}</span>
                          {connection && (
                            <>
                              <span className="mx-1">·</span>
                              <span className={connectionTypeClass(c.connection_type)}>{connection}</span>
                            </>
                          )}
                        </>
                      )}
                    </div>
                  </div>
                  {c.node_id && (
                    <button
                      type="button"
                      className="link link-hover hidden items-center gap-1.5 text-xs text-base-content/40 lg:flex"
                      title={t("Copy Node ID: %{id}", { id: c.node_id })}
                      onClick={() => {
                        void navigator.clipboard?.writeText(c.node_id ?? "");
                        setFlash({ kind: "info", text: t("Node ID copied to clipboard") });
                      }}
                    >
                      <code className="font-mono">{c.node_id.slice(0, 8)}</code>
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-ghost btn-xs"
                    onClick={() => {
                      void Promise.all([config.refetch(), status.refetch()]).then(() => setFlash({ kind: "info", text: t("Status refreshed") }));
                    }}
                  >
                    {t("Refresh")}
                  </button>
                </div>
                <div className="mt-1 flex items-center gap-2 border-t border-base-300/50 pt-1">
                  <span className="text-xs text-base-content/40">{t("Relay:")}</span>
                  <code className="flex-1 truncate font-mono text-xs text-base-content/50">{c.relay_url ?? t("(connecting...)")}</code>
                  <a href="https://www.iroh.computer/" target="_blank" rel="noopener noreferrer" className="shrink-0 text-xs text-base-content/30" title={t("P2P powered by iroh")}>
                    iroh
                  </a>
                </div>
              </div>

              <Section
                id="direct-urls"
                title={t("Direct URLs")}
                count={c.direct_urls.length}
                actions={
                  <button type="button" className="btn btn-sm btn-ghost" onClick={() => setAdding(true)}>
                    {t("Add URL")}
                  </button>
                }
              >
                <p className="text-xs text-base-content/60">
                  {t("Direct URLs allow the app to bypass the relay when on the same network for faster streaming.")}
                </p>
                <UrlList
                  id="direct-urls-list"
                  urls={c.direct_urls}
                  empty={t("No manual URLs yet. Add one so the player can skip the relay.")}
                  row={(url) => (
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs text-error"
                      aria-label={`${t("Remove URL")}: ${url}`}
                      onClick={() =>
                        setDirect(
                          c.direct_urls.filter((u) => u !== url),
                          t("Direct URL removed successfully"),
                          t("Failed to remove direct URL: %{reason}", { reason: t("unknown error") }),
                        )
                      }
                    >
                      {t("Remove URL")}
                    </button>
                  )}
                />
              </Section>

              <Section id="detected-urls" title={t("Auto-detected URLs")} count={c.detected_direct_urls.length}>
                <UrlList
                  id="detected-urls-list"
                  urls={c.detected_direct_urls}
                  empty={t("No URLs detected. Check the server's network configuration.")}
                  row={() => <span className="badge badge-sm badge-outline">{t("Auto")}</span>}
                />
              </Section>

              <Section id="custom-relay" title={t("Custom relay")} actions={<SourceBadge source={c.relay_urls_source} />}>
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
              </Section>

              <div className="alert border-info/20 bg-info/10 py-2.5 text-xs">
                <span>
                  <span className="font-semibold">{t("Tip:")}</span>{" "}
                  {t("Use %{tailscale} for secure access from anywhere. Add your Tailscale address, for example %{example}.", {
                    tailscale: "Tailscale",
                    example: "http://mydia.tail1234.ts.net:4000",
                  })}{" "}
                  <a href="https://tailscale.com" target="_blank" rel="noopener noreferrer" className="link link-info font-medium">
                    {t("About Tailscale")}
                  </a>
                </span>
              </div>
            </>
          ) : (
            <div className="alert">
              <div>
                <div className="font-medium">{t("Connect Players from Anywhere")}</div>
                <div className="text-sm opacity-70">{t("Enable remote access so your phone and tablet can connect to this Mydia server.")}</div>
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
    </div>
  );
}
