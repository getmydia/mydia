import type { ReactNode } from "react";
import { HeroIcon as PageIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";
import { AdminRow, RowAction, RowActions } from "./AdminKit";
import type { PluginConfig } from "./api";
import { HeroIcon } from "./HeroIcon";
import { PluginDescription } from "./PluginDescription";
import {
  flatCapabilityLabels,
  originBadge,
  pluginStatusLabel,
  pluginToggleLabel,
  shelfFailureText,
} from "./presentation";
import { catalogKey, type InstalledEntry, type RowOffer } from "./sections";

export type RowActionName =
  "setup" | "settings" | "toggle" | "details" | "logs" | "remove" | "approve" | "offer";

type Act = (action: RowActionName, offer?: RowOffer) => void;

/** One installed plugin; a `ready` one waits for its setup. */
export function PluginRow({
  entry,
  ready,
  toggling,
  onAction,
}: {
  entry: InstalledEntry;
  ready: boolean;
  toggling: boolean;
  onAction: (action: RowActionName, entry: InstalledEntry, offer?: RowOffer) => void;
}) {
  const { plugin } = entry;
  const act: Act = (action, offer) => onAction(action, entry, offer);
  return (
    <AdminRow
      id={`plugin-row-${plugin.slug}`}
      title={
        <>
          <PageIcon
            name={plugin.icon ?? "hero-puzzle-piece"}
            className="h-5 w-5 shrink-0 text-primary"
          />
          <span className="truncate">{plugin.name}</span>
          {plugin.version && (
            <span className="text-xs font-normal text-base-content/50">v{plugin.version}</span>
          )}
        </>
      }
      details={
        <div>
          <PluginDescription
            id={`plugin-description-${plugin.slug}`}
            text={ready ? (plugin.summary ?? plugin.description) : plugin.description}
          />
          <RowNotes plugin={plugin} />
        </div>
      }
      badges={<RowBadges entry={entry} ready={ready} />}
      actions={<RowControls entry={entry} ready={ready} toggling={toggling} act={act} />}
    />
  );
}

function Warning({ id, children }: { id: string; children: ReactNode }) {
  return (
    <p id={id} className="text-xs text-warning mt-1">
      <HeroIcon name="exclamation-triangle" className="w-3 h-3 inline" /> {children}
    </p>
  );
}

function RowNotes({ plugin }: { plugin: PluginConfig }) {
  const t = useT();
  return (
    <>
      {plugin.network_hosts.length > 0 && (
        <p className="text-xs text-base-content/60 mt-1">
          <HeroIcon name="globe-alt" className="w-3 h-3 inline" />{" "}
          {t("Can contact: %{hosts}", { hosts: plugin.network_hosts.join(", ") })}
        </p>
      )}
      {plugin.needs_reapproval && (
        <Warning id={`reapproval-note-${plugin.slug}`}>
          {t(
            "This version asks for more than you approved: %{summary}. Those calls are denied until you re-approve it.",
            { summary: flatCapabilityLabels(plugin.ungranted_capabilities) },
          )}
        </Warning>
      )}
      {plugin.shelf_failures.failing > 0 && (
        <Warning id={`shelf-failure-note-${plugin.slug}`}>
          {shelfFailureText(
            plugin.shelf_failures.failing,
            plugin.shelf_failures.last_error ?? null,
          )}
        </Warning>
      )}
      {plugin.multi_instance && (
        <ul
          id={`plugin-instances-${plugin.slug}`}
          className="text-xs text-base-content/70 mt-1 space-y-0.5"
        >
          {plugin.instances.length === 0 && <li>{t("No instances configured yet.")}</li>}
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
    </>
  );
}

function RowBadges({
  entry: { plugin, offers },
  ready,
}: {
  entry: InstalledEntry;
  ready: boolean;
}) {
  const t = useT();
  const origin = originBadge(plugin.origin, plugin.source_name ?? null);
  const updateOffered = offers.some((offer) => offer.kind === "update");
  return (
    <>
      <span
        id={`origin-badge-${plugin.slug}`}
        className={`badge badge-sm max-w-full truncate ${origin.cls}`}
      >
        {origin.label}
      </span>
      {!ready && (
        <span className={`badge badge-sm ${plugin.enabled ? "badge-success" : "badge-ghost"}`}>
          {pluginStatusLabel(plugin.enabled)}
        </span>
      )}
      {plugin.available_update && !updateOffered && (
        <span id={`update-badge-${plugin.slug}`} className="badge badge-sm badge-warning">
          {t("update available")}
        </span>
      )}
      {plugin.needs_reapproval && (
        <span id={`reapproval-badge-${plugin.slug}`} className="badge badge-sm badge-warning">
          {t("needs re-approval")}
        </span>
      )}
    </>
  );
}

function settingsDisabledReason(t: ReturnType<typeof useT>, plugin: PluginConfig): string | null {
  if (plugin.pending_approval) {
    return t("Approve this plugin before editing its settings");
  }
  if (plugin.has_settings) {
    return null;
  }
  return plugin.multi_instance
    ? t("Configured per server on Media servers")
    : t("This plugin has no configurable settings");
}

function RowControls({
  entry: { plugin, offers },
  ready,
  toggling,
  act,
}: {
  entry: InstalledEntry;
  ready: boolean;
  toggling: boolean;
  act: Act;
}) {
  const t = useT();
  const settingsReason = settingsDisabledReason(t, plugin);
  return (
    <>
      {(plugin.pending_approval || plugin.needs_reapproval) && (
        <button
          id={`approve-${plugin.slug}`}
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => act("approve")}
        >
          {plugin.needs_reapproval ? t("Review & re-approve") : t("Review & approve")}
        </button>
      )}
      {offers
        .filter((offer) => offer.kind === "update")
        .map((offer) => (
          <button
            key={catalogKey(offer.item)}
            id={`update-${plugin.slug}`}
            type="button"
            className="btn btn-sm btn-primary btn-outline"
            onClick={() => act("offer", offer)}
          >
            {t("Update to v%{version}", { version: offer.item.version })}
          </button>
        ))}
      {ready && (
        <button
          id={`setup-${plugin.slug}`}
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => act("setup")}
        >
          {t("Set up")}
        </button>
      )}
      <RowActions>
        {!ready && !plugin.pending_approval && (
          <RowAction
            id={`toggle-${plugin.slug}`}
            icon="power"
            title={pluginToggleLabel(plugin.enabled)}
            disabled={toggling}
            onClick={() => act("toggle")}
          />
        )}
        {!ready && (
          <RowAction
            id={`settings-${plugin.slug}`}
            icon="cog-6-tooth"
            title={t("Settings")}
            disabled={settingsReason !== null}
            disabledReason={settingsReason}
            onClick={() => act("settings")}
          />
        )}
        <RowMenu plugin={plugin} offers={offers} ready={ready} toggling={toggling} act={act} />
      </RowActions>
    </>
  );
}

function offerLabel(t: ReturnType<typeof useT>, { item, kind }: RowOffer): string {
  return kind === "replace"
    ? t("Install store version")
    : t("Replace with v%{version} from %{source}", {
        version: item.version,
        source: item.source_id ? (item.source_name ?? "") : t("Mydia plugin index"),
      });
}

function RowMenu({
  plugin,
  offers,
  ready,
  toggling,
  act,
}: {
  plugin: PluginConfig;
  offers: RowOffer[];
  ready: boolean;
  toggling: boolean;
  act: Act;
}) {
  const t = useT();
  const replacements = offers.filter((offer) => offer.kind !== "update");
  const approved = !plugin.pending_approval;
  if (!approved && !plugin.removable && replacements.length === 0) {
    return null;
  }
  const choose = (action: RowActionName, offer?: RowOffer) => {
    // The menu is open while something in it has the focus.
    (document.activeElement as HTMLElement | null)?.blur();
    act(action, offer);
  };
  return (
    <div className="dropdown dropdown-end">
      {/* biome-ignore lint/a11y/useSemanticElements: Safari never focuses a clicked button, and focus opens the menu */}
      <div
        id={`more-${plugin.slug}`}
        tabIndex={0}
        role="button"
        className="btn btn-sm btn-ghost"
        title={t("More actions")}
        aria-label={t("More actions")}
      >
        <PageIcon name="ellipsis-vertical" className="w-4 h-4" />
      </div>
      <ul className="dropdown-content menu bg-base-100 rounded-box z-10 w-64 p-2 shadow border border-base-300">
        {ready && (
          <li>
            <button
              id={`toggle-${plugin.slug}`}
              type="button"
              disabled={toggling}
              onClick={() => choose("toggle")}
            >
              {pluginToggleLabel(plugin.enabled)}
            </button>
          </li>
        )}
        {approved && (
          <>
            <li>
              <button id={`details-${plugin.slug}`} type="button" onClick={() => choose("details")}>
                {t("Details")}
              </button>
            </li>
            <li>
              <button id={`logs-${plugin.slug}`} type="button" onClick={() => choose("logs")}>
                {t("Logs")}
              </button>
            </li>
          </>
        )}
        {replacements.map((offer) => (
          <li key={catalogKey(offer.item)}>
            <button type="button" onClick={() => choose("offer", offer)}>
              {offerLabel(t, offer)}
            </button>
          </li>
        ))}
        {plugin.removable && (
          <li>
            <button
              id={`remove-${plugin.slug}`}
              type="button"
              className="text-error"
              onClick={() => choose("remove")}
            >
              {t("Remove")}
            </button>
          </li>
        )}
      </ul>
    </div>
  );
}
