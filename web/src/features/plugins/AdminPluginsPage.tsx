import { type UseQueryResult, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useEffect, useRef, useState } from "react";
import { AdminPage } from "../../components/AdminPage";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText, Modal } from "../accounts/adminUi";
import { AdminList, AdminSection } from "./AdminKit";
import { AvailablePlugins } from "./AvailablePlugins";
import {
  installedPluginsQuery,
  type PluginConfig,
  type PluginStore,
  removePlugin,
  revokePlugin,
  setEnabled,
  storeQuery,
} from "./api";
import { PluginDetailModal } from "./PluginDetailModal";
import {
  type Approval,
  approvalFromConfig,
  approvalFromItem,
  PluginInstallModal,
} from "./PluginInstallModal";
import { PluginLogsModal } from "./PluginLogsModal";
import { PluginReadyModal } from "./PluginReadyModal";
import { PluginRow, type RowActionName } from "./PluginRow";
import { PluginSettingsModal } from "./PluginSettingsModal";
import { PluginSetupModal } from "./PluginSetupModal";
import { isSuggested, removeConfirmText } from "./presentation";
import { SideloadModal } from "./SideloadModal";
import { SourcesCard } from "./SourcesCard";
import { type InstalledEntry, type RowOffer, sortPlugins } from "./sections";
import { refreshInstalled, refreshPlugins, usePluginInstall } from "./usePluginInstall";

