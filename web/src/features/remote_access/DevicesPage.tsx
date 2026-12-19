import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useMe } from "../../app/auth";
import { useT } from "../../i18n";
import { check, type Flash, FlashBanner } from "../accounts/adminUi";
import { Hero, type HeroName } from "../small_admin/Hero";
import { AppLink, Dialog } from "../small_admin/kit";
import { formatDisplay, useTimeDisplay } from "../small_admin/timeDisplay";
import { PairingModal } from "./PairingModal";
import { type Device, devicesKey, devicesQuery, statusQuery } from "./queries";

type T = ReturnType<typeof useT>;
type Confirm = { action: "revoke" | "delete"; device: Device } | { action: "clear" };

/** The devices shown before "Show more". */
const VISIBLE = 10;

const inactive = (d: Device) => !d.online || d.is_revoked;

/** `platform_icon/1`. */
function platformIcon(platform: string): HeroName {
  switch (platform) {
    case "ios":
    case "android":
      return "device-phone-mobile";
    case "web":
      return "computer-desktop";
    default:
      return "device-tablet";
  }
}

/** `format_relative_time/2`. */
function lastSeen(
  t: T,
  iso: string,
  display: ReturnType<typeof useTimeDisplay>,
  now = Date.now(),
): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t("just now");
  }
  if (diff < 3600) {
    return t.nt("%{count} min ago", "%{count} min ago", Math.floor(diff / 60));
  }
  if (diff < 86_400) {
    return t.nt("%{count} hour ago", "%{count} hours ago", Math.floor(diff / 3600));
  }
  if (diff < 604_800) {
    return t.nt("%{count} day ago", "%{count} days ago", Math.floor(diff / 86_400));
  }
  return formatDisplay(iso, "datetime", display);
}

