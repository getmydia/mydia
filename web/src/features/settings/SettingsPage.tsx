import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { useShellFlags } from "../../app/navData";
import { type Flash, showFlash } from "../../components/Flash";
import { type Msgid, msgid, useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { check } from "../accounts/adminUi";
import {
  AdminList,
  AdminPage,
  AdminRow,
  AdminSection,
  AppLink,
  ConfigSourceBadge,
  HeroIcon,
  RowAction,
} from "../accounts/kit";
import { type Row, SettingControl } from "./controls";
import { LanguageSection } from "./LanguageSection";
import { ProxySection } from "./ProxySection";
import { SmartSpaceCard } from "./SmartSpaceCard";
import { TailscaleSection } from "./TailscaleSection";
import { ThemesSection } from "./ThemesSection";
import { VpnSection } from "./VpnSection";

export const settingsKey = ["admin", "settings"] as const;
registerEventInvalidations("settings.config_reloaded", [[...settingsKey]]);

const generalQuery = {
  queryKey: settingsKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/settings/general");
    if (error || !data) {
      throw new Error("could not load settings", { cause: error });
    }
    return data;
  },
};

/**
 * The rows `AdminSettingsLive` lists, by category and in its order. The API
 * returns every registered setting; Elixir's page shows these, the language
 * keys in their own section and the proxy, VPN and Smart Space keys in theirs.
 */
const PAGE_KEYS: [Msgid, readonly string[]][] = [
  [
    msgid("Authentication"),
    [
      "auth.local_enabled",
      "auth.oidc_enabled",
      "auth.oidc_link_by_email",
      "auth.oidc_default_role",
    ],
  ],
  [msgid("Crash Reporting"), ["crash_reporting.enabled"]],
  [msgid("Database"), ["database.path", "database.pool_size"]],
  [msgid("Downloads"), ["downloads.monitor_interval_minutes", "downloads.min_seeders"]],
  [msgid("Feedback"), ["feedback.enabled"]],
  [msgid("Library"), ["library.auto_repair_enabled", "library.auto_repair_threshold"]],
  [msgid("Media"), ["media.movies_path", "media.tv_path", "media.minimum_availability"]],
  [msgid("Server"), ["server.port", "server.host", "server.url_scheme", "server.url_host"]],
  [msgid("Streaming"), ["streaming.max_transcode_height"]],
  [
    msgid("Tools"),
    ["tools.auto_provision", "tools.ffmpeg_path", "tools.ffprobe_path", "tools.fpcalc_path"],
  ],
  [msgid("Updates"), ["update_check.enabled", "update_check.auto_install"]],
];

const CATEGORY_ICONS: Record<string, string> = {
  Server: "server",
  Database: "circle-stack",
  Authentication: "finger-print",
  Media: "film",
  Downloads: "arrow-down-tray",
  Streaming: "play-circle",
  "Crash Reporting": "bug-ant",
  Notifications: "bell",
  Library: "folder-open",
  Tools: "cog-6-tooth",
  Updates: "arrow-path",
};

const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-");

