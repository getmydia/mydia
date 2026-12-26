import { type QueryClient, useMutation, useQueryClient } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText } from "../accounts/adminUi";
import {
  approvePlugin,
  installEntry,
  installedPluginsQuery,
  listPages,
  type PluginConfig,
  type PluginPageLink,
  type PluginStore,
  pluginsKeys,
} from "./api";
import type { Approval } from "./PluginInstallModal";
import { catalogKey } from "./sections";

export type InstallStep =
  | { kind: "idle" }
  | { kind: "review"; approval: Approval; error: string | null }
  | { kind: "setup"; plugin: PluginConfig }
  | { kind: "ready"; plugin: PluginConfig; page: PluginPageLink };

/** After a plugin changed: the sidebar lists the pages of those that are on. */
export function refreshInstalled(queryClient: QueryClient) {
  return Promise.all(
    [pluginsKeys.installed, pluginsKeys.pages].map((queryKey) =>
      queryClient.invalidateQueries({ queryKey }),
    ),
  );
}

/** After one was added, updated or removed: the store says which of its plugins are installed. */
export function refreshPlugins(queryClient: QueryClient) {
  return Promise.all([
    refreshInstalled(queryClient),
    queryClient.invalidateQueries({ queryKey: pluginsKeys.store }),
  ]);
}

async function send(approval: Approval) {
  const { item } = approval;
  if (!item) {
    await approvePlugin(approval.slug);
    return;
  }
  await installEntry({
    package_url: item.package_url,
    integrity: item.integrity,
    manifest: item.manifest,
    source_url: item.source_url,
    source_id: item.source_id,
    source_name: item.source_name,
  });
}

/** Reads the plugin again after a change; null when it cannot be read. */
async function readAgain(queryClient: QueryClient, slug: string): Promise<PluginConfig | null> {
  try {
    // A read that began before the change would answer for this one.
    await queryClient.cancelQueries({ queryKey: pluginsKeys.installed });
    const plugins = await queryClient.fetchQuery(installedPluginsQuery);
    return plugins.find((plugin) => plugin.slug === slug) ?? null;
  } catch {
    return null;
  }
}

/** Keeps an installed store entry from being offered again while the lists are read anew. */
function markInstalled(queryClient: QueryClient, { item }: Approval) {
  if (!item) {
    return;
  }
  queryClient.setQueryData<PluginStore>(
    pluginsKeys.store,
    (store) =>
      store && {
        ...store,
        catalog: store.catalog.map((other) =>
          catalogKey(other) === catalogKey(item) ? { ...other, state: "installed" } : other,
        ),
      },
  );
}

/** Installing or approving a plugin, then its setup, then its page. */
export function usePluginInstall() {
  const t = useT();
  const queryClient = useQueryClient();
  const [step, showStep] = useState<InstallStep>({ kind: "idle" });
  /** Counts the dialogs, so that a late answer does not replace a newer one. */
  const turn = useRef(0);
  const setStep = (next: InstallStep) => {
    turn.current += 1;
    showStep(next);
  };
  /** `isPending` turns true only at the next render, too late for a double click. */
  const sending = useRef(false);
  const close = () => setStep({ kind: "idle" });
  const say = (text: string) => showFlash({ kind: "info", text });

  const finish = async (plugin: PluginConfig, started = turn.current) => {
    let page: PluginPageLink | undefined;
    try {
      const pages = await queryClient.fetchQuery({
        queryKey: pluginsKeys.pages,
        queryFn: listPages,
      });
      page = pages.find((link) => link.slug === plugin.slug);
    } catch {
      // The plugin works; only the shortcut to its page is missing.
    }
    const current = turn.current === started;
    if (page && current) {
      setStep({ kind: "ready", plugin, page });
    } else {
      if (current) {
        close();
      }
      say(t("%{name} is ready.", { name: plugin.name }));
    }
  };

  const afterApproval = async (approval: Approval, plugin: PluginConfig | null) => {
    const { action, name } = approval;
    if (plugin?.needs_setup) {
      setStep({ kind: "setup", plugin });
      return;
    }
    if (action === "reapprove") {
      close();
      say(t("%{name} re-approved. Its newly requested capabilities are now granted.", { name }));
    } else if (action === "update" || action === "replace") {
      close();
      say(t("%{name} now runs v%{version}.", { name, version: approval.version ?? "" }));
    } else if (plugin?.enabled && !plugin.pending_approval) {
      await finish(plugin);
    } else {
      close();
      say(
        action === "install"
          ? t("%{name} was installed.", { name })
          : t("%{name} was approved.", { name }),
      );
    }
  };

  const mutation = useMutation({
    mutationFn: async (approval: Approval) => {
      await send(approval);
      markInstalled(queryClient, approval);
      return readAgain(queryClient, approval.slug);
    },
    onSuccess: async (plugin, approval) => {
      void (approval.item ? refreshPlugins : refreshInstalled)(queryClient);
      await afterApproval(approval, plugin);
    },
    onError: (err, approval) => {
      const reason = errorText(err, t("An error occurred"));
      setStep({
        kind: "review",
        approval,
        error: t("Could not activate: %{reason}", { reason }),
      });
    },
    onSettled: () => {
      sending.current = false;
    },
  });

  return {
    step,
    pending: mutation.isPending,
    review: (approval: Approval) => setStep({ kind: "review", approval, error: null }),
    confirm: () => {
      if (step.kind === "review" && !sending.current) {
        sending.current = true;
        mutation.mutate(step.approval);
      }
    },
    /** Opens the settings or the wizard of an installed plugin. */
    setup: (plugin: PluginConfig) => setStep({ kind: "setup", plugin }),
    setupClosed: (saved: boolean) => {
      const plugin = step.kind === "setup" ? step.plugin : null;
      close();
      void refreshInstalled(queryClient);
      if (!saved || !plugin) {
        return;
      }
      const closed = turn.current;
      void readAgain(queryClient, plugin.slug).then((fresh) => {
        if (fresh?.enabled && !fresh.needs_setup) {
          return finish(fresh, closed);
        }
      });
    },
    close,
  };
}
