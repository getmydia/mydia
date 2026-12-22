import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import type { TimeDisplay } from "../../app/timeDisplay";
import { useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { ApiFailure, type Flash } from "../accounts/adminUi";
import {
  type BuiltInPanelData,
  builtInQuery,
  downloadsKeys,
  restartBuiltIn,
  saveBuiltIn,
} from "./api";
import { BuiltInSettingsModal } from "./BuiltInForm";
import type { Translate } from "./format";
import { formatDisplayTime } from "./format";
import { HeroIcon } from "./heroIcons";

type Status = NonNullable<BuiltInPanelData["status"]>;
type Tone = "success" | "warning" | "error" | "neutral";
/** A state's tone, short name and, when there is more to say, its explanation. */
type Tile = { tone: Tone; value: string; detail?: string | null };

const BADGE_CLASS: Record<Tone, string> = {
  success: "badge-success",
  warning: "badge-warning",
  error: "badge-error",
  neutral: "",
};
const STATUS_CLASS: Record<Tone, string> = {
  success: "status-success",
  warning: "status-warning",
  error: "status-error",
  neutral: "",
};
const FIGURE_CLASS: Record<Tone, string> = {
  success: "bg-success/10 text-success",
  warning: "bg-warning/10 text-warning",
  error: "bg-error/10 text-error",
  neutral: "bg-base-content/5 text-base-content/50",
};

function offReasonLabel(t: Translate, panel: BuiltInPanelData): string {
  switch (panel.off_reason) {
    case "automatic":
      return t("Off: another download client is configured.");
    case "rqbit_missing":
      return t("Off: rqbit is not installed on this system, so the built-in client cannot run.");
    case "env":
      return t("Off: turned off by MYDIA_TORRENT_ENABLED.");
    case "ui":
      return t("Off: turned off in these settings.");
    case "name_taken":
      return panel.off_detail ?? t("Off.");
    case "tunneled_low_port":
    case "start_failed":
      return panel.off_detail ? t("Off: %{why}", { why: panel.off_detail }) : t("Off.");
    default:
      return t("Off.");
  }
}

function engineTile(t: Translate, engine: Status["engine"]): Tile {
  const { detail } = engine;
  switch (engine.state) {
    case "running":
      return { tone: "success", value: t("Running") };
    case "starting":
      return { tone: "warning", value: t("Starting") };
    case "stopped":
      return { tone: "error", value: t("Stopped"), detail };
    case "not_running":
      return { tone: "error", value: t("Not running"), detail };
    case "crashed":
      return {
        tone: "error",
        value: t("Crashed after %{n} restarts", { n: engine.restarts }),
        detail,
      };
  }
}

/** `VpnStatusComponents.vpn_tile/1` and `vpn_tone/1`. */
function vpnTile(t: Translate, vpn: NonNullable<BuiltInPanelData["vpn"]>): Tile {
  switch (vpn.state) {
    case "off":
      return { tone: "neutral", value: t("Off") };
    case "connecting":
      return { tone: "warning", value: t("Connecting") };
    case "connected":
      return {
        tone: "success",
        value: t("Connected"),
        detail: t("via %{provider}, public IP %{ip}", {
          provider: vpn.provider ?? "?",
          ip: vpn.public_ip ?? "?",
        }),
      };
    case "down":
      return { tone: "error", value: t("Down"), detail: vpn.detail };
  }
}

function portTile(t: Translate, port: Status["port"], display: TimeDisplay): Tile {
  if (!port) {
    return { tone: "neutral", value: t("Not set yet") };
  }
  const value = String(port.port);
  switch (port.kind) {
    case "static":
      return { tone: "success", value, detail: t("Fixed") };
    case "forwarded":
      return {
        tone: "success",
        value,
        detail: t("Forwarded since %{since}", { since: formatDisplayTime(port.since, display) }),
      };
    case "failed":
      return { tone: "error", value, detail: port.detail };
  }
}

function stateBadge(t: Translate, panel: BuiltInPanelData): Tile {
  if (!panel.running) {
    return { tone: "neutral", value: t("Off") };
  }
  if (!panel.status) {
    return { tone: "warning", value: t("Unknown") };
  }
  const tile = engineTile(t, panel.status.engine);
  return panel.status.engine.state === "crashed" ? { ...tile, value: t("Crashed") } : tile;
}

/** `BuiltInComponents.built_in_panel/1`: the card above the client list. */
export function BuiltInPanel({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery(builtInQuery());
  const [configuring, setConfiguring] = useState(false);

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: downloadsKeys.builtIn() });
    void queryClient.invalidateQueries({ queryKey: downloadsKeys.clients() });
  };

  const enable = useMutation({
    mutationFn: async () => {
      const { saved } = await saveBuiltIn({ enabled: "true" });
      if (!saved) {
        throw new Error("not saved");
      }
    },
    onSuccess: () => {
      onFlash({ kind: "info", text: t("Turning on the built-in torrent client") });
      refresh();
    },
    onError: () =>
      onFlash({
        kind: "error",
        text: t(
          "The built-in torrent client could not be turned on. Open Configure to check its settings.",
        ),
      }),
  });

  const restart = useMutation({
    mutationFn: restartBuiltIn,
    onSuccess: () => {
      onFlash({ kind: "info", text: t("Restarting the built-in torrent client") });
      refresh();
    },
    onError: (e) => {
      onFlash({
        kind: "error",
        text:
          e instanceof ApiFailure && e.message
            ? t(e.message)
            : t("The built-in torrent client is not running"),
      });
      refresh();
    },
  });

  const panel = query.data;
  if (!panel) {
    return null;
  }
  const { running, status } = panel;
  const badge = stateBadge(t, panel);
  const crashed = status?.engine.state === "crashed" || status?.engine.state === "not_running";

  return (
    <>
      <div id="built-in-torrent" className="card bg-base-200 border border-base-300 mb-4">
        <div className="card-body gap-4 p-4">
          <div className="flex flex-wrap items-center gap-3">
            <div className="rounded-box bg-primary/10 text-primary p-2 shrink-0">
              <HeroIcon name="arrow-down-tray" className="size-5 block" />
            </div>
            <h3 className="font-semibold">{t("Built-in torrent client")}</h3>
            <span
              id="built-in-state-badge"
              className={`badge badge-sm badge-soft gap-1.5 ${BADGE_CLASS[badge.tone]}`}
            >
              <span aria-hidden="true" className={`status status-xs ${STATUS_CLASS[badge.tone]}`} />
              {badge.value}
            </span>
            {running && panel.vpn && (
              <span
                id="built-in-vpn-experimental"
                className="badge badge-sm badge-warning badge-soft"
              >
                {t("VPN experimental")}
              </span>
            )}
            {running && panel.priority != null && (
              <span
                id="built-in-priority"
                className="badge badge-sm badge-outline"
                title={t("Grabs go to the enabled client with the lowest priority")}
              >
                {t("Priority %{priority}", { priority: panel.priority })}
              </span>
            )}
            <div className="flex items-center gap-2 ml-auto">
              {running && crashed && (
                <button
                  id="built-in-restart"
                  type="button"
                  className="btn btn-sm border-base-content/20"
                  disabled={restart.isPending}
                  onClick={() => restart.mutate()}
                >
                  <HeroIcon name="arrow-path" className="size-4" /> {t("Restart")}
                </button>
              )}
              {!running && !panel.enable_locked && (
                <button
                  id="built-in-enable"
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={enable.isPending}
                  onClick={() => enable.mutate()}
                >
                  <HeroIcon name="power" className="size-4" />{" "}
                  {enable.isPending ? t("Enabling...") : t("Enable")}
                </button>
              )}
              <button
                id="built-in-configure"
                type="button"
                className="btn btn-sm border-base-content/20"
                onClick={() => setConfiguring(true)}
              >
                <HeroIcon name="cog-6-tooth" className="size-4" /> {t("Configure")}
              </button>
            </div>
          </div>
          {running ? (
            <RunningState panel={panel} />
          ) : (
            <div id="built-in-off-reason" role="status" className="alert alert-soft">
              <HeroIcon name="information-circle" className="size-5 shrink-0" />
              <span className="text-sm">{offReasonLabel(t, panel)}</span>
            </div>
          )}
        </div>
      </div>
      {configuring && (
        <BuiltInSettingsModal
          fields={panel.fields}
          vpn={panel.vpn != null}
          onClose={() => setConfiguring(false)}
          onSaved={() => {
            setConfiguring(false);
            onFlash({
              kind: "info",
              text: t("Built-in torrent client settings saved. Applying them now."),
            });
            refresh();
          }}
        />
      )}
    </>
  );
}

