import { useT } from "../../i18n";
import { Modal } from "../accounts/adminUi";
import type { PluginStoreItem } from "./api";
import { CapabilitySummaryView } from "./CapabilitySummary";
import { asMap, capabilitySummary, newCapabilityCount } from "./presentation";

export type ApprovalAction = "install" | "update" | "replace" | "approve" | "reapprove";

export type Approval = {
  action: ApprovalAction;
  slug: string;
  name: string;
  version: string | null;
  description: string | null;
  author: string | null;
  capabilities: Record<string, unknown>;
  ungranted: Record<string, unknown>;
  settingsSchema: unknown[];
  publisher: string | null;
  replaces: string | null;
  /** The store entry to install; absent when the plugin is already installed. */
  item?: PluginStoreItem;
};

function actionTexts(t: ReturnType<typeof useT>, { action, name }: Approval) {
  switch (action) {
    case "install":
      return { title: t("Install %{name}", { name }), confirm: t("Approve & install") };
    case "update":
      return { title: t("Update %{name}", { name }), confirm: t("Approve & update") };
    case "replace":
      return { title: t("Replace %{name}", { name }), confirm: t("Approve & replace") };
    case "reapprove":
      return { title: t("Re-approve %{name}", { name }), confirm: t("Re-approve") };
    default:
      return { title: t("Approve %{name}", { name }), confirm: t("Approve & activate") };
  }
}

/** What a plugin is and what it may do, before it is installed or approved. */
export function PluginInstallModal({
  approval,
  pending,
  error,
  onDecline,
  onConfirm,
}: {
  approval: Approval;
  pending: boolean;
  error: string | null;
  onDecline: () => void;
  onConfirm: () => void;
}) {
  const t = useT();
  const reapproval = approval.action === "reapprove";
  const texts = actionTexts(t, approval);
  const about = [approval.version && `v${approval.version}`, approval.author]
    .filter(Boolean)
    .join(" · ");
  const close = pending ? undefined : onDecline;
  const summary = capabilitySummary(
    approval.capabilities,
    approval.ungranted,
    approval.settingsSchema,
  );
  const newCount = newCapabilityCount(summary);

  const replacesNote =
    approval.replaces === null
      ? null
      : approval.publisher === null
        ? t(
            "This replaces %{name} from %{source}. Future updates will come from the Mydia plugin index.",
            {
              name: approval.name,
              source: approval.replaces,
            },
          )
        : t("This replaces %{name} from %{source}. Future updates will come from %{publisher}.", {
            name: approval.name,
            source: approval.replaces,
            publisher: approval.publisher,
          });

  return (
    <Modal id="plugin-approval-modal" icon="hero-shield-check" title={texts.title} onClose={close}>
      {about && <p className="text-xs text-base-content/60">{about}</p>}
      {approval.description && (
        <p id="approval-description" className="my-3 whitespace-pre-line text-sm">
          {approval.description}
        </p>
      )}
      {!reapproval ? (
        <p className="text-sm text-base-content/70">
          {t("It can't run until you approve. Approval is all-or-nothing.")}
        </p>
      ) : (
        <p id="approval-reapproval-note" className="text-sm text-base-content/70">
          {t.npt(
            "",
            "v%{version} asks for %{count} thing you haven't approved. It keeps running on the old grant until you re-approve.",
            "v%{version} asks for %{count} things you haven't approved. It keeps running on the old grant until you re-approve.",
            newCount,
            { version: approval.version ?? "" },
          )}
        </p>
      )}
      {approval.publisher !== null && (
        <div id="approval-publisher-warning" className="alert alert-warning mt-3 text-sm">
          <span>
            {t(
              "This plugin comes from %{publisher}, not the Mydia plugin index. Mydia has not reviewed it; you are trusting whoever holds that source's signing key.",
              { publisher: approval.publisher },
            )}
          </span>
        </div>
      )}
      {replacesNote !== null && (
        <div id="approval-replaces" className="alert alert-info mt-3 text-sm">
          <span>{replacesNote}</span>
        </div>
      )}
      <div className="my-4">
        <CapabilitySummaryView id="approval-capabilities" summary={summary} />
      </div>
      {error && (
        <div id="approval-error" role="alert" className="alert alert-error text-sm">
          <span className="min-w-0 break-words">{error}</span>
        </div>
      )}
      <div className="modal-action">
        <button
          id="decline-approval"
          type="button"
          className="btn btn-ghost"
          disabled={pending}
          onClick={onDecline}
        >
          {t("Decline")}
        </button>
        <button
          id="confirm-approval"
          type="button"
          className="btn btn-primary"
          disabled={pending}
          onClick={onConfirm}
        >
          {pending && <span className="loading loading-spinner loading-xs" />}
          {texts.confirm}
        </button>
      </div>
    </Modal>
  );
}

const STORE_ACTIONS: Record<string, ApprovalAction> = {
  update: "update",
  replace: "replace",
  other_source: "replace",
};

/** Builds the approval state from a store catalog item. */
export function approvalFromItem(item: PluginStoreItem): Approval {
  const manifest = asMap(item.manifest);
  const capabilities = asMap(manifest.capabilities);
  const multiInstance = manifest.multi_instance === true;
  return {
    action: STORE_ACTIONS[item.state] ?? "install",
    slug: item.slug,
    name: item.name,
    version: item.version,
    description: item.description ?? null,
    author: item.author ?? null,
    capabilities,
    ungranted: {},
    settingsSchema: multiInstance
      ? []
      : Array.isArray(manifest.settings_schema)
        ? manifest.settings_schema
        : [],
    publisher: item.source_id ? publisherLabel(item.source_name, item.source_url) : null,
    replaces: item.state === "other_source" ? (item.installed_from ?? null) : null,
    item,
  };
}

function publisherLabel(name: string | null | undefined, url: string | null | undefined): string {
  let host: string | null = null;
  if (url) {
    try {
      host = new URL(url).host || null;
    } catch {
      host = null;
    }
  }
  if (name && host) {
    return `${name} (${host})`;
  }
  if (name) {
    return name;
  }
  return host ?? "";
}

/** Builds the approval state from an installed plugin config. */
export function approvalFromConfig(plugin: {
  slug: string;
  name: string;
  version?: string | null;
  description?: string | null;
  capabilities: unknown;
  ungranted_capabilities: unknown;
  multi_instance: boolean;
  needs_reapproval: boolean;
  settings_schema: unknown[];
}): Approval {
  return {
    action: plugin.needs_reapproval ? "reapprove" : "approve",
    slug: plugin.slug,
    name: plugin.name,
    version: plugin.version ?? null,
    description: plugin.description ?? null,
    author: null,
    capabilities: asMap(plugin.capabilities),
    ungranted: plugin.needs_reapproval ? asMap(plugin.ungranted_capabilities) : {},
    settingsSchema: plugin.multi_instance ? [] : plugin.settings_schema,
    publisher: null,
    replaces: null,
  };
}
