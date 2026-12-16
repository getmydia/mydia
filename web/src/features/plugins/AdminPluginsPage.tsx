import { useIsFetching, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type PluginConfig,
  approvePlugin,
  installEntry,
  listInstalled,
  pluginsKeys,
  pluginErrorMessage,
  removePlugin,
  revokePlugin,
  setEnabled,
} from "./api";
import { ApprovalModal, type Approval, approvalFromConfig, approvalFromItem } from "./PluginApprovalModal";
import { PluginDescription } from "./PluginDescription";
import { PluginDetailModal } from "./PluginDetailModal";
import { PluginLogsModal } from "./PluginLogsModal";
import { PluginSettingsModal } from "./PluginSettingsModal";
import { PluginStoreModal } from "./PluginStoreModal";
import { SideloadModal } from "./SideloadModal";
import { SourcesCard } from "./SourcesCard";
import {
  flatCapabilityLabels,
  originBadge,
  pluginStatusLabel,
  pluginToggleLabel,
  removeConfirmText,
  shelfFailureText,
} from "./presentation";

// SIMPLIFIED(page:/admin/plugins): the "update available" badge is omitted (plugin.update_available records are not exposed by any API route), as is the logs modal Network tab (plugin.http_request); Revoke is offered in the detail modal so POST /{slug}/revoke is reachable even though Elixir's admin UI has no revoke control.
export function AdminPluginsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [storeOpen, setStoreOpen] = useState(false);
  const [approval, setApproval] = useState<Approval | null>(null);
  const [detailSlug, setDetailSlug] = useState<string | null>(null);
  const [logsSlug, setLogsSlug] = useState<string | null>(null);
  const [settingsSlug, setSettingsSlug] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<PluginConfig | null>(null);
  const [revokeTarget, setRevokeTarget] = useState<PluginConfig | null>(null);
  const [sideloadOpen, setSideloadOpen] = useState(false);

  const installed = useQuery({ queryKey: pluginsKeys.installed, queryFn: listInstalled });
  const browsing = useIsFetching({ queryKey: pluginsKeys.store }) > 0;

  useEffect(() => {
    document.title = `${t("Configuration - Plugins")} · Mydia`;
  }, [t]);

  const refreshInstalled = () => queryClient.invalidateQueries({ queryKey: pluginsKeys.installed });

  const toggleMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => setEnabled(plugin.slug, !plugin.enabled),
    onSuccess: (_result, plugin) => {
      setFlash({ kind: "info", text: t("Updated %{slug}.", { slug: plugin.slug }) });
      void refreshInstalled();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: pluginErrorMessage(err, t("An error occurred")) });
    },
  });

  const removeMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => removePlugin(plugin.slug),
    onSuccess: (_result, plugin) => {
      setRemoveTarget(null);
      setDetailSlug(null);
      setFlash({ kind: "info", text: t("Removed %{slug}.", { slug: plugin.slug }) });
      void refreshInstalled();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: pluginErrorMessage(err, t("An error occurred")) });
    },
  });

  const approvalMutation = useMutation({
    mutationFn: async (next: Approval): Promise<unknown> => {
      if (next.kind === "installed") return approvePlugin(next.slug);
      const item = next.item;
      if (!item) throw new Error("missing catalog item");
      return installEntry({
        package_url: item.package_url,
        integrity: item.integrity,
        manifest: item.manifest,
        source_url: item.source_url,
        source_id: item.source_id,
        source_name: item.source_name,
      });
    },
    onSuccess: (_result, next) => {
      const reapproved = Object.keys(next.ungranted).length > 0;
      setFlash({
        kind: "info",
        text: reapproved
          ? t("%{name} re-approved. Its newly requested capabilities are now granted.", { name: next.name })
          : t("%{name} approved and activated.", { name: next.name }),
      });
      setApproval(null);
      setStoreOpen(false);
      void refreshInstalled();
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: t("Could not activate: %{reason}", { reason: pluginErrorMessage(err, t("An error occurred")) }),
      });
    },
  });

  const revokeMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => revokePlugin(plugin.slug),
    onSuccess: (_result, plugin) => {
      setRevokeTarget(null);
      setDetailSlug(null);
      setFlash({ kind: "info", text: t("Revoked %{slug}.", { slug: plugin.slug }) });
      void refreshInstalled();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: pluginErrorMessage(err, t("An error occurred")) });
    },
  });

  const pluginBySlug = (slug: string | null): PluginConfig | null =>
    slug && installed.data ? installed.data.find((plugin) => plugin.slug === slug) ?? null : null;

  const detailPlugin = pluginBySlug(detailSlug);
  const logsPlugin = pluginBySlug(logsSlug);
  const settingsPlugin = pluginBySlug(settingsSlug);
  const pluginList = installed.data ?? [];

  const settingsDisabledReason = (plugin: PluginConfig): string | null => {
    if (plugin.pending_approval) return t("Approve this plugin before editing its settings");
    if (plugin.multi_instance && !plugin.has_settings) return t("Configured per server on Media servers");
    if (!plugin.has_settings) return t("This plugin has no configurable settings");
    return null;
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div className="flex items-center gap-3">
          <h1 id="admin-page-title" className="text-3xl font-bold">
            {t("Plugins")}
          </h1>
          {installed.data && <span className="badge badge-neutral">{pluginList.length}</span>}
        </div>
        <div className="flex flex-wrap gap-2">
          <button
            id="sideload-plugin"
            type="button"
            className="btn btn-outline btn-sm"
            onClick={() => setSideloadOpen(true)}
          >
            {t("Sideload plugin")}
          </button>
          <button
            id="browse-store"
            type="button"
            className="btn btn-primary btn-sm"
            disabled={browsing}
            onClick={() => setStoreOpen(true)}
          >
            {browsing ? (
              <span className="loading loading-spinner loading-xs" />
            ) : (
              <Icon name="squares-2x2" className="h-4 w-4" />
            )}
            {t("Browse store")}
          </button>
        </div>
      </div>

      <FlashBanner flash={flash} />

      <p className="text-sm text-base-content/70">{t("Each plugin runs with only the capabilities you approve.")}</p>

      {installed.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {installed.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {installed.isSuccess && pluginList.length === 0 && (
        <div className="rounded-lg border border-base-300 bg-base-200 p-8 text-center">
          <p className="text-sm text-base-content/70">{t("No plugins installed yet. Browse the store to add one.")}</p>
        </div>
      )}

      {pluginList.length > 0 && (
        <section id="plugins-installed" aria-label={t("Plugins")} className="space-y-3">
          {pluginList.map((plugin) => {
            const badge = originBadge(plugin.origin, plugin.source_name ?? null);
            const settingsReason = settingsDisabledReason(plugin);
            const ungrantedSummary = flatCapabilityLabels(plugin.ungranted_capabilities);
            return (
              <article
                key={plugin.slug}
                id={`plugin-row-${plugin.slug}`}
                aria-label={plugin.name}
                className="rounded-lg border border-base-300 bg-base-200 p-4"
              >
                <div className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between">
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <h2 className="truncate text-lg font-semibold">{plugin.name}</h2>
                      {plugin.version && (
                        <span className="text-xs font-normal text-base-content/50">v{plugin.version}</span>
                      )}
                    </div>
                    <PluginDescription id={`plugin-description-${plugin.slug}`} text={plugin.description} />
                    {plugin.network_hosts.length > 0 && (
                      <p className="mt-1 text-xs text-base-content/60">
                        <Icon name="globe-alt" className="inline h-3 w-3" />{" "}
                        {t("Can contact: %{hosts}", { hosts: plugin.network_hosts.join(", ") })}
                      </p>
                    )}
                    {plugin.needs_reapproval && (
                      <p id={`reapproval-note-${plugin.slug}`} className="mt-1 text-xs text-warning">
                        <Icon name="exclamation-triangle" className="inline h-3 w-3" />{" "}
                        {t(
                          "This version asks for more than you approved: %{summary}. Those calls are denied until you re-approve it.",
                          { summary: ungrantedSummary },
                        )}
                      </p>
                    )}
                    {plugin.shelf_failures.failing > 0 && (
                      <p id={`shelf-failure-note-${plugin.slug}`} className="mt-1 text-xs text-warning">
                        <Icon name="exclamation-triangle" className="inline h-3 w-3" />{" "}
                        {shelfFailureText(plugin.shelf_failures.failing, plugin.shelf_failures.last_error ?? null)}
                      </p>
                    )}
                    {plugin.multi_instance && (
                      <ul id={`plugin-instances-${plugin.slug}`} className="mt-1 space-y-0.5 text-xs text-base-content/70">
                        {plugin.instances.length === 0 && <li>{t("No instances configured yet.")}</li>}
                        {plugin.instances.map((instance) => (
                          <li key={instance.id} className="flex items-center gap-1">
                            <span
                              className={`inline-block h-1.5 w-1.5 rounded-full ${instance.enabled ? "bg-success" : "bg-base-content/30"}`}
                            />
                            {instance.name}
                          </li>
                        ))}
                      </ul>
                    )}
                  </div>

                  <div className="flex flex-col items-start gap-2 md:items-end">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span id={`origin-badge-${plugin.slug}`} className={`badge badge-sm max-w-full truncate ${badge.cls}`}>
                        {badge.label}
                      </span>
                      <span className={`badge badge-sm ${plugin.enabled ? "badge-success" : "badge-ghost"}`}>
                        {pluginStatusLabel(plugin.enabled)}
                      </span>
                      {plugin.needs_reapproval && (
                        <span id={`reapproval-badge-${plugin.slug}`} className="badge badge-warning badge-sm">
                          {t("needs re-approval")}
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-1">
                      {(plugin.pending_approval || plugin.needs_reapproval) && (
                        <button
                          id={`approve-${plugin.slug}`}
                          type="button"
                          className="btn btn-ghost btn-sm"
                          title={plugin.needs_reapproval ? t("Review & re-approve") : t("Review & approve")}
                          onClick={() => setApproval(approvalFromConfig(plugin))}
                        >
                          <Icon name="check-circle" className="h-4 w-4" />
                          {plugin.needs_reapproval ? t("Review & re-approve") : t("Review & approve")}
                        </button>
                      )}
                      {!plugin.pending_approval && (
                        <button
                          id={`toggle-${plugin.slug}`}
                          type="button"
                          className="btn btn-ghost btn-sm"
                          title={pluginToggleLabel(plugin.enabled)}
                          disabled={toggleMutation.isPending}
                          onClick={() => toggleMutation.mutate(plugin)}
                        >
                          {pluginToggleLabel(plugin.enabled)}
                        </button>
                      )}
                      <button
                        id={`settings-${plugin.slug}`}
                        type="button"
                        className="btn btn-ghost btn-sm"
                        title={settingsReason ?? t("Settings")}
                        disabled={settingsReason !== null}
                        onClick={() => setSettingsSlug(plugin.slug)}
                      >
                        <Icon name="cog-6-tooth" className="h-4 w-4" />
                        {t("Settings")}
                      </button>
                      {!plugin.pending_approval && (
                        <>
                          <button
                            id={`details-${plugin.slug}`}
                            type="button"
                            className="btn btn-ghost btn-sm"
                            title={t("Details")}
                            onClick={() => setDetailSlug(plugin.slug)}
                          >
                            <Icon name="information-circle" className="h-4 w-4" />
                            {t("Details")}
                          </button>
                          <button
                            id={`logs-${plugin.slug}`}
                            type="button"
                            className="btn btn-ghost btn-sm"
                            title={t("Logs")}
                            onClick={() => setLogsSlug(plugin.slug)}
                          >
                            <Icon name="document-check" className="h-4 w-4" />
                            {t("Logs")}
                          </button>
                        </>
                      )}
                      {plugin.removable && (
                        <button
                          id={`remove-${plugin.slug}`}
                          type="button"
                          className="btn btn-ghost btn-sm text-error"
                          title={t("Remove")}
                          onClick={() => setRemoveTarget(plugin)}
                        >
                          <Icon name="trash" className="h-4 w-4" />
                          {t("Remove")}
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              </article>
            );
          })}
        </section>
      )}

      <SourcesCard />

      {storeOpen && !approval && (
        <PluginStoreModal
          onClose={() => setStoreOpen(false)}
          onReview={(item) => setApproval(approvalFromItem(item))}
        />
      )}

      {approval && (
        <ApprovalModal
          approval={approval}
          pending={approvalMutation.isPending}
          onDecline={() => setApproval(null)}
          onConfirm={() => approvalMutation.mutate(approval)}
        />
      )}

      {detailPlugin && (
        <PluginDetailModal
          plugin={detailPlugin}
          onClose={() => setDetailSlug(null)}
          onViewLogs={() => {
            setLogsSlug(detailPlugin.slug);
            setDetailSlug(null);
          }}
          onRevoke={() => setRevokeTarget(detailPlugin)}
        />
      )}

      {logsPlugin && (
        <PluginLogsModal
          plugin={logsPlugin}
          onClose={() => setLogsSlug(null)}
          onFlash={setFlash}
        />
      )}

      {settingsPlugin && (
        <PluginSettingsModal
          plugin={settingsPlugin}
          onClose={() => setSettingsSlug(null)}
          onFlash={setFlash}
        />
      )}

      {sideloadOpen && (
        <SideloadModal
          onClose={() => setSideloadOpen(false)}
          onSideloaded={(activation) => {
            setSideloadOpen(false);
            setFlash({
              kind: "info",
              text: activation.slug
                ? t("Sideloaded %{slug}.", { slug: activation.slug })
                : t("Plugin sideloaded."),
            });
          }}
        />
      )}

      {removeTarget && (
        <Modal id="remove-plugin-modal" title={t("Remove plugin")} onClose={() => setRemoveTarget(null)}>
          <p className="text-sm">
            {removeConfirmText(
              removeTarget.name,
              removeTarget.multi_instance,
              removeTarget.instances.length,
            )}
          </p>
          <div className="mt-6 flex justify-end gap-2">
            <button type="button" className="btn btn-ghost" onClick={() => setRemoveTarget(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={removeMutation.isPending}
              onClick={() => removeMutation.mutate(removeTarget)}
            >
              {t("Remove")}
            </button>
          </div>
        </Modal>
      )}

      {revokeTarget && (
        <Modal id="revoke-plugin-modal" title={t("Revoke plugin capabilities")} onClose={() => setRevokeTarget(null)}>
          <p className="text-sm">
            {t("Revoke %{name}? Its approved capabilities are cleared and it stops running until you approve it again.", {
              name: revokeTarget.name,
            })}
          </p>
          <div className="mt-6 flex justify-end gap-2">
            <button type="button" className="btn btn-ghost" onClick={() => setRevokeTarget(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={revokeMutation.isPending}
              onClick={() => revokeMutation.mutate(revokeTarget)}
            >
              {t("Revoke")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
