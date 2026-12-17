import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import { getLocale, useT } from "../../i18n";
import { type Flash, FlashBanner, Modal, check } from "../accounts/adminUi";
import { PairingModal } from "./PairingModal";
import { type Device, devicesKey, devicesQuery, statusQuery } from "./queries";

type T = ReturnType<typeof useT>;
type Confirm = { action: "revoke" | "delete"; device: Device } | { action: "clear" };

/** The devices shown before "Show more". */
const VISIBLE = 10;

const inactive = (d: Device) => !d.online || d.is_revoked;

type PlatformKind = "android" | "ios" | "web" | "macos" | "windows" | "linux" | "other";

/** Maps the player's device type or OS to the icon shown beside it. */
export function platformKind(platform: string): PlatformKind {
  switch (platform.trim().toLowerCase()) {
    case "android":
      return "android";
    case "ios":
    case "ipados":
      return "ios";
    case "web":
    case "browser":
      return "web";
    case "macos":
    case "mac":
    case "darwin":
      return "macos";
    case "windows":
    case "win":
      return "windows";
    case "linux":
    case "flatpak":
      return "linux";
    default:
      return "other";
  }
}

function PlatformIcon({ platform }: { platform: string }) {
  const kind = platformKind(platform);
  return (
    <span
      data-platform-icon={kind}
      aria-hidden="true"
      className="inline-flex h-4 w-4 shrink-0 items-center justify-center text-base-content/60"
    >
      <svg viewBox="0 0 24 24" className="h-4 w-4" fill="none" stroke="currentColor" strokeWidth="1.8">
        {kind === "android" && (
          <>
            <rect x="6" y="5" width="12" height="14" rx="2" />
            <path d="M9 5v14M15 5v14" />
          </>
        )}
        {kind === "ios" && (
          <>
            <rect x="7" y="3" width="10" height="18" rx="2.5" />
            <path d="M11 18h2" />
          </>
        )}
        {kind === "web" && (
          <>
            <circle cx="12" cy="12" r="9" />
            <path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" />
          </>
        )}
        {kind === "macos" && (
          <>
            <rect x="3" y="5" width="18" height="11" rx="1.5" />
            <path d="M2 19h20" />
          </>
        )}
        {kind === "windows" && (
          <>
            <path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z" />
          </>
        )}
        {kind === "linux" && (
          <>
            <rect x="4" y="4" width="16" height="11" rx="1.5" />
            <path d="M9 19h6" />
          </>
        )}
        {kind === "other" && (
          <>
            <rect x="5" y="4" width="14" height="16" rx="2" />
            <path d="M9 8h6M9 12h6" />
          </>
        )}
      </svg>
    </span>
  );
}

/** `format_relative_time/2`. */
function lastSeen(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) return t("just now");
  if (diff < 3600) return t.nt("%{count} min ago", "%{count} min ago", Math.floor(diff / 60));
  if (diff < 86_400) return t.nt("%{count} hour ago", "%{count} hours ago", Math.floor(diff / 3600));
  if (diff < 604_800) return t.nt("%{count} day ago", "%{count} days ago", Math.floor(diff / 86_400));
  return new Intl.DateTimeFormat(getLocale().replace("_", "-"), { dateStyle: "medium", timeStyle: "short" }).format(new Date(iso));
}