// Revoke is offered in the detail modal so POST /{slug}/revoke is reachable even though Elixir's admin UI has no revoke control.
export function AdminPluginsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const install = usePluginInstall();
  const { step } = install;
  const [detailSlug, setDetailSlug] = useState<string | null>(null);
  const [logsSlug, setLogsSlug] = useState<string | null>(null);
  const [settingsSlug, setSettingsSlug] = useState<string | null>(null);
  const [removeTarget, setRemoveTarget] = useState<PluginConfig | null>(null);
  const [revokeTarget, setRevokeTarget] = useState<PluginConfig | null>(null);
  const [sideloadOpen, setSideloadOpen] = useState(false);
  const [addingSource, setAddingSource] = useState(false);

  const installed = useQuery(installedPluginsQuery);
  const store = useQuery(storeQuery);

  useEffect(() => {
    document.title = `${t("Plugins")} · Mydia`;
  }, [t]);

  const toggleMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => setEnabled(plugin.slug, !plugin.enabled),
    onSuccess: (_result, plugin) => {
      showFlash({ kind: "info", text: t("Updated %{slug}.", { slug: plugin.slug }) });
      void refreshInstalled(queryClient);
    },
    onError: (err) => {
      showFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const removeMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => removePlugin(plugin.slug),
    onSuccess: (_result, plugin) => {
      setRemoveTarget(null);
      setDetailSlug(null);
      showFlash({ kind: "info", text: t("Removed %{slug}.", { slug: plugin.slug }) });
      void refreshPlugins(queryClient);
    },
    onError: (err) => {
      showFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const revokeMutation = useMutation({
    mutationFn: (plugin: PluginConfig) => revokePlugin(plugin.slug),
    onSuccess: (_result, plugin) => {
      setRevokeTarget(null);
      setDetailSlug(null);
      showFlash({ kind: "info", text: t("Revoked %{slug}.", { slug: plugin.slug }) });
      void refreshInstalled(queryClient);
    },
    onError: (err) => {
      showFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const pluginBySlug = (slug: string | null): PluginConfig | null =>
    slug && installed.data ? (installed.data.find((plugin) => plugin.slug === slug) ?? null) : null;

  const detailPlugin = pluginBySlug(detailSlug);
  const logsPlugin = pluginBySlug(logsSlug);
  const settingsPlugin = pluginBySlug(settingsSlug);
  const pluginList = installed.data ?? [];
  const sections = sortPlugins(pluginList, store.data?.catalog ?? []);

  const openNextStep = (plugin: PluginConfig) => {
    if (plugin.pending_approval) {
      install.review(approvalFromConfig(plugin));
    } else if (plugin.needs_setup) {
      install.setup(plugin);
    } else {
      setDetailSlug(plugin.slug);
    }
  };

  useDeepLink({ installed, store, onInstalled: openNextStep, onStore: install.review });

  const onAction = (action: RowActionName, { plugin }: InstalledEntry, offer?: RowOffer) => {
    const actions: Record<RowActionName, () => void> = {
      setup: () => install.setup(plugin),
      settings: () => setSettingsSlug(plugin.slug),
      toggle: () => toggleMutation.mutate(plugin),
      details: () => setDetailSlug(plugin.slug),
      logs: () => setLogsSlug(plugin.slug),
      remove: () => setRemoveTarget(plugin),
      approve: () => install.review(approvalFromConfig(plugin)),
      offer: () => offer && install.review(approvalFromItem(offer.item)),
    };
    actions[action]();
  };

  const rows = (entries: InstalledEntry[], ready: boolean) =>
    entries.map((entry) => (
      <PluginRow
        key={entry.plugin.slug}
        entry={entry}
        ready={ready}
        toggling={toggleMutation.isPending}
        onAction={onAction}
      />
    ));

  return (
    <AdminPage page="plugins" count={installed.data ? pluginList.length : null}>
      {installed.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {installed.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {sections.ready.length > 0 && (
        <AdminSection
          id="plugins-ready"
          title={t("Ready to set up")}
          icon="exclamation-circle"
          count={sections.ready.length}
        >
          <AdminList id="plugins-ready-list" isEmpty={false} empty={null}>
            {rows(sections.ready, true)}
          </AdminList>
        </AdminSection>
      )}

      {sections.installed.length > 0 && (
        <AdminSection
          id="plugins-installed"
          title={t("Installed")}
          icon="puzzle-piece"
          count={sections.installed.length}
        >
          <AdminList id="plugins-list" isEmpty={false} empty={null}>
            {rows(sections.installed, false)}
          </AdminList>
        </AdminSection>
      )}

      {installed.isSuccess && (
        <AvailablePlugins
          store={store}
          available={sections.available}
          onInstall={(item) => install.review(approvalFromItem(item))}
          onAddSource={() => setAddingSource(true)}
        />
      )}

      <SourcesCard
        adding={addingSource}
        onAddingChange={setAddingSource}
        onInstallFromFile={() => setSideloadOpen(true)}
      />

      {step.kind === "review" && (
        <PluginInstallModal
          approval={step.approval}
          error={step.error}
          pending={install.pending}
          onDecline={install.close}
          onConfirm={install.confirm}
        />
      )}

      {step.kind === "setup" && (
        <InstallSetup key={step.plugin.slug} plugin={step.plugin} onClose={install.setupClosed} />
      )}

      {step.kind === "ready" && (
        <PluginReadyModal plugin={step.plugin} page={step.page} onClose={install.close} />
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
          onEnable={() => {
            setDetailSlug(null);
            toggleMutation.mutate(detailPlugin);
          }}
        />
      )}

      {logsPlugin && (
        <PluginLogsModal
          plugin={logsPlugin}
          onClose={() => setLogsSlug(null)}
          onFlash={showFlash}
        />
      )}

      {settingsPlugin && (
        <PluginSettingsModal
          plugin={settingsPlugin}
          onClose={() => setSettingsSlug(null)}
          onFlash={showFlash}
        />
      )}

      {sideloadOpen && (
        <SideloadModal
          onClose={() => setSideloadOpen(false)}
          onSideloaded={(activation) => {
            setSideloadOpen(false);
            showFlash({
              kind: "info",
              text: activation.slug
                ? t("Installed %{slug}.", { slug: activation.slug })
                : t("Plugin installed."),
            });
            void refreshPlugins(queryClient);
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

/** The settings or the wizard of a plugin that needs setup; `onClose` says whether it was saved. */
function InstallSetup({
  plugin,
  onClose,
}: {
  plugin: PluginConfig;
  onClose: (saved: boolean) => void;
}) {
  const saved = useRef(false);
  if (plugin.setup) {
    return (
      <PluginSetupModal
        slug={plugin.slug}
        instanceId={null}
        step="start"
        onClose={(status) => onClose(status === "done")}
      />
    );
  }
  return (
    <PluginSettingsModal
      plugin={plugin}
      onSaved={() => {
        saved.current = true;
      }}
      onClose={() => onClose(saved.current)}
      onFlash={showFlash}
    />
  );
}

/**
 * Opens the plugin named by `?plugin=` once, then drops the parameter, so
 * closing the dialog is final. Only a plugin that is not installed waits for
 * the store.
 */
function useDeepLink({
  installed,
  store,
  onInstalled,
  onStore,
}: {
  installed: UseQueryResult<PluginConfig[]>;
  store: UseQueryResult<PluginStore>;
  onInstalled: (plugin: PluginConfig) => void;
  onStore: (approval: Approval) => void;
}) {
  const t = useT();
  const navigate = useNavigate();
  const { plugin: slug } = useSearch({ strict: false }) as { plugin?: string };
  const handled = useRef<string | null>(null);

  useEffect(() => {
    if (!slug) {
      handled.current = null;
      return;
    }
    if (handled.current === slug || !installed.isSuccess) {
      return;
    }
    const plugin = installed.data.find((other) => other.slug === slug);
    if (!plugin && store.isPending) {
      return;
    }
    handled.current = slug;
    // The official index has no source id. Mydia links to the plugins it suggests by slug,
    // and another source must not answer for those.
    const items = store.data?.catalog.filter((other) => other.slug === slug) ?? [];
    const item =
      items.find((other) => !other.source_id) ?? (isSuggested(slug) ? undefined : items[0]);
    if (plugin) {
      onInstalled(plugin);
    } else if (item) {
      onStore(approvalFromItem(item));
    } else {
      showFlash({ kind: "error", text: t("Could not find that plugin.") });
    }
    void navigate({ to: "/admin/plugins", search: {}, replace: true });
  });
}
