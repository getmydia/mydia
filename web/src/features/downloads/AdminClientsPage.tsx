import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { type Flash, showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText } from "../accounts/adminUi";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  EnvLockBadge,
  RowAction,
  RowActions,
} from "./AdminList";
import { AdminPage } from "./AdminPage";
import {
  type ClientConfigInput,
  type ClientSummary,
  type ClientType,
  type ClientView,
  clientQuery,
  clientsQuery,
  createClient,
  deleteClient,
  downloadsKeys,
  type HealthResult,
  testClient,
  testClientInput,
  updateClient,
} from "./api";
import { BuiltInPanel } from "./BuiltInPanel";
import {
  formatDuration,
  healthBadgeClass,
  healthDetails,
  healthLabel,
  type Translate,
} from "./format";
import { HeroIcon } from "./heroIcons";
import { isOn, type RemoteFetch, SeedboxSection } from "./SeedboxSection";

const CLIENT_TYPES: { value: ClientType; label: string }[] = [
  { value: "qbittorrent", label: "qBittorrent" },
  { value: "transmission", label: "Transmission" },
  { value: "rqbit", label: "rqbit" },
  { value: "rtorrent", label: "rTorrent" },
  { value: "blackhole", label: "Blackhole" },
  { value: "sabnzbd", label: "SABnzbd" },
  { value: "nzbget", label: "NZBGet" },
  { value: "debrid", label: "Debrid" },
];

const CATEGORY_TYPES: ClientType[] = [
  "qbittorrent",
  "transmission",
  "rtorrent",
  "sabnzbd",
  "nzbget",
];
const PRIORITY_PROFILE_TYPES: ClientType[] = CATEGORY_TYPES;
/** The clients that can point at a remote host reachable over SFTP. */
const REMOTE_FETCH_TYPES: ClientType[] = ["qbittorrent", "transmission", "rqbit", "rtorrent"];
/** `StallDetector.escalation_minutes/1`: give up this many grace periods after flagging. */
const STALL_ESCALATION = 3;
const EXTERNAL_TORRENT_TYPES: ClientType[] = ["qbittorrent", "transmission", "rqbit"];
const DEBRID_PROVIDERS = [
  ["real_debrid", "Real-Debrid"],
  ["all_debrid", "AllDebrid"],
  ["premiumize", "Premiumize"],
  ["tor_box", "TorBox"],
] as const;

const DEFAULT_PORTS: Partial<Record<ClientType, string>> = {
  qbittorrent: "8080",
  transmission: "9091",
  rqbit: "3030",
  rtorrent: "80",
  sabnzbd: "8080",
  nzbget: "6789",
};

const PRIORITY_TIERS = [
  ["verylow", "Very Low"],
  ["low", "Low"],
  ["normal", "Normal"],
  ["high", "High"],
  ["veryhigh", "Very High"],
] as const;

const PRIORITY_PLACEHOLDERS: Partial<Record<ClientType, Record<string, string>>> = {
  sabnzbd: { verylow: "-100", low: "-1", normal: "0", high: "1", veryhigh: "2" },
  nzbget: { verylow: "-100", low: "-50", normal: "0", high: "50", veryhigh: "100" },
  transmission: { verylow: "-1", low: "-1", normal: "0", high: "1", veryhigh: "1" },
  rtorrent: { verylow: "0", low: "1", normal: "2", high: "3", veryhigh: "3" },
};

const CATEGORY_KEYS = [
  ["movie", "Movies"],
  ["tv", "TV Shows"],
  ["music", "Music"],
] as const;

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

const CATEGORY_AWARE_TYPES: ClientType[] = [
  "qbittorrent",
  "transmission",
  "rtorrent",
  "sabnzbd",
  "nzbget",
];

function providerLabel(provider: string | null | undefined): string {
  switch (provider) {
    case "real_debrid":
      return "Real-Debrid";
    case "all_debrid":
      return "AllDebrid";
    case "premiumize":
      return "Premiumize";
    case "tor_box":
      return "TorBox";
    default:
      return `Unknown (${JSON.stringify(provider)})`;
  }
}

/** `Components.endpoint_label/1`. */
function endpointLabel(t: Translate, client: ClientSummary): string {
  if (client.type === "blackhole") {
    return client.watch_folder || t("No watch folder");
  }
  if (client.type === "debrid") {
    return client.provider ? providerLabel(client.provider) : t("No provider");
  }
  return `${client.use_ssl ? "https://" : "http://"}${client.host ?? ""}:${client.port ?? ""}`;
}