function DeviceRow({ device, onAction }: { device: Device; onAction: (c: Confirm) => void }) {
  const t = useT();
  const revoked = device.is_revoked;
  return (
    <div id={`device-${device.id}`} className={`card bg-base-200 ${revoked ? "opacity-60" : ""}`}>
      <div className="card-body p-3">
        <div className="flex items-center gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5">
              <PlatformIcon platform={device.platform} />
              <span className="truncate text-sm font-medium">{device.device_name}</span>
              <span className="badge badge-ghost badge-xs">{device.platform}</span>
              {revoked ? (
                <span className="badge badge-error badge-xs">{t("Revoked")}</span>
              ) : (
                device.online && <span className="badge badge-success badge-xs">{t("Online")}</span>
              )}
            </div>
            <div className="truncate text-xs text-base-content/50">
              {revoked
                ? t("Access revoked")
                : device.online
                  ? t("Online now")
                  : device.last_seen_at
                    ? lastSeen(t, device.last_seen_at)
                    : t("Never connected")}
            </div>
          </div>
          <div className="flex items-center gap-1">
            {!revoked && (
              <button
                type="button"
                id={`revoke-device-${device.id}`}
                className="btn btn-ghost btn-xs text-warning"
                aria-label={`${t("Revoke access")}: ${device.device_name}`}
                onClick={() => onAction({ action: "revoke", device })}
              >
                {t("Revoke access")}
              </button>
            )}
            <button
              type="button"
              id={`delete-device-${device.id}`}
              className="btn btn-ghost btn-xs text-error"
              aria-label={`${t("Remove device")}: ${device.device_name}`}
              onClick={() => onAction({ action: "delete", device })}
            >
              {t("Remove device")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

const DOWNLOADS = ["android", "ios", "macos", "windows", "flatpak", "linux"] as const;
const downloadName = (t: T, id: (typeof DOWNLOADS)[number]) =>
  ({ android: "Android", ios: "iOS", macos: "macOS", windows: "Windows", flatpak: "Linux", linux: t("Linux tarball") })[id];
const downloadLabel = (t: T, id: (typeof DOWNLOADS)[number]) =>
  ({
    android: t("Download APK"),
    ios: t("Join the TestFlight beta"),
    macos: t("Download .dmg"),
    windows: t("Download installer"),
    flatpak: t("Get the Flatpak repo"),
    linux: t("Download .tar.gz"),
  })[id];

function DownloadCard() {
  const t = useT();
  return (
    <div id="download-card" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title mb-1 text-lg">{t("Get the app")}</h2>
        <p className="mb-4 text-base-content/70">{t("Install the Mydia player, then connect it with a pairing code above.")}</p>
        <a
          id="web-player-tile"
          href="/player"
          className="mb-3 flex items-center gap-3 rounded-box border border-primary/30 bg-base-200 p-4 hover:border-primary/60 hover:shadow-md"
        >
          <PlatformIcon platform="web" />
          <div className="min-w-0 flex-1">
            <div className="truncate font-semibold">{t("Web player")}</div>
            <div className="truncate text-xs text-base-content/50">{t("Open the player in your browser")}</div>
          </div>
        </a>
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {DOWNLOADS.map((id) => (
            <a
              key={id}
              id={`download-${id}`}
              href={`https://mydia.dev/download/${id}`}
              target="_blank"
              rel="noopener"
              className="flex items-center gap-3 rounded-box border border-base-300 p-4 hover:border-primary/40 hover:shadow-md"
            >
              <PlatformIcon platform={id} />
              <div className="min-w-0 flex-1">
                <div className="truncate font-semibold">{downloadName(t, id)}</div>
                <div className="truncate text-xs text-base-content/50">{downloadLabel(t, id)}</div>
              </div>
            </a>
          ))}
        </div>
        <p className="mt-4 text-xs text-base-content/50">{t("Downloads are served from mydia.dev, so this device needs internet access.")}</p>
      </div>
    </div>
  );
}

function PairingCard({ onOpen }: { onOpen: () => void }) {
  const t = useT();
  const me = useMe();
  const status = useQuery(statusQuery);
  const on = status.data?.remote_access_enabled ?? false;
  const running = status.data?.enabled ?? false;
  const relay = status.data?.relay_connected ?? false;
  const available = on && running && relay;
  const waiting = on && (!running || !relay);
  return (
    <div id="pairing-card" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title mb-1 text-lg">{t("Connect a player")}</h2>
        <p className="mb-4 text-base-content/70">{t("Open the Mydia app on your device and enter a pairing code.")}</p>
        {available ? (
          <button
            type="button"
            id="pair-device-button"
            className="flex w-full items-center gap-3 rounded-box border border-primary/20 bg-base-200 p-4 text-left hover:border-primary/40 hover:shadow-lg"
            onClick={onOpen}
          >
            <div className="flex-1">
              <div className="font-semibold">{t("Pair a new device")}</div>
              <div className="text-xs text-base-content/50">{t("Scan a QR code or type a short code")}</div>
            </div>
          </button>
        ) : (
          <div id="pairing-disabled-notice" className="flex items-center gap-3 rounded-box border border-base-300 bg-base-200 p-4">
            <div className="flex-1">
              <div className="font-semibold">{t("Pairing is unavailable")}</div>
              <div className="text-xs text-base-content/50">
                {status.isPending ? null : waiting ? (
                  t("Connecting to the relay. Try again in a moment.")
                ) : (
                  <>
                    {t("Remote access is turned off on this server.")}{" "}
                    {me.data?.role === "admin" ? (
                      <Link id="pairing-enable-remote-access" to="/admin/remote-access" className="link link-primary">
                        {t("Turn it on")}
                      </Link>
                    ) : (
                      t("Ask an administrator to turn it on before connecting a player.")
                    )}
                  </>
                )}
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function ConfirmModal({ confirm, inactiveDevices, busy, onCancel, onConfirm }: {
  confirm: Confirm;
  inactiveDevices: Device[];
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const buttons = (label: string, cls: string, id: string) => (
    <div className="modal-action">
      <button type="button" className="btn btn-ghost" onClick={onCancel}>
        {t("Cancel")}
      </button>
      <button type="button" id={id} className={`btn ${cls}`} disabled={busy} onClick={onConfirm}>
        {label}
      </button>
    </div>
  );
  if (confirm.action === "revoke") {
    return (
      <Modal id="revoke-modal" title={t("Revoke Access?")} onClose={onCancel}>
        <p className="text-base-content/70">
          {t("%{device} will be disconnected and won't be able to access your library until paired again.", { device: confirm.device.device_name })}
        </p>
        {buttons(t("Revoke"), "btn-warning", "confirm-revoke")}
      </Modal>
    );
  }
  if (confirm.action === "delete") {
    return (
      <Modal id="delete-modal" title={t("Remove Device?")} onClose={onCancel}>
        <p className="text-base-content/70">
          {t("%{device} will be removed. You'll need to pair it again to reconnect.", { device: confirm.device.device_name })}
        </p>
        {buttons(t("Remove"), "btn-error", "confirm-delete")}
      </Modal>
    );
  }
  return (
    <Modal id="clear-inactive-modal" title={t("Clear Inactive Devices?")} onClose={onCancel}>
      <p className="mb-3 text-base-content/70">
        {t.nt(
          "This will remove %{count} inactive device. It will need to be paired again to reconnect.",
          "This will remove %{count} inactive devices. They will need to be paired again to reconnect.",
          inactiveDevices.length,
        )}
      </p>
      <ul className="max-h-32 overflow-y-auto text-sm text-base-content/50">
        {inactiveDevices.map((d) => (
          <li key={d.id} className="truncate py-1">
            {d.device_name}
          </li>
        ))}
      </ul>
      {buttons(t("Clear All"), "btn-error", "confirm-clear-inactive")}
    </Modal>
  );
}

/** `/devices` (`DevicesLive.Index`): the signed-in user's paired players. */
export function DevicesPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const devices = useQuery(devicesQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [pairing, setPairing] = useState(false);
  const [showAll, setShowAll] = useState(false);

  useEffect(() => {
    document.title = `${t("Devices")} · Mydia`;
  }, [t]);

  const act = useMutation({
    mutationFn: async (c: Confirm): Promise<number> => {
      if (c.action === "clear") {
        const { data, error, response } = await api.POST("/api/v1/remote-access/devices/clear-inactive");
        check(response.ok, error);
        return data?.deleted ?? 0;
      }
      const params = { params: { path: { id: c.device.id } } };
      if (c.action === "revoke") {
        const { error, response } = await api.POST("/api/v1/remote-access/devices/{id}/revoke", params);
        check(response.ok, error);
      } else {
        const { error, response } = await api.DELETE("/api/v1/remote-access/devices/{id}", params);
        check(response.ok, error);
      }
      return 0;
    },
    onSuccess: (deleted, c) => {
      setConfirm(null);
      setFlash({
        kind: "info",
        text:
          c.action === "revoke"
            ? t("Device revoked.")
            : c.action === "delete"
              ? t("Device removed.")
              : t.nt("Removed %{count} inactive device.", "Removed %{count} inactive devices.", deleted),
      });
    },
    onError: (_, c) => {
      setConfirm(null);
      setFlash({
        kind: "error",
        text: c.action === "revoke" ? t("Failed to revoke device") : t("Failed to remove device"),
      });
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: devicesKey }),
  });

  const list = devices.data ?? [];
  const visible = showAll ? list : list.slice(0, VISIBLE);
  const hidden = list.length - visible.length;
  const inactiveDevices = list.filter(inactive);

  return (
    <div id="devices-page" className="mx-auto max-w-4xl space-y-6 p-4">
      <div>
        <h1 className="text-3xl font-bold">{t("Devices")}</h1>
        <p className="mt-1 text-base-content/70">{t("Players connected to your account, and where to get more.")}</p>
      </div>
      <FlashBanner flash={flash} />
      <PairingCard onOpen={() => setPairing(true)} />
      <PairingModal open={pairing} onClose={() => setPairing(false)} onNotice={(text) => setFlash({ kind: "info", text })} />

      <section id="device-list" aria-labelledby="device-list-title" className="card bg-base-100 shadow-sm">
        <div className="card-body">
          <div className="mb-4 flex items-center justify-between">
            <h2 id="device-list-title" className="card-title text-lg">
              {t("Your devices")}
              <span className="badge badge-ghost badge-sm">{list.length}</span>
            </h2>
            {inactiveDevices.length > 0 && (
              <button type="button" id="clear-inactive-devices" className="btn btn-ghost btn-xs text-base-content/60" onClick={() => setConfirm({ action: "clear" })}>
                {t("Clear inactive (%{count})", { count: inactiveDevices.length })}
              </button>
            )}
          </div>
          {devices.isError && (
            <div role="alert" className="alert alert-error">
              <span>{t("An error occurred")}</span>
            </div>
          )}
          {devices.data && list.length === 0 ? (
            <div className="card bg-base-200">
              <div className="card-body items-center py-8 text-center">
                <h4 className="font-medium text-base-content/70">{t("No devices connected")}</h4>
                <p className="max-w-xs text-sm text-base-content/50">{t("Use a pairing code above to connect your first player.")}</p>
              </div>
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              {visible.map((d) => (
                <DeviceRow key={d.id} device={d} onAction={setConfirm} />
              ))}
            </div>
          )}
          {hidden > 0 && (
            <button type="button" className="btn btn-ghost btn-sm w-full" onClick={() => setShowAll(true)}>
              {t.nt("Show %{count} more device", "Show %{count} more devices", hidden)}
            </button>
          )}
          {showAll && list.length > VISIBLE && (
            <button type="button" className="btn btn-ghost btn-sm w-full" onClick={() => setShowAll(false)}>
              {t("Show less")}
            </button>
          )}
        </div>
      </section>

      <DownloadCard />

      {confirm && (
        <ConfirmModal
          confirm={confirm}
          inactiveDevices={inactiveDevices}
          busy={act.isPending}
          onCancel={() => setConfirm(null)}
          onConfirm={() => act.mutate(confirm)}
        />
      )}
    </div>
  );
}