export function SettingsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const general = useQuery(generalQuery);
  const { player_enabled } = useShellFlags();

  useEffect(() => {
    document.title = `${t("Configuration - Settings")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: settingsKey });

  const save = useMutation({
    mutationFn: async ({ key, value }: { key: string; value: string }) => {
      const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
        params: { path: { key } },
        body: { value },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Setting updated successfully") });
      void refresh();
    },
    onError: () => {
      showFlash({ kind: "error", text: t("Invalid setting value") });
      void refresh();
    },
  });

  const remove = useMutation({
    mutationFn: async ({ id }: { id: string; key: string }) => {
      const { error, response } = await api.DELETE("/api/v1/settings/invalid/{id}", {
        params: { path: { id } },
      });
      check(response.ok, error);
    },
    onSuccess: (_, { key }) => {
      showFlash({ kind: "info", text: t("Removed %{key}", { key }) });
      void refresh();
    },
    onError: (_, { key }) => {
      showFlash({ kind: "error", text: t("Failed to remove %{key}", { key }) });
      void refresh();
    },
  });

  const onSave = (key: string, value: string) => save.mutate({ key, value });
  const byKey: Record<string, Row | undefined> = {};
  for (const category of general.data?.categories ?? []) {
    for (const row of category.rows) {
      // The Streaming section and the playback languages only apply to the player.
      if (player_enabled || !row.key.startsWith("streaming.")) {
        byKey[row.key] = row;
      }
    }
  }
  const sections = PAGE_KEYS.map(
    ([name, keys]) => [name, keys.map((key) => byKey[key]).filter((r): r is Row => !!r)] as const,
  ).filter(([, rows]) => rows.length > 0);

  return (
    <AdminPage page="settings">
      {general.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {general.data && general.data.invalid.length > 0 && (
        <div id="invalid-config-settings" className="alert alert-warning">
          <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
          <div>
            <h3 className="font-bold">{t("Some saved settings are not being applied")}</h3>
            <p className="text-sm">
              {t(
                "These rows name a setting that no longer exists or can't be changed here, or hold a value of the wrong type. They are skipped so the rest of your configuration still applies. Removing them is safe.",
              )}
            </p>
            <ul className="mt-3 space-y-2">
              {general.data.invalid.map((item) => (
                <li
                  key={item.id}
                  id={`invalid-config-setting-${item.key.replaceAll(".", "-")}`}
                  className="flex items-center justify-between gap-3"
                >
                  <span className="font-mono text-sm">{serverText(item.reason)}</span>
                  <RowAction
                    id={`delete-invalid-config-setting-${item.key.replaceAll(".", "-")}`}
                    icon="trash"
                    title={t("Remove")}
                    destructive
                    disabled={remove.isPending}
                    onClick={() => remove.mutate({ id: item.id, key: item.key })}
                  />
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}

      {general.data && <LanguageSection rows={byKey} onSave={onSave} />}

      <ThemesSection onFlash={showFlash} />

      <ProxySection onFlash={showFlash} />
      <VpnSection onFlash={showFlash} />
      <TailscaleSection onFlash={showFlash} />

      {sections.map(([name, rows]) => (
        <AdminSection
          key={name}
          id={`settings-${slug(name)}`}
          title={t(name)}
          icon={CATEGORY_ICONS[name] ?? "cog-6-tooth"}
        >
          <AdminList
            id={`settings-${slug(name)}-list`}
            isEmpty={false}
            empty={t("No settings in this category.")}
          >
            {rows.map((row) => (
              <AdminRow
                key={row.key}
                id={`setting-${row.key.replaceAll(".", "-")}`}
                title={
                  <>
                    {serverText(row.label)} <ConfigSourceBadge source={row.source} />
                  </>
                }
                descriptor={<span className="font-mono">{row.key}</span>}
                details={DESCRIPTIONS[row.key] ? t(DESCRIPTIONS[row.key]) : undefined}
                actions={<SettingControl row={row} onSave={(value) => onSave(row.key, value)} />}
              />
            ))}
            {name === "Streaming" && general.data?.hwaccel && (
              <HwaccelRow hwaccel={general.data.hwaccel} />
            )}
          </AdminList>
          {name === "Crash Reporting" && <CrashReportFigures onFlash={showFlash} />}
          {name === "Media" && <SmartSpaceCard rows={byKey} onSave={onSave} />}
        </AdminSection>
      ))}

      <div className="text-xs opacity-60 flex flex-wrap gap-3 sm:gap-4 justify-center">
        <span className="flex items-center gap-1">
          <span className="badge badge-info badge-xs">ENV</span> {t("Environment (read-only)")}
        </span>
        <span className="flex items-center gap-1">
          <span className="badge badge-primary badge-xs">DB</span> {t("Database stored")}
        </span>
        <span className="flex items-center gap-1">
          <ConfigSourceBadge source="yaml" size="xs" /> {t("Config file")}
        </span>
        <span className="flex items-center gap-1">
          <span className="badge badge-ghost badge-xs">{t("Default")}</span> {t("Built-in value")}
        </span>
      </div>
    </AdminPage>
  );
}

/** `crash_report_stats/1`: shown while crash reporting is on. */
function CrashReportFigures({ onFlash }: { onFlash: (f: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const queryKey = [...settingsKey, "crash-reports"];
  const stats = useQuery({
    queryKey,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/crash-reports");
      if (error || !data) {
        throw new Error("could not load crash reports", { cause: error });
      }
      return data;
    },
  });
  const clear = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/system/crash-reports");
      check(response.ok, error);
    },
    onSuccess: () => onFlash({ kind: "info", text: t("Crash report queue cleared") }),
    onError: () => onFlash({ kind: "error", text: t("An error occurred") }),
    onSettled: () => queryClient.invalidateQueries({ queryKey }),
  });
  if (!stats.data?.enabled) {
    return null;
  }
  const { queued_reports: queued, tracked_errors: tracked } = stats.data;
  return (
    <div className="stats stats-vertical sm:stats-horizontal shadow bg-base-200 w-full mt-2">
      <div className="stat">
        <div className="stat-figure text-warning">
          <HeroIcon name="bug-ant" className="w-8 h-8" />
        </div>
        <div className="stat-title">{t("Crash Reports")}</div>
        <div className="stat-value text-warning">{queued}</div>
        <div className="stat-desc">{t("Queued")}</div>
      </div>
      <AppLink
        to="/admin/errors"
        id="tracked-errors-link"
        className="stat hover:bg-base-300 transition-colors cursor-pointer"
      >
        <div className="stat-figure text-primary">
          <HeroIcon name="magnifying-glass" className="w-8 h-8" />
        </div>
        <div className="stat-title">{t("Tracked")}</div>
        <div className="stat-value text-primary">
          {t.nt("%{count} error", "%{count} errors", tracked)}
        </div>
        <div className="stat-desc link link-info">{t("View all →")}</div>
      </AppLink>
      {queued > 0 && (
        <div className="stat">
          <div className="stat-figure">
            <button
              type="button"
              className="btn btn-warning btn-outline btn-sm"
              disabled={clear.isPending}
              onClick={() => {
                if (window.confirm(t("Clear all pending crash reports?"))) {
                  clear.mutate();
                }
              }}
            >
              <HeroIcon name="trash" className="w-4 h-4" /> {t.pt("crash reports", "Clear")}
            </button>
          </div>
          <div className="stat-title">{t("Actions")}</div>
          <div className="stat-desc">{t("Clear pending reports")}</div>
        </div>
      )}
    </div>
  );
}

/** The hardware-acceleration row Elixir renders inside the Streaming category. */
function HwaccelRow({ hwaccel }: { hwaccel: components["schemas"]["HardwareTranscoding"] }) {
  const t = useT();
  const accelerated = hwaccel.backend != null;
  const detail = accelerated
    ? `${t("%{backend} on %{device}", { backend: hwaccel.backend as string, device: hwaccel.device ?? t("unknown device") })}${
        hwaccel.decode_profiles.length > 0
          ? ` · ${t("decodes %{profiles}", { profiles: hwaccel.decode_profiles.join(", ") })}`
          : ""
      }`
    : t("Unavailable: %{reason}", { reason: hwaccel.reason ?? "" });
  return (
    <AdminRow
      id="hwaccel-status"
      title={t("Hardware transcoding")}
      details={<div className="text-xs opacity-60">{detail}</div>}
      badges={
        <span className={`badge ${accelerated ? "badge-success" : "badge-ghost"}`}>
          {accelerated ? t("Accelerated") : t("Software")}
        </span>
      }
    />
  );
}

/** `Labels.description/1`, by msgid. */
const DESCRIPTIONS: Record<string, Msgid> = {
  "server.port": msgid(
    "The port Mydia listens on. Change it with the PORT environment variable, or server.port in the config file, then restart Mydia.",
  ),
  "server.host": msgid(
    "The address Mydia listens on. Change it with the LISTEN_ADDRESS environment variable, then restart Mydia.",
  ),
  "auth.oidc_default_role": msgid(
    "Role given to an account created by its first SSO sign-in when the identity provider's roles or groups claims grant none. Existing accounts keep their role. Admin is not offered: it would make everyone at the identity provider an admin.",
  ),
  "media.minimum_availability": msgid(
    "When automatic search may start looking for a movie. Announced searches as soon as it is added. In cinemas waits for its theatrical release date. Released waits for the earliest of its digital release, its physical release, and 90 days after its theatrical date. A movie with no dates waits while it is still unreleased. Releases offered before then are almost always fakes. Each movie can override this, and Search buttons you click ignore it.",
  ),
  "downloads.min_seeders": msgid(
    'Minimum seeders a result must report for automatic searches to consider it. This is a hard filter applied before ranking, so a torrent below it is removed rather than demoted. Manual searches have their own control, and Usenet results report no seeders at all and are exempt. 0, the default, filters nothing. Careful above 0: some indexers report 0 when they mean "unknown" rather than "dead", so a floor can silently empty their results.',
  ),
  "streaming.max_transcode_height": msgid(
    "Ceiling in pixels on the output height of any transcode, for example 720. Empty means no ceiling and a transcode keeps the source resolution, which a small server may not sustain in realtime for a 4K file. Never upscales, and never applies when the file is streamed without re-encoding.",
  ),
  "update_check.enabled": msgid(
    "Shortly after startup and once a week, ask the metadata relay whether a newer Mydia release exists, and show it on the System page. The check sends a random install ID, the Mydia version, the CPU architecture and the database type. That also lets the developers count active installs and decide which versions and platforms to prioritise. Nothing about your library, accounts or network is sent, and the relay does not store your address.",
  ),
  "update_check.auto_install": msgid(
    "Install a newer release as soon as the update check finds one and nothing is playing, then restart Mydia. Needs Check for updates. Only for a server installed from a download: a Docker image or a package is updated from outside. An update can change the database so that the version before it no longer opens it, so keep backups.",
  ),
  "library.auto_repair_enabled": msgid(
    "Automatically queue a library re-scan on startup when database issues (orphaned files) are detected",
  ),
  "library.auto_repair_threshold": msgid(
    "Minimum number of issues required to trigger auto-repair",
  ),
  "tools.auto_provision": msgid(
    "Download missing ffmpeg, ffprobe and fpcalc builds at startup from the pinned upstream releases. Turn off to stop automatic downloads; Retry on the Status page still runs one when you ask.",
  ),
  "tools.ffmpeg_path": msgid(
    "Full path to an ffmpeg executable to use instead of a provisioned copy or one found on PATH.",
  ),
  "tools.ffprobe_path": msgid(
    "Full path to an ffprobe executable to use instead of a provisioned copy or one found on PATH.",
  ),
  "tools.fpcalc_path": msgid(
    "Full path to an fpcalc executable to use instead of a provisioned copy or one found on PATH.",
  ),
};