function DeviceRow({ device, onAction }: { device: Device; onAction: (c: Confirm) => void }) {
  const t = useT();
  const display = useTimeDisplay();
  const revoked = device.is_revoked;
  const online = device.online;
  const tone = revoked
    ? "bg-error/10 text-error"
    : online
      ? "bg-success/10 text-success"
      : "bg-base-300 text-base-content/50";
  return (
    <div
      id={`device-${device.id}`}
      className={`group card bg-base-200 transition-all duration-200 ${revoked ? "opacity-60" : "hover:bg-base-300/50"}`}
    >
      <div className="card-body p-3">
        <div className="flex items-center gap-3">
          <div className={`w-9 h-9 rounded-lg flex items-center justify-center shrink-0 ${tone}`}>
            <Hero name={platformIcon(device.platform)} className="w-5 h-5" />
          </div>

          <div className="flex-1 min-w-0">
            <div className="flex items-center gap-1.5">
              <span className="font-medium text-sm truncate">{device.device_name}</span>
              {revoked ? (
                <span className="badge badge-error badge-xs">{t("Revoked")}</span>
              ) : (
                online && (
                  <span className="w-1.5 h-1.5 rounded-full bg-success animate-pulse shrink-0" />
                )
              )}
            </div>
            <div className="text-xs text-base-content/50 truncate">
              {revoked
                ? t("Access revoked")
                : online
                  ? t("Online now")
                  : device.last_seen_at
                    ? lastSeen(t, device.last_seen_at, display)
                    : t("Never connected")}
            </div>
          </div>

          <div className="flex items-center gap-1">
            {!revoked && (
              <button
                type="button"
                id={`revoke-device-${device.id}`}
                className="btn btn-ghost btn-xs btn-square text-warning opacity-50 group-hover:opacity-100"
                title={t("Revoke access")}
                onClick={() => onAction({ action: "revoke", device })}
              >
                <Hero name="no-symbol" className="w-4 h-4" />
              </button>
            )}
            <button
              type="button"
              id={`delete-device-${device.id}`}
              className="btn btn-ghost btn-xs btn-square text-error opacity-50 group-hover:opacity-100"
              title={t("Remove device")}
              onClick={() => onAction({ action: "delete", device })}
            >
              <Hero name="trash" className="w-4 h-4" />
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

const DOWNLOADS: {
  id: "android" | "ios" | "macos" | "windows" | "flatpak" | "linux";
  icon: HeroName;
}[] = [
  { id: "android", icon: "device-phone-mobile" },
  { id: "ios", icon: "device-phone-mobile" },
  { id: "macos", icon: "computer-desktop" },
  { id: "windows", icon: "computer-desktop" },
  { id: "flatpak", icon: "computer-desktop" },
  { id: "linux", icon: "archive-box" },
];
const downloadName = (t: T, id: (typeof DOWNLOADS)[number]["id"]) =>
  ({
    android: "Android",
    ios: "iOS",
    macos: "macOS",
    windows: "Windows",
    flatpak: "Linux",
    linux: t("Linux tarball"),
  })[id];
const downloadLabel = (t: T, id: (typeof DOWNLOADS)[number]["id"]) =>
  ({
    android: t("Download APK"),
    ios: t("Join the TestFlight beta"),
    macos: t("Download .dmg"),
    windows: t("Download installer"),
    flatpak: t("Get the Flatpak repo"),
    linux: t("Download .tar.gz"),
  })[id];

const TILE =
  "flex items-center gap-3 p-4 rounded-box border border-base-300 hover:border-primary/40 hover:shadow-md transition-all";

function DownloadCard() {
  const t = useT();
  return (
    <div id="download-card" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title text-lg mb-1">
          <Hero name="arrow-down-tray" className="w-5 h-5" /> {t("Get the app")}
        </h2>
        <p className="text-base-content/70 mb-4">
          {t("Install the Mydia player, then connect it with a pairing code above.")}
        </p>

        <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
          {DOWNLOADS.map(({ id, icon }) => (
            <a
              key={id}
              id={`download-${id}`}
              href={`https://mydia.dev/download/${id}`}
              target="_blank"
              rel="noopener"
              className={TILE}
            >
              <div className="w-10 h-10 rounded-lg bg-base-200 flex items-center justify-center shrink-0">
                <Hero name={icon} className="w-5 h-5" />
              </div>
              <div className="flex-1 min-w-0">
                <div className="font-semibold truncate">{downloadName(t, id)}</div>
                <div className="text-xs text-base-content/50 truncate">{downloadLabel(t, id)}</div>
              </div>
              <Hero
                name="arrow-top-right-on-square"
                className="w-4 h-4 text-base-content/30 shrink-0"
              />
            </a>
          ))}

          <a id="download-web" href="/player" className={TILE}>
            <div className="w-10 h-10 rounded-lg bg-base-200 flex items-center justify-center shrink-0">
              <Hero name="globe-alt" className="w-5 h-5" />
            </div>
            <div className="flex-1 min-w-0">
              <div className="font-semibold truncate">{t("Web")}</div>
              <div className="text-xs text-base-content/50 truncate">
                {t("Play in this browser")}
              </div>
            </div>
            <Hero name="chevron-right" className="w-4 h-4 text-base-content/30 shrink-0" />
          </a>
        </div>

        <p className="text-xs text-base-content/50 mt-4">
          {t("Downloads are served from mydia.dev, so this device needs internet access.")}
        </p>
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
  return (
    <div id="pairing-card" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title text-lg mb-1">
          <Hero name="qr-code" className="w-5 h-5" /> {t("Connect a player")}
        </h2>
        <p className="text-base-content/70 mb-4">
          {t("Open the Mydia app on your device and enter a pairing code.")}
        </p>
        {available ? (
          <button
            type="button"
            id="pair-device-button"
            className="group flex w-full items-center gap-3 p-4 text-left bg-gradient-to-br from-primary/5 via-base-200 to-secondary/5 rounded-box border border-primary/20 cursor-pointer hover:border-primary/40 hover:shadow-lg hover:shadow-primary/5 transition-all"
            onClick={onOpen}
          >
            <div className="w-11 h-11 rounded-xl bg-gradient-to-br from-primary to-secondary flex items-center justify-center shadow-md group-hover:scale-105 transition-transform">
              <Hero name="qr-code" className="w-5 h-5 text-primary-content" />
            </div>
            <div className="flex-1">
              <div className="font-semibold group-hover:text-primary transition-colors">
                {t("Pair a new device")}
              </div>
              <div className="text-xs text-base-content/50">
                {t("Scan a QR code or type a short code")}
              </div>
            </div>
            <Hero
              name="chevron-right"
              className="w-5 h-5 text-base-content/30 group-hover:text-primary group-hover:translate-x-0.5 transition-all"
            />
          </button>
        ) : (
          <div
            id="pairing-disabled-notice"
            className="flex items-center gap-3 p-4 bg-base-200 rounded-box border border-base-300"
          >
            <div className="w-11 h-11 rounded-xl bg-base-300 flex items-center justify-center shrink-0">
              <Hero name="qr-code" className="w-5 h-5 opacity-40" />
            </div>
            <div className="flex-1">
              <div className="font-semibold">{t("Pairing is unavailable")}</div>
              <div className="text-xs text-base-content/50">
                {status.isPending ? null : on ? (
                  t("Connecting to the relay. Try again in a moment.")
                ) : (
                  <>
                    {t("Remote access is turned off on this server.")}{" "}
                    {me.data?.role === "admin" ? (
                      <AppLink
                        id="pairing-enable-remote-access"
                        to="/admin/remote-access"
                        className="link link-primary"
                      >
                        {t("Turn it on")}
                      </AppLink>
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

function ConfirmModal({
  confirm,
  inactiveDevices,
  busy,
  onCancel,
  onConfirm,
}: {
  confirm: Confirm;
  inactiveDevices: Device[];
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const buttons = (label: string, cls: string, id: string) => (
    <>
      <button type="button" className="btn btn-ghost" onClick={onCancel}>
        {t("Cancel")}
      </button>
      <button type="button" id={id} className={`btn ${cls}`} disabled={busy} onClick={onConfirm}>
        {label}
      </button>
    </>
  );
  if (confirm.action === "revoke") {
    return (
      <Dialog
        id="revoke-modal"
        title={t("Revoke Access?")}
        onCancel={onCancel}
        actions={buttons(t("Revoke"), "btn-warning", "confirm-revoke")}
      >
        <p className="text-base-content/70">
          {t(
            "%{device} will be disconnected and won't be able to access your library until paired again.",
            { device: confirm.device.device_name },
          )}
        </p>
      </Dialog>
    );
  }
  if (confirm.action === "delete") {
    return (
      <Dialog
        id="delete-modal"
        title={t("Remove Device?")}
        onCancel={onCancel}
        actions={buttons(t("Remove"), "btn-error", "confirm-delete")}
      >
        <p className="text-base-content/70">
          {t("%{device} will be removed. You'll need to pair it again to reconnect.", {
            device: confirm.device.device_name,
          })}
        </p>
      </Dialog>
    );
  }
  return (
    <Dialog
      id="clear-inactive-modal"
      title={t("Clear Inactive Devices?")}
      onCancel={onCancel}
      actions={buttons(t("Clear All"), "btn-error", "confirm-clear-inactive")}
    >
      <p className="text-base-content/70 mb-3">
        {t.nt(
          "This will remove %{count} inactive device. It will need to be paired again to reconnect.",
          "This will remove %{count} inactive devices. They will need to be paired again to reconnect.",
          inactiveDevices.length,
        )}
      </p>
      <div className="text-sm text-base-content/50 max-h-32 overflow-y-auto">
        {inactiveDevices.map((d) => (
          <div key={d.id} className="flex items-center gap-2 py-1">
            <Hero name={platformIcon(d.platform)} className="w-3 h-3 opacity-60" />
            <span className="truncate">{d.device_name}</span>
          </div>
        ))}
      </div>
    </Dialog>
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
        const { data, error, response } = await api.POST(
          "/api/v1/remote-access/devices/clear-inactive",
        );
        check(response.ok, error);
        return data?.deleted ?? 0;
      }
      const params = { params: { path: { id: c.device.id } } };
      if (c.action === "revoke") {
        const { error, response } = await api.POST(
          "/api/v1/remote-access/devices/{id}/revoke",
          params,
        );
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
              : t.nt(
                  "Removed %{count} inactive device.",
                  "Removed %{count} inactive devices.",
                  deleted,
                ),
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
    <div id="devices-page" className="max-w-4xl mx-auto">
      <div className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6">
        <div>
          <h1 className="text-3xl font-bold">{t("Devices")}</h1>
          <p className="text-base-content/70 mt-1">
            {t("Players connected to your account, and where to get more.")}
          </p>
        </div>
      </div>
      <FlashBanner flash={flash} />

      <div className="space-y-6">
        <PairingCard onOpen={() => setPairing(true)} />
        <PairingModal
          open={pairing}
          onClose={() => setPairing(false)}
          onNotice={(text) => setFlash({ kind: "info", text })}
        />

        <div id="device-list" className="card bg-base-100 shadow-sm">
          <div className="card-body">
            <div className="flex items-center justify-between mb-4">
              <h2 className="card-title text-lg flex items-center gap-2">
                <Hero name="device-phone-mobile" className="w-5 h-5" /> {t("Your devices")}
                <span className="badge badge-ghost badge-sm">{list.length}</span>
              </h2>
              {inactiveDevices.length > 0 && (
                <button
                  type="button"
                  id="clear-inactive-devices"
                  className="btn btn-ghost btn-xs text-base-content/60"
                  onClick={() => setConfirm({ action: "clear" })}
                >
                  <Hero name="trash" className="w-3 h-3" />{" "}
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
                <div className="card-body items-center text-center py-8">
                  <div className="w-16 h-16 rounded-full bg-base-300 flex items-center justify-center mb-2">
                    <Hero name="device-phone-mobile" className="w-8 h-8 opacity-40" />
                  </div>
                  <h4 className="font-medium text-base-content/70">{t("No devices connected")}</h4>
                  <p className="text-sm text-base-content/50 max-w-xs">
                    {t("Use a pairing code above to connect your first player.")}
                  </p>
                </div>
              </div>
            ) : (
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                {visible.map((d) => (
                  <DeviceRow key={d.id} device={d} onAction={setConfirm} />
                ))}
              </div>
            )}
            {hidden > 0 && (
              <button
                type="button"
                className="btn btn-ghost btn-sm w-full gap-2"
                onClick={() => setShowAll(true)}
              >
                <Hero name="chevron-down" className="w-4 h-4" />
                {t.nt("Show %{count} more device", "Show %{count} more devices", hidden)}
              </button>
            )}
            {showAll && list.length > VISIBLE && (
              <button
                type="button"
                className="btn btn-ghost btn-sm w-full gap-2"
                onClick={() => setShowAll(false)}
              >
                <Hero name="chevron-up" className="w-4 h-4" /> {t("Show less")}
              </button>
            )}
          </div>
        </div>

        <DownloadCard />
      </div>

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
