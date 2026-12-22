import { useT } from "../../i18n";
import { Icon, type IconName } from "../system/icons";
import type { CapGroup, CapSummary } from "./presentation";

const GROUP_ICON: Record<CapGroup["key"], IconName> = {
  talks_to: "globe-alt",
  can_see: "eye",
  can_change: "pencil-square",
  adds: "plus-circle",
};

/** `MydiaWeb.AdminPluginsLive.Components.capability_summary/1`. */
export function CapabilitySummaryView({ id, summary }: { id: string; summary: CapSummary }) {
  const t = useT();
  return (
    <div id={id} className="space-y-3">
      {summary.groups.map((group) => (
        <section
          key={group.key}
          id={`${id}-group-${group.key}`}
          className={`rounded-lg p-3 ${group.emphasized ? "bg-warning/10" : "bg-base-200"}`}
        >
          <h4 className="flex items-center gap-2 text-sm font-semibold">
            <Icon name={GROUP_ICON[group.key]} className="h-4 w-4 shrink-0" />
            {group.title}
          </h4>
          <ul className="mt-1 ml-6 space-y-0.5 text-sm">
            {group.lines.map((line, index) => (
              <li
                // biome-ignore lint/suspicious/noArrayIndexKey: lines are derived from the plugin manifest, have no id and labels may repeat; the list is read-only and re-rendered as a whole
                key={index}
                className="flex items-center gap-2"
                data-new={line.isNew ? "true" : undefined}
              >
                <span>{line.label}</span>
                {line.isNew && <span className="badge badge-warning badge-sm">{t("New")}</span>}
              </li>
            ))}
          </ul>
        </section>
      ))}
      {summary.also.length > 0 && (
        <p id={`${id}-also`} className="text-xs text-base-content/60">
          {t("Also:")}{" "}
          {summary.also.map((line, index) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: lines are derived from the plugin manifest, have no id and labels may repeat; the list is read-only and re-rendered as a whole
            <span key={index} data-new={line.isNew ? "true" : undefined}>
              {line.label}
              {line.isNew && <span className="font-medium text-warning"> {t("(new)")}</span>}
              {index === summary.also.length - 1 ? "." : ", "}
            </span>
          ))}
        </p>
      )}
    </div>
  );
}