/** `CategoryRoutingComponents.category_summary/1`. */
function categorySummary(t: Translate, client: ClientSummary): string {
  const categories = asRecord(client.categories);
  const present = (value: unknown) =>
    typeof value === "string" && value.trim() !== "" ? value.trim() : null;
  const legacy = present(client.category);
  const resolved: [string, string][] = [];
  for (const [key, label] of [
    ["movie", t("Movies")],
    ["tv", t("TV Shows")],
    ["music", t("Music")],
  ] as const) {
    const value = present(categories[key]) ?? legacy;
    if (value) {
      resolved.push([label, value]);
    }
  }
  const unique = new Set(resolved.map(([, value]) => value));
  if (unique.size === 0) {
    return t("No category");
  }
  if (unique.size === 1 && resolved.length === 3) {
    return t("Category: %{category}", { category: resolved[0][1] });
  }
  return resolved
    .map(([label, value]) =>
      t("%{content_type}: %{category}", { content_type: label, category: value }),
    )
    .join(", ");
}

function externalTorrentsLabel(t: Translate, mode: string): string {
  switch (mode) {
    case "adopt":
      return t("Adopt any match");
    case "category_only":
      return t("Only my category");
    case "ignore":
      return t("Ignore");
    default:
      return mode;
  }
}

