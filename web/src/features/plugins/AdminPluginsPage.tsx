import { useIsFetching, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { AdminPage } from "../../components/AdminPage";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { AdminList, AdminRow, RowAction, RowActions } from "./AdminKit";
import {
  approvePlugin,
  installEntry,
  listInstalled,
  type PluginConfig,
  pluginErrorMessage,
  pluginsKeys,
  removePlugin,
  revokePlugin,
  setEnabled,
} from "./api";
import { HeroIcon } from "./HeroIcon";
import {
  type Approval,
  ApprovalModal,
  approvalFromConfig,
  approvalFromItem,
} from "./PluginApprovalModal";
import { PluginDescription } from "./PluginDescription";
import { PluginDetailModal } from "./PluginDetailModal";
import { PluginLogsModal } from "./PluginLogsModal";
import { PluginSettingsModal } from "./PluginSettingsModal";
import { PluginStoreModal } from "./PluginStoreModal";
import {
  flatCapabilityLabels,
  originBadge,
  pluginStatusLabel,
  pluginToggleLabel,
  removeConfirmText,
  shelfFailureText,
} from "./presentation";
import { SideloadModal } from "./SideloadModal";
import { SourcesCard } from "./SourcesCard";

// Revoke is offered in the detail modal so POST /{slug}/revoke is reachable even though Elixir's admin UI has no revoke control.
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
      if (next.kind === "installed") {
        return approvePlugin(next.slug);
      }
      const item = next.item;
      if (!item) {
        throw new Error("missing catalog item");
      }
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
          ? t("%{name} re-approved. Its newly requested capabilities are now granted.", {
              name: next.name,
            })
          : t("%{name} approved and activated.", { name: next.name }),
      });
      setApproval(null);
      setStoreOpen(false);
      void refreshInstalled();
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: t("Could not activate: %{reason}", {
          reason: pluginErrorMessage(err, t("An error occurred")),
        }),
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
    slug && installed.data ? (installed.data.find((plugin) => plugin.slug === slug) ?? null) : null;

  const detailPlugin = pluginBySlug(detailSlug);
  const logsPlugin = pluginBySlug(logsSlug);
  const settingsPlugin = pluginBySlug(settingsSlug);
  const pluginList = installed.data ?? [];

  const settingsDisabledReason = (plugin: PluginConfig): string | null => {
    if (plugin.pending_approval) {
      return t("Approve this plugin before editing its settings");
    }
    if (plugin.multi_instance && !plugin.has_settings) {
      return t("Configured per server on Media servers");
    }
    if (!plugin.has_settings) {
      return t("This plugin has no configurable settings");
    }
    return null;
  };

  const browseStoreButton = (
    <button
      id="browse-store"
      type="button"
      className="btn btn-sm btn-primary"
      disabled={browsing && storeOpen}
      onClick={() => setStoreOpen(true)}
    >
      {browsing && storeOpen ? (
        <span className="loading loading-spinner loading-xs" />
      ) : (
        <HeroIcon name="squares-plus" className="w-4 h-4" />
      )}{" "}
      {t("Browse store")}
    </button>
  );

  return (
    <AdminPage
      page="plugins"
      count={installed.data ? pluginList.length : null}
      actions={browseStoreButton}
    >
      <FlashBanner flash={flash} />

      <p className="text-sm text-base-content/70">
        {t("Each plugin runs with only the capabilities you approve.")}
      </p>

      {installed.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {installed.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {installed.isSuccess && (
        <div id="plugins-installed">
          <AdminList
            id="plugins-list"
            isEmpty={pluginList.length === 0}
            empty={t("No plugins installed yet. Browse the store to add one.")}
          >
            {pluginList.map((plugin) => {
              const badge = originBadge(plugin.origin, plugin.source_name ?? null);
              const settingsReason = settingsDisabledReason(plugin);
              const ungrantedSummary = flatCapabilityLabels(plugin.ungranted_capabilities);
              return (
                <AdminRow
                  key={plugin.slug}
                  id={`plugin-row-${plugin.slug}`}
                  title={
                    <>
                      <span className="truncate">{plugin.name}</span>
                      {plugin.version && (
                        <span className="text-xs font-normal text-base-content/50">
                          v{plugin.version}
                        </span>
                      )}
                    </>
                  }
                  details={
                    <div>
                      <PluginDescription
                        id={`plugin-description-${plugin.slug}`}
                        text={plugin.description}
                      />
                      {plugin.network_hosts.length > 0 && (
                        <p className="text-xs text-base-content/60 mt-1">
                          <HeroIcon name="globe-alt" className="w-3 h-3 inline" />{" "}
                          {t("Can contact: %{hosts}", { hosts: plugin.network_hosts.join(", ") })}
                        </p>
                      )}
                      {plugin.needs_reapproval && (
                        <p
                          id={`reapproval-note-${plugin.slug}`}
                          className="text-xs text-warning mt-1"
                        >
                          <HeroIcon name="exclamation-triangle" className="w-3 h-3 inline" />{" "}
                          {t(
                            "This version asks for more than you approved: %{summary}. Those calls are denied until you re-approve it.",
                            { summary: ungrantedSummary },
                          )}
                        </p>
                      )}
                      {plugin.shelf_failures.failing > 0 && (
                        <p
                          id={`shelf-failure-note-${plugin.slug}`}
                          className="text-xs text-warning mt-1"
                        >
                          <HeroIcon name="exclamation-triangle" className="w-3 h-3 inline" />{" "}
                          {shelfFailureText(
                            plugin.shelf_failures.failing,
                            plugin.shelf_failures.last_error ?? null,
                          )}
                        </p>
                      )}
                      {plugin.multi_instance && (
                        <ul
                          id={`plugin-instances-${plugin.slug}`}
                          className="text-xs text-base-content/70 mt-1 space-y-0.5"
                        >
                          {plugin.instances.length === 0 && (
                            <li>{t("No instances configured yet.")}</li>
                          )}
                          {plugin.instances.map((instance) => (
                            <li key={instance.id} className="flex items-center gap-1">
                              <span
                                className={`inline-block w-1.5 h-1.5 rounded-full ${instance.enabled ? "bg-success" : "bg-base-content/30"}`}
                              />
                              {instance.name}
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  }
                  badges={
                    <>
                      <span
                        id={`origin-badge-${plugin.slug}`}
                        className={`badge badge-sm max-w-full truncate ${badge.cls}`}
                      >
                        {badge.label}
                      </span>
                      <span
                        className={`badge badge-sm ${plugin.enabled ? "badge-success" : "badge-ghost"}`}
                      >
                        {pluginStatusLabel(plugin.enabled)}
                      </span>
                      {plugin.available_update && (
                        <span
                          id={`update-badge-${plugin.slug}`}
                          className="badge badge-sm badge-warning"
                        >
                          {t("update available")}
                        </span>
                      )}
                      {plugin.needs_reapproval && (
                        <span
                          id={`reapproval-badge-${plugin.slug}`}
                          className="badge badge-sm badge-warning"
                        >
                          {t("needs re-approval")}
                        </span>
                      )}
                    </>
                  }
                  actions={
                    <RowActions>
                      {(plugin.pending_approval || plugin.needs_reapproval) && (
                        <RowAction
                          id={`approve-${plugin.slug}`}
                          icon="shield-check"
                          title={
                            plugin.needs_reapproval
                              ? t("Review & re-approve")
                              : t("Review & approve")
                          }
                          onClick={() => setApproval(approvalFromConfig(plugin))}
                        />
                      )}
                      {!plugin.pending_approval && (
                        <RowAction
                          id={`toggle-${plugin.slug}`}
                          icon="power"
                          title={pluginToggleLabel(plugin.enabled)}
                          disabled={toggleMutation.isPending}
                          onClick={() => toggleMutation.mutate(plugin)}
                        />
                      )}
                      <RowAction
                        id={`settings-${plugin.slug}`}
                        icon="cog-6-tooth"
                        title={t("Settings")}
                        disabled={settingsReason !== null}
                        disabledReason={settingsReason}
                        onClick={() => setSettingsSlug(plugin.slug)}
                      />
                      {!plugin.pending_approval && (
                        <RowAction
                          id={`details-${plugin.slug}`}
                          icon="information-circle"
                          title={t("Details")}
                          onClick={() => setDetailSlug(plugin.slug)}
                        />
                      )}
                      {!plugin.pending_approval && (
                        <RowAction
                          id={`logs-${plugin.slug}`}
                          icon="document-text"
                          title={t("Logs")}
                          onClick={() => setLogsSlug(plugin.slug)}
                        />
                      )}
                      {plugin.removable && (
                        <RowAction
                          id={`remove-${plugin.slug}`}
                          icon="trash"
                          title={t("Remove")}
                          destructive
                          onClick={() => setRemoveTarget(plugin)}
                        />
                      )}
                    </RowActions>
                  }
                />
              );
            })}
          </AdminList>
        </div>
      )}

      <SourcesCard />

      {storeOpen && !approval && (
        <PluginStoreModal
          onClose={() => setStoreOpen(false)}
          onReview={(item) => setApproval(approvalFromItem(item))}
          onSideload={() => {
            setStoreOpen(false);
            setSideloadOpen(true);
          }}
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
        <PluginLogsModal plugin={logsPlugin} onClose={() => setLogsSlug(null)} onFlash={setFlash} />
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
        <Modal
          id="remove-plugin-modal"
          title={t("Remove plugin")}
          onClose={() => setRemoveTarget(null)}
        >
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
        <Modal
          id="revoke-plugin-modal"
          title={t("Revoke plugin capabilities")}
          onClose={() => setRevokeTarget(null)}
        >
          <p className="text-sm">
            {t(
              "Revoke %{name}? Its approved capabilities are cleared and it stops running until you approve it again.",
              {
                name: revokeTarget.name,
              },
            )}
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
    </AdminPage>
  );
}
