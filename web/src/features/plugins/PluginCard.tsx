import { HeroIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";
import type { PluginStoreItem } from "./api";
import { addsLabel } from "./presentation";
import { catalogKey } from "./sections";

/** One store plugin that is not installed. */
export function PluginCard({
  item,
  onInstall,
}: {
  item: PluginStoreItem;
  onInstall: (item: PluginStoreItem) => void;
}) {
  const t = useT();
  const key = catalogKey(item);
  const labels = item.adds.map(addsLabel).filter((label) => label !== null);
  return (
    <article
      id={`catalog-card-${key}`}
      aria-labelledby={`catalog-name-${key}`}
      className="flex flex-col gap-3 rounded-box border border-base-300 bg-base-200 p-4"
    >
      <div className="flex items-start gap-3">
        <span className="flex h-10 w-10 shrink-0 items-center justify-center rounded-box bg-primary/10 text-primary">
          <HeroIcon name={item.icon ?? "hero-puzzle-piece"} className="h-6 w-6" />
        </span>
        <div className="min-w-0 flex-1">
          <h3 id={`catalog-name-${key}`} className="font-semibold [overflow-wrap:anywhere]">
            {item.name}
          </h3>
          {item.source_id ? (
            <span
              id={`catalog-third-party-${key}`}
              className="badge badge-warning badge-outline badge-sm max-w-full truncate"
            >
              {t("Third-party · %{name}", { name: item.source_name ?? "" })}
            </span>
          ) : (
            item.author && <p className="text-xs text-base-content/60">{item.author}</p>
          )}
        </div>
      </div>
      <p className="line-clamp-2 text-sm text-base-content/70">
        {item.summary ?? item.description}
      </p>
      <div className="mt-auto flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap gap-1">
          {labels.map((label) => (
            <span key={label} className="badge badge-ghost badge-sm">
              {label}
            </span>
          ))}
        </div>
        <button
          id={`install-${key}`}
          type="button"
          className="btn btn-primary btn-sm ml-auto"
          aria-describedby={`catalog-name-${key}`}
          onClick={() => onInstall(item)}
        >
          {t("Install")}
        </button>
      </div>
    </article>
  );
}