/** `/admin/clients` (`AdminDownloadClientsLive.Index`). */
export function AdminClientsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const clients = useQuery(clientsQuery());
  const [editing, setEditing] = useState<string | "new" | null>(null);
  const [deleting, setDeleting] = useState<ClientSummary | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Download Clients")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.clients() });

  const test = useMutation({
    mutationFn: (client: ClientSummary) => testClient(client.id),
    onSuccess: (health) => {
      showFlash(connectionTestFlash(t, health));
      void refresh();
    },
    onError: (e, client) => {
      showFlash({
        kind: "error",
        text: t("Failed to test download client: %{reason}", {
          reason: errorText(e, client.name),
        }),
      });
    },
  });

  const remove = useMutation({
    mutationFn: (client: ClientSummary) => deleteClient(client.id),
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Download client deleted successfully") });
      setDeleting(null);
      void refresh();
    },
    onError: (e, client) => {
      showFlash({
        kind: "error",
        text: t("Failed to delete download client: %{reason}", {
          reason: errorText(e, client.name),
        }),
      });
      setDeleting(null);
      void refresh();
    },
  });

  const rows = clients.data ?? [];

  return (
    <AdminPage
      page="clients"
      count={clients.data ? rows.length : null}
      actions={
        <button
          type="button"
          id="new-download-client"
          className="btn btn-sm btn-primary"
          onClick={() => setEditing("new")}
        >
          <HeroIcon name="plus" className="w-4 h-4" /> {t("New")}
        </button>
      }
    >
      <BuiltInPanel onFlash={showFlash} />

      {clients.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load download clients")}</span>
          <button type="button" className="btn btn-sm" onClick={() => void clients.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {clients.data && (
        <AdminList
          id="download-clients"
          items={rows}
          empty={t(
            "No download clients configured yet. Add qBittorrent or Transmission to get started.",
          )}
          row={(client) => {
            const health = client.health;
            const details = healthDetails(health);
            const version = typeof details.version === "string" ? details.version : null;
            const status =
              health.status === "healthy" || health.status === "unhealthy"
                ? health.status
                : "unknown";
            const external = client.external_torrents;
            return (
              <AdminRow
                key={client.id}
                id={`download-client-${client.id}`}
                title={
                  <>
                    {client.name} {client.runtime && <EnvLockBadge />}
                  </>
                }
                descriptor={
                  <>
                    <span className="font-mono">{endpointLabel(t, client)}</span>{" "}
                    {CATEGORY_AWARE_TYPES.includes(client.type) && (
                      <span id={`client-category-${client.id}`} className="ml-2">
                        {categorySummary(t, client)}
                      </span>
                    )}{" "}
                    {external && external !== "auto" && (
                      <span className="ml-2">
                        {t("External: %{mode}", { mode: externalTorrentsLabel(t, external) })}
                      </span>
                    )}
                  </>
                }
                badges={
                  <>
                    <span className="badge badge-sm badge-outline">{client.type}</span>
                    <span
                      id={`client-priority-${client.id}`}
                      className="badge badge-sm badge-outline"
                      title={t("Grabs go to the enabled client with the lowest priority")}
                    >
                      {t("Priority %{priority}", { priority: client.priority })}
                    </span>
                    {client.remote_fetch_enabled && (
                      <span
                        className="badge badge-sm badge-outline gap-1"
                        title={t("Pulls completed torrents from a remote seedbox over SFTP")}
                      >
                        <HeroIcon name="cloud-arrow-down" className="w-3 h-3" /> {t("Seedbox")}
                      </span>
                    )}
                    <span
                      className={`badge badge-sm ${client.enabled ? "badge-success" : "badge-ghost"}`}
                    >
                      {client.enabled ? t("Enabled") : t("Disabled")}
                    </span>
                    <span className={`badge badge-sm ${healthBadgeClass(status)}`}>
                      <HeroIcon
                        name={
                          status === "healthy"
                            ? "check-circle"
                            : status === "unhealthy"
                              ? "x-circle"
                              : "question-mark-circle"
                        }
                        className="w-3 h-3 mr-1"
                      />
                      {healthLabel(t, { ...health, status })}
                    </span>
                    {status === "unhealthy" && health.error && (
                      <div className="tooltip tooltip-left" data-tip={serverText(health.error)}>
                        <HeroIcon name="information-circle" className="w-4 h-4 text-error" />
                      </div>
                    )}
                    {status === "healthy" && version && (
                      <div
                        className="tooltip tooltip-left"
                        data-tip={t("Version: %{version}", { version })}
                      >
                        <HeroIcon name="information-circle" className="w-4 h-4 text-success" />
                      </div>
                    )}
                  </>
                }
                actions={
                  <RowActions>
                    <RowAction
                      id={`test-download-client-${client.id}`}
                      icon="signal"
                      title={t("Test connection")}
                      loading={test.isPending && test.variables?.id === client.id}
                      onClick={() => test.mutate(client)}
                    />
                    <RowAction
                      id={`edit-download-client-${client.id}`}
                      icon="pencil"
                      title={t("Edit")}
                      disabled={client.runtime}
                      disabledReason={
                        client.runtime ? t("Cannot edit runtime-configured clients") : null
                      }
                      onClick={() => setEditing(client.id)}
                    />
                    <RowAction
                      id={`delete-download-client-${client.id}`}
                      icon="trash"
                      title={t("Delete")}
                      destructive
                      disabled={client.runtime}
                      disabledReason={
                        client.runtime ? t("Cannot delete runtime-configured clients") : null
                      }
                      onClick={() => setDeleting(client)}
                    />
                  </RowActions>
                }
              />
            );
          }}
        />
      )}

      {rows.length > 0 && (
        <div
          id="download-clients-seeding-note"
          className="flex gap-2 mt-4 text-sm text-base-content/70"
        >
          <HeroIcon name="arrow-up-circle" className="size-4 shrink-0 mt-0.5" />
          <p>
            {t(
              "When Mydia grabs a release from a tracker with seeding rules, qBittorrent receives the minimum ratio and seed time, and Transmission the minimum ratio. rTorrent and rqbit receive nothing. On every torrent client, Remove After Import waits until the tracker's rules are met.",
            )}
          </p>
        </div>
      )}

      {editing !== null && (
        <ClientModal
          clientId={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            showFlash({ kind: "info", text: t("Download client saved successfully") });
            void refresh();
          }}
        />
      )}

      {deleting && (
        <AdminModal
          id="delete-download-client-modal"
          tone="error"
          icon="trash"
          title={t("Delete '%{name}'?", { name: deleting.name })}
          onClose={() => setDeleting(null)}
          actions={
            <>
              <button
                type="button"
                className="btn btn-ghost"
                id="cancel-delete-download-client"
                onClick={() => setDeleting(null)}
              >
                {t("Cancel")}
              </button>
              <button
                type="button"
                className="btn btn-error"
                id="confirm-delete-download-client"
                disabled={remove.isPending}
                onClick={() => remove.mutate(deleting)}
              >
                {t("Delete client")}
              </button>
            </>
          }
        >
          {deleting.pending_download_count > 0 ? (
            <p className="py-2">
              {t.nt(
                "%{count} download is still waiting on this client. Deleting it will not stop them in the client itself, and the ones still in flight move to the Issues tab where you can clear them. If you re-add a client holding these same torrents, Mydia picks them back up automatically.",
                "%{count} downloads are still waiting on this client. Deleting it will not stop them in the client itself, and the ones still in flight move to the Issues tab where you can clear them. If you re-add a client holding these same torrents, Mydia picks them back up automatically.",
                deleting.pending_download_count,
                { count: deleting.pending_download_count },
              )}
            </p>
          ) : (
            <p className="py-2">{t("No downloads are waiting on this client.")}</p>
          )}
        </AdminModal>
      )}
    </AdminPage>
  );
}

function connectionSuccessMessage(t: Translate, details: Record<string, unknown>): string {
  if (typeof details.version === "string") {
    return t("Connection successful! Version: %{version}", { version: details.version });
  }
  if (typeof details.rpc_version === "string") {
    return t("Connection successful! RPC Version: %{version}", { version: details.rpc_version });
  }
  return t("Connection successful! Connected");
}

/** What a connection test found. */
function connectionTestFlash(t: Translate, health: HealthResult): Flash {
  return health.status === "healthy"
    ? { kind: "info", text: connectionSuccessMessage(t, healthDetails(health)) }
    : {
        kind: "error",
        text: t("Connection failed: %{error}", {
          error: health.error ? serverText(health.error) : healthLabel(t, health),
        }),
      };
}