function RunningState({ panel }: { panel: BuiltInPanelData }) {
  const t = useT();
  const display = useTimeDisplay();
  const { status, vpn } = panel;
  if (!status) {
    return (
      <Warning id="built-in-status-unavailable">
        <span className="text-sm">
          {t("Status unavailable: the built-in torrent client's status could not be read.")}
        </span>
      </Warning>
    );
  }
  return (
    <>
      <LowDiskAlert id="built-in-low-disk" message={status.low_disk} />
      <div
        id="built-in-status"
        className="stats stats-vertical md:stats-horizontal md:auto-cols-fr w-full bg-base-100 border border-base-300"
      >
        <StatTile
          id="built-in-engine-state"
          icon="cpu-chip"
          label={t("Engine")}
          tile={engineTile(t, status.engine)}
        />
        {vpn && (
          <StatTile
            id="built-in-vpn-state"
            icon="shield-check"
            label={t("VPN")}
            tile={vpnTile(t, vpn)}
          />
        )}
        <StatTile
          id="built-in-port-state"
          icon="arrows-right-left"
          label={t("Port")}
          tile={portTile(t, status.port, display)}
        />
      </div>
      {status.warnings.length > 0 && (
        <Warning id="built-in-warnings" className="items-start">
          <ul className="text-sm space-y-1">
            {status.warnings.map((warning) => (
              <li key={warning}>{warning}</li>
            ))}
          </ul>
        </Warning>
      )}
    </>
  );
}

function StatTile({
  id,
  icon,
  label,
  tile,
}: {
  id: string;
  icon: string;
  label: string;
  tile: Tile;
}) {
  return (
    <div id={id} className="stat gap-y-1 min-w-0">
      <div className={`stat-figure rounded-full p-2.5 ${FIGURE_CLASS[tile.tone]}`}>
        <HeroIcon name={icon} className="size-6 block" />
      </div>
      <div className="stat-title">{label}</div>
      <div className="stat-value text-xl whitespace-normal break-words">{tile.value}</div>
      {tile.detail && <div className="stat-desc whitespace-normal break-words">{tile.detail}</div>}
    </div>
  );
}

function Warning({
  id,
  className = "",
  children,
}: {
  id: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div id={id} role="alert" className={`alert alert-warning alert-soft ${className}`}>
      <HeroIcon name="exclamation-triangle" className="size-5 shrink-0" />
      {children}
    </div>
  );
}

/**
 * `BuiltInComponents.low_disk_alert/1`: the built-in client is paused for lack
 * of disk space. Shared with the downloads page.
 */
export function LowDiskAlert({
  id,
  className,
  message,
}: {
  id: string;
  className?: string;
  message: string | null | undefined;
}) {
  return message ? (
    <Warning id={id} className={className}>
      <span className="text-sm">{message}</span>
    </Warning>
  ) : null;
}