function ClientModal({
  clientId,
  onClose,
  onSaved,
}: {
  clientId: string | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const detail = useQuery({ ...clientQuery(clientId ?? ""), enabled: clientId !== null });
  if (clientId !== null && !detail.data) {
    return (
      <AdminModal
        id="download-client-modal"
        icon="pencil-square"
        title={t("Edit Download Client")}
        subtitle={t("Update client settings")}
        onClose={onClose}
      >
        {detail.isError ? (
          <div role="alert" className="alert alert-error">
            <span>{t("Failed to load download client")}</span>
          </div>
        ) : (
          <p className="text-base-content/60">{t("Loading…")}</p>
        )}
      </AdminModal>
    );
  }
  return (
    <ClientForm
      key={clientId ?? "new"}
      existing={detail.data ?? null}
      onClose={onClose}
      onSaved={onSaved}
    />
  );
}

function ClientForm({
  existing,
  onClose,
  onSaved,
}: {
  existing: ClientView | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const existingSettings = asRecord(existing?.connection_settings);
  const existingCategories = asRecord(existing?.categories);
  const existingProfile = asRecord(existing?.priority_profile);
  // A client from before per-content-type categories starts from its single
  // one, which saving then writes for every type.
  const legacyCategory =
    Object.keys(existingCategories).length === 0 ? (existing?.category ?? "") : "";
  const initialType = existing?.type ?? "qbittorrent";

  const [name, setName] = useState(existing?.name ?? "");
  const [type, setType] = useState<ClientType>(initialType);
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [priority, setPriority] = useState(String(existing?.priority ?? 1));
  const [host, setHost] = useState(existing?.host ?? "");
  const [port, setPort] = useState(
    existing?.port != null ? String(existing.port) : (DEFAULT_PORTS[initialType] ?? ""),
  );
  const [useSsl, setUseSsl] = useState(existing?.use_ssl ?? false);
  const [urlBase, setUrlBase] = useState(existing?.url_base ?? "");
  const [webUiUrl, setWebUiUrl] = useState(existing?.web_ui_url ?? "");
  const [username, setUsername] = useState(existing?.username ?? "");
  const [password, setPassword] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [downloadDirectory, setDownloadDirectory] = useState(existing?.download_directory ?? "");
  const [removeCompleted, setRemoveCompleted] = useState(existing?.remove_completed ?? false);
  const [externalTorrents, setExternalTorrents] = useState(existing?.external_torrents ?? "auto");
  const [graceMinutes, setGraceMinutes] = useState(
    String(existing?.incomplete_grace_minutes ?? (initialType === "debrid" ? 1440 : 60)),
  );
  const [watchFolder, setWatchFolder] = useState(String(existingSettings.watch_folder ?? ""));
  const [completedFolder, setCompletedFolder] = useState(
    String(existingSettings.completed_folder ?? ""),
  );
  const [useCategorySubfolders, setUseCategorySubfolders] = useState(
    existingSettings.use_category_subfolders === true ||
      existingSettings.use_category_subfolders === "true",
  );
  const [provider, setProvider] = useState(String(existingSettings.provider ?? "real_debrid"));
  const [categories, setCategories] = useState<Record<string, string>>({
    movie: String(existingCategories.movie ?? legacyCategory),
    tv: String(existingCategories.tv ?? legacyCategory),
    music: String(existingCategories.music ?? legacyCategory),
  });
  const [priorityProfile, setPriorityProfile] = useState<Record<string, string>>({
    verylow: String(existingProfile.verylow ?? ""),
    low: String(existingProfile.low ?? ""),
    normal: String(existingProfile.normal ?? ""),
    high: String(existingProfile.high ?? ""),
    veryhigh: String(existingProfile.veryhigh ?? ""),
  });
  const [remoteFetch, setRemoteFetch] = useState<RemoteFetch>(
    asRecord(existingSettings.remote_fetch),
  );
  const [generalError, setGeneralError] = useState<string | null>(null);

  const isNetwork = type !== "blackhole" && type !== "debrid";
  const categoryCapable = CATEGORY_TYPES.includes(type);
  const profileCapable = PRIORITY_PROFILE_TYPES.includes(type);
  const externalCapable = EXTERNAL_TORRENT_TYPES.includes(type);

  const remoteFetchCapable = REMOTE_FETCH_TYPES.includes(type);

  const input = (): ClientConfigInput => {
    const settings: Record<string, unknown> = { ...existingSettings };
    if (!remoteFetchCapable) {
      delete settings.remote_fetch;
    } else if (Object.keys(remoteFetch).length > 0) {
      // The form shows these defaults, so they are what is saved.
      settings.remote_fetch = { port: "22", auth_method: "password", ...remoteFetch };
    }
    if (type === "blackhole") {
      settings.watch_folder = watchFolder.trim();
      settings.completed_folder = completedFolder.trim();
      settings.use_category_subfolders = useCategorySubfolders;
    } else if (type === "debrid") {
      settings.provider = provider;
    }
    const cleanedCategories: Record<string, string> = {};
    for (const [key, value] of Object.entries(categories)) {
      if (value.trim()) {
        cleanedCategories[key] = value.trim();
      }
    }
    const cleanedProfile: Record<string, string> = {};
    for (const [key, value] of Object.entries(priorityProfile)) {
      if (value.trim()) {
        cleanedProfile[key] = value.trim();
      }
    }
    const parsedPriority = Number.parseInt(priority, 10);
    const parsedPort = Number.parseInt(port, 10);
    const parsedGrace = Number.parseInt(graceMinutes, 10);
    return {
      name: name.trim(),
      type,
      enabled,
      priority: Number.isFinite(parsedPriority) ? parsedPriority : 1,
      ...(isNetwork
        ? {
            host: host.trim(),
            port: Number.isFinite(parsedPort) ? parsedPort : undefined,
            use_ssl: useSsl,
            username: username.trim(),
            url_base: urlBase.trim(),
            web_ui_url: webUiUrl.trim(),
            download_directory: downloadDirectory.trim(),
          }
        : {}),
      ...(type === "debrid" ? { download_directory: downloadDirectory.trim() } : {}),
      ...(password ? { password } : {}),
      ...(apiKey ? { api_key: apiKey } : {}),
      categories: categoryCapable ? cleanedCategories : {},
      ...(categoryCapable ? { category: "" } : {}),
      priority_profile: profileCapable ? cleanedProfile : {},
      incomplete_grace_minutes: Number.isFinite(parsedGrace) ? parsedGrace : 60,
      connection_settings: settings,
      remove_completed: removeCompleted,
      external_torrents: externalCapable ? externalTorrents : "auto",
    };
  };

  const save = useMutation({
    mutationFn: async () => (existing ? updateClient(existing.id, input()) : createClient(input())),
    onSuccess: onSaved,
    onError: (e) => {
      setGeneralError(errorText(e, t("Failed to save download client")));
    },
  });

  const test = useMutation({
    mutationFn: () => testClientInput(existing?.id ?? null, input()),
    onSuccess: (health) => showFlash(connectionTestFlash(t, health)),
    onError: (e) =>
      showFlash({
        kind: "error",
        text: t("Connection failed: %{error}", { error: errorText(e, t("An error occurred")) }),
      }),
  });
  const grace = Number.parseInt(graceMinutes, 10) > 0 ? Number.parseInt(graceMinutes, 10) : 60;

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setGeneralError(null);
    if (!name.trim()) {
      setGeneralError(t("name can't be blank"));
      return;
    }
    if (isNetwork && !host.trim()) {
      setGeneralError(t("host can't be blank"));
      return;
    }
    if (isNetwork) {
      const n = Number.parseInt(port, 10);
      if (!Number.isFinite(n) || n < 1 || n > 65535) {
        setGeneralError(t("port must be less than 65536 and greater than 0"));
        return;
      }
    }
    if (type === "blackhole" && (!watchFolder.trim() || !completedFolder.trim())) {
      setGeneralError(t("connection_settings must include watch_folder and completed_folder"));
      return;
    }
    if (type === "debrid" && !apiKey && !existing?.has_api_key) {
      setGeneralError(t("api_key can't be blank"));
      return;
    }
    const p = Number.parseInt(priority, 10);
    if (Number.isFinite(p) && p <= 0) {
      setGeneralError(t("priority must be greater than 0"));
      return;
    }
    save.mutate();
  };

  const changeType = (next: ClientType) => {
    const previousDefault = DEFAULT_PORTS[type];
    setType(next);
    if (next !== "blackhole" && next !== "debrid" && (!port || port === previousDefault)) {
      setPort(DEFAULT_PORTS[next] ?? "");
    }
  };

  const field = (
    id: string,
    label: string,
    value: string,
    setValue: (value: string) => void,
    extra: Record<string, unknown> = {},
  ) => (
    <div>
      <label htmlFor={id} className="label-text mb-1 block">
        {label}
      </label>
      <input
        id={id}
        className="input input-bordered w-full"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        {...extra}
      />
    </div>
  );

  const placeholders =
    type === "qbittorrent"
      ? Object.fromEntries(PRIORITY_TIERS.map(([key]) => [key, t("(unset)")]))
      : (PRIORITY_PLACEHOLDERS[type] ?? {});

  return (
    <AdminModal
      id="download-client-modal"
      icon={existing ? "pencil-square" : "plus-circle"}
      title={existing ? t("Edit Download Client") : t("Add Download Client")}
      subtitle={existing ? t("Update client settings") : t("Configure a new download client")}
      headerAside={
        <label className="flex cursor-pointer items-center gap-2">
          <span className="text-sm">{t("Enabled")}</span>
          <input
            id="download-client-enabled"
            type="checkbox"
            className="toggle toggle-success toggle-sm"
            checked={enabled}
            onChange={(e) => setEnabled(e.target.checked)}
          />
        </label>
      }
      onClose={onClose}
    >
      {generalError && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{generalError}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          {field("download-client-name", t("Name"), name, setName)}
          <div>
            <label htmlFor="download-client-type" className="label-text mb-1 block">
              {t.pt("download client", "Type")}
            </label>
            <select
              id="download-client-type"
              className="select select-bordered w-full"
              value={type}
              onChange={(e) => changeType(e.target.value as ClientType)}
            >
              {CLIENT_TYPES.map((option) => (
                <option key={option.value} value={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label htmlFor="download-client-priority" className="label-text mb-1 block">
              {t("Priority")}
            </label>
            <input
              id="download-client-priority"
              type="number"
              className="input input-bordered w-full"
              value={priority}
              onChange={(e) => setPriority(e.target.value)}
            />
          </div>
        </div>

        <div className="divider my-1" />

        {isNetwork && (
          <div className="space-y-3">
            <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="server" className="w-4 h-4" /> {t("Connection")}
            </h4>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              {field("download-client-host", t("Host"), host, setHost, {
                placeholder: "localhost",
              })}
              {field("download-client-port", t("Port"), port, setPort, { type: "number" })}
              <label className="flex cursor-pointer items-center gap-2 pt-6">
                <input
                  id="download-client-ssl"
                  type="checkbox"
                  className="checkbox checkbox-sm"
                  checked={useSsl}
                  onChange={(e) => setUseSsl(e.target.checked)}
                />
                <span className="label-text">{t("SSL")}</span>
              </label>
            </div>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {field("download-client-username", t("Username"), username, setUsername, {
                autoComplete: "off",
              })}
              {field("download-client-password", t("Password"), password, setPassword, {
                type: "password",
                autoComplete: "new-password",
                placeholder: existing?.has_password ? t("Leave blank to keep") : undefined,
              })}
            </div>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              <div>
                {field("download-client-api-key", t("API Key"), apiKey, setApiKey, {
                  type: "password",
                  autoComplete: "new-password",
                  placeholder: existing?.has_api_key ? t("Leave blank to keep") : undefined,
                })}
                {type === "sabnzbd" && (
                  <p className="mt-1 text-xs text-base-content/60">
                    {t("Config > General > API Key in SABnzbd, not the NZB Key")}
                  </p>
                )}
              </div>
              {field("download-client-url-base", t("URL Base"), urlBase, setUrlBase, {
                placeholder: "/transmission/",
              })}
            </div>
            <div>
              <label htmlFor="download-client-web-ui-url" className="label-text mb-1 block">
                {t("Web UI URL (optional)")}
              </label>
              <input
                id="download-client-web-ui-url"
                type="url"
                className="input input-bordered w-full"
                value={webUiUrl}
                placeholder="https://qbittorrent.example.org"
                onChange={(e) => setWebUiUrl(e.target.value)}
              />
              <p className="mt-1 text-xs text-base-content/60">
                {t(
                  "Address your browser uses to open this client. Leave blank to use host and port.",
                )}
              </p>
            </div>
            <div>
              {field(
                "download-client-download-directory",
                t("Download Directory"),
                downloadDirectory,
                setDownloadDirectory,
                { "aria-describedby": "download-client-download-directory-help" },
              )}
              <p
                id="download-client-download-directory-help"
                className="mt-1 text-xs text-base-content/60"
              >
                {remoteFetchCapable && isOn(remoteFetch.enabled)
                  ? t(
                      "Where Mydia saves the files it fetches from the seedbox before importing them.",
                    )
                  : t(
                      "The shared folder this client saves all its downloads in. Set it so that Mydia never imports that whole folder as one download, and can list a download's files when you match them by hand. It does not change where the client saves files. If Mydia sees the folder at another path, add a path mapping.",
                    )}
              </p>
            </div>
          </div>
        )}

        {type === "blackhole" && (
          <div className="space-y-3">
            <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="folder" className="w-4 h-4" /> {t("Folder Settings")}
            </h4>
            <p className="text-xs text-base-content/60">
              {t("Blackhole writes .torrent files to a watch folder for external processing.")}
            </p>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              {field(
                "download-client-watch-folder",
                t("Watch Folder"),
                watchFolder,
                setWatchFolder,
                {
                  placeholder: "/path/to/watch",
                },
              )}
              {field(
                "download-client-completed-folder",
                t("Completed Folder"),
                completedFolder,
                setCompletedFolder,
                { placeholder: "/path/to/completed" },
              )}
            </div>
            <label className="flex cursor-pointer items-center gap-2">
              <input
                id="download-client-category-subfolders"
                type="checkbox"
                className="toggle toggle-primary toggle-sm"
                checked={useCategorySubfolders}
                onChange={(e) => setUseCategorySubfolders(e.target.checked)}
              />
              <span className="label-text">
                {t("Category Subfolders")}
                <span className="block text-xs text-base-content/50">
                  {t("Create movies/tv subfolders")}
                </span>
              </span>
            </label>
          </div>
        )}

        {type === "debrid" && (
          <div className="space-y-3">
            <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="cloud" className="w-4 h-4" /> {t("Debrid Service")}
            </h4>
            <p className="alert alert-info text-sm">
              {t(
                "Releases are submitted to your chosen provider and downloaded on their infrastructure. Your IP never participates in the swarm.",
              )}
            </p>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              <div>
                <label htmlFor="download-client-provider" className="label-text mb-1 block">
                  {t("Provider")}
                </label>
                <select
                  id="download-client-provider"
                  className="select select-bordered w-full"
                  value={provider}
                  onChange={(e) => setProvider(e.target.value)}
                >
                  {DEBRID_PROVIDERS.map(([value, label]) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </select>
              </div>
              {field("download-client-api-key", t("API Key"), apiKey, setApiKey, {
                type: "password",
                autoComplete: "new-password",
                placeholder: existing?.has_api_key ? t("Leave blank to keep") : undefined,
              })}
            </div>
            {field(
              "download-client-download-directory",
              t("Download Directory (optional)"),
              downloadDirectory,
              setDownloadDirectory,
              { placeholder: "/data/debrid-downloads" },
            )}
            <p className="text-xs text-base-content/60">
              {t(
                "Where Mydia writes files pulled from the debrid provider before importing them into your library. Defaults to %{default_dir} when the standard %{data_dir} volume is mounted, otherwise the system temp directory. Override only if you need a specific filesystem (e.g., a faster disk or one with more headroom).",
                { default_dir: "/data/debrid-downloads", data_dir: "/data" },
              )}
            </p>
          </div>
        )}

        {categoryCapable && (
          <div className="space-y-2" id="download-client-categories">
            <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="tag" className="w-4 h-4" /> {t("Categories")}
            </h4>
            {legacyCategory !== "" && (
              <div className="alert alert-warning text-sm py-2">
                <HeroIcon name="information-circle" className="w-4 h-4" />
                <span>
                  {t(
                    "This client uses the legacy single category %{category} for all content types. Saving will migrate it to per-content-type categories below.",
                    { category: legacyCategory },
                  )}
                </span>
              </div>
            )}
            <p className="text-xs text-base-content/50">
              {t("Optional. Routes downloads to the right client-side category by content type.")}
            </p>
            <p className="text-xs text-base-content/50">
              {t("Leave blank to add torrents without a category.")}
            </p>
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              {CATEGORY_KEYS.map(([key, label]) => (
                <div key={key}>
                  <label
                    htmlFor={`download-client-categories-${key}`}
                    className="label-text mb-1 block"
                  >
                    {t(label)}
                  </label>
                  <input
                    id={`download-client-categories-${key}`}
                    className="input input-bordered w-full"
                    value={categories[key] ?? ""}
                    onChange={(e) => setCategories({ ...categories, [key]: e.target.value })}
                  />
                </div>
              ))}
            </div>
          </div>
        )}

        {externalCapable && (
          <div className="space-y-2" id="download-client-external-torrents-section">
            <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="inbox-stack" className="w-4 h-4" /> {t("External torrents")}
            </h4>
            <p className="text-xs text-base-content/50">
              {t(
                "What Mydia does with torrents already in this client that it did not add. Anything Mydia does not adopt stays visible under Downloads, External, where you can match it by hand.",
              )}
            </p>
            <label htmlFor="download-client-external-torrents" className="label-text mb-1 block">
              {t("Mode")}
            </label>
            <select
              id="download-client-external-torrents"
              className="select select-bordered w-full"
              value={externalTorrents}
              onChange={(e) => setExternalTorrents(e.target.value)}
            >
              <option value="auto">{t("Automatic (recommended)")}</option>
              <option value="adopt">{t("Adopt any match")}</option>
              {type !== "rqbit" && <option value="category_only">{t("Only my category")}</option>}
              <option value="ignore">{t("Ignore")}</option>
            </select>
            <ul className="list-inside list-disc space-y-1 text-xs text-base-content/50">
              <li>
                {t(
                  "Automatic uses your category when you have one set, and adopts any library match otherwise.",
                )}
              </li>
              <li>
                {t(
                  "Adopt any match imports every torrent here that matches something in your library.",
                )}
              </li>
              {type !== "rqbit" && (
                <li>
                  {t(
                    "Only my category imports only torrents tagged with this client's configured category.",
                  )}
                </li>
              )}
              <li>
                {t(
                  "Ignore never imports from this client. Use this for a client you manage yourself.",
                )}
              </li>
            </ul>
          </div>
        )}

        <div>
          <label htmlFor="download-client-grace-minutes" className="label-text mb-1 block">
            {t("Stalled timeout (minutes)")}
          </label>
          <input
            id="download-client-grace-minutes"
            type="number"
            min={1}
            className="input input-bordered w-full"
            value={graceMinutes}
            onChange={(e) => setGraceMinutes(e.target.value)}
          />
          <p className="mt-1 text-xs text-base-content/50">
            {t(
              "Flagged as stalled after %{grace} without progress. If it still hasn't moved %{escalation} later (%{total} total), Mydia removes it and searches for a different release.",
              {
                grace: formatDuration(t, grace * 60),
                escalation: formatDuration(t, grace * STALL_ESCALATION * 60),
                total: formatDuration(t, grace * (1 + STALL_ESCALATION) * 60),
              },
            )}
          </p>
        </div>

        {profileCapable && (
          <details
            className="collapse collapse-arrow bg-base-200"
            id="download-client-priority-profile"
          >
            <summary className="collapse-title flex flex-wrap items-center gap-2 text-sm font-medium">
              <HeroIcon name="bolt" className="w-4 h-4 text-base-content/60" />
              <span>{t("Advanced: Priority profile")}</span>
              <span className="text-xs text-base-content/50">
                {t("(overrides the per-tier value sent to the client)")}
              </span>
            </summary>
            <div className="collapse-content space-y-2">
              <p className="text-xs text-base-content/50">
                {t(
                  "Map each abstract priority tier to the value this client understands. Leave blank to use the adapter's built-in default (shown as placeholder).",
                )}
              </p>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
                {PRIORITY_TIERS.map(([key, label]) => (
                  <div key={key}>
                    <label
                      htmlFor={`download-client-priority-${key}`}
                      className="label-text mb-1 block"
                    >
                      {t(label)}
                    </label>
                    <input
                      id={`download-client-priority-${key}`}
                      className="input input-bordered w-full"
                      placeholder={placeholders[key] ?? ""}
                      value={priorityProfile[key] ?? ""}
                      onChange={(e) =>
                        setPriorityProfile({ ...priorityProfile, [key]: e.target.value })
                      }
                    />
                  </div>
                ))}
              </div>
            </div>
          </details>
        )}

        {remoteFetchCapable && <SeedboxSection value={remoteFetch} onChange={setRemoteFetch} />}

        <div className="divider my-1" />
        <h4 className="flex items-center gap-2 text-sm font-medium text-base-content/80">
          <HeroIcon name="cog-6-tooth" className="w-4 h-4" /> {t("Options")}
        </h4>
        <label className="flex cursor-pointer items-center justify-between gap-3 rounded-lg bg-base-200 px-4 py-3">
          <span className="flex items-center gap-3">
            <HeroIcon name="trash" className="w-4 h-4 shrink-0 text-base-content/60" />
            <span>
              <span className="block text-sm font-medium">{t("Remove After Import")}</span>
              <span className="block text-xs text-base-content/50">
                {t(
                  "Remove downloads from the client after importing. Torrent clients that support seeding wait until the torrent is stopped or paused (seed ratio/time), then remove. qBittorrent torrents without a seeding limit are removed right away, unless they are force-started, or may be private and the tracker's rules are unknown. Usenet and similar clients remove immediately.",
                )}
              </span>
            </span>
          </span>
          <input
            id="download-client-remove-completed"
            type="checkbox"
            className="toggle toggle-primary toggle-sm"
            checked={removeCompleted}
            onChange={(e) => setRemoveCompleted(e.target.checked)}
          />
        </label>

        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="btn btn-outline btn-secondary gap-2"
            disabled={test.isPending}
            onClick={() => test.mutate()}
          >
            {test.isPending ? (
              <>
                <span className="loading loading-spinner loading-sm" /> {t("Testing...")}
              </>
            ) : (
              <>
                <HeroIcon name="signal" className="w-4 h-4" /> {t("Test Connection")}
              </>
            )}
          </button>
          <button type="submit" className="btn btn-primary gap-2" disabled={save.isPending}>
            <HeroIcon name="check" className="w-4 h-4" />
            {save.isPending ? t("Saving...") : existing ? t("Save Changes") : t("Add Client")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}
