import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import {
  type CardProps,
  CategoryBadge,
  DetailLink,
  episodeCountText,
  formatFileSize,
  formatYear,
  ListProgressBadge,
  MonitorButton,
  qualityBadge,
  StatusBadge,
} from "./PosterCard";
import { SelectionCheckbox, StartSelectionButton, selectOnClick } from "./selection";

/** The list view's header row (`index.html.heex`'s list view header). */
export function ListHeader() {
  const t = useT();
  return (
    <thead>
      <tr className="bg-base-200 text-sm">
        <th className="w-22" />
        <th className="w-14" />
        <th>{t("Title")}</th>
        <th className="hidden w-20 text-center md:table-cell">{t("Year")}</th>
        <th className="hidden w-28 lg:table-cell">{t("Status")}</th>
        <th className="hidden w-20 text-center lg:table-cell">{t("Quality")}</th>
        <th className="hidden w-24 text-right xl:table-cell">{t("Size")}</th>
      </tr>
    </thead>
  );
}

/** One list view row: every column regardless of `poster_fields`, like Elixir's list view. */
export function ListRow({
  row,
  href,
  canEdit,
  selecting,
  selected,
  onStartSelect,
  onToggleSelect,
  onToggleMonitored,
}: CardProps) {
  const t = useT();
  const quality = qualityBadge(row.resolutions);
  const episodes = episodeCountText(t, row);
  const activate = selecting ? onToggleSelect : undefined;
  return (
    <tr
      id={`list-item-${row.id}`}
      className={`group ${selected ? "bg-primary/15" : "hover:bg-base-200/50"} ${selecting ? "cursor-pointer" : ""}`}
      data-selected={selected ? "true" : "false"}
      onClick={selectOnClick(selecting, onToggleSelect)}
    >
      <td className="w-22">
        <div className="flex items-center gap-2">
          {selecting ? (
            <SelectionCheckbox
              title={row.title}
              variant="row"
              checked={selected}
              onChange={onToggleSelect}
            />
          ) : (
            canEdit && (
              <>
                <StartSelectionButton title={row.title} size="xs" onClick={onStartSelect} />
                <MonitorButton
                  monitored={!!row.monitored}
                  onToggle={onToggleMonitored}
                  className="btn btn-circle btn-ghost btn-xs"
                  iconClass={
                    row.monitored ? "h-4 w-4 text-primary" : "h-4 w-4 text-base-content/40"
                  }
                />
              </>
            )
          )}
        </div>
      </td>
      <td className="w-14">
        <DetailLink href={href} className="block w-10" onActivate={activate}>
          <img
            src={posterUrl(row.poster_path)}
            alt={row.title}
            loading="lazy"
            className="h-14 w-10 rounded bg-base-300 object-cover shadow-sm"
          />
        </DetailLink>
      </td>
      <td className="min-w-0">
        <div className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <DetailLink
              href={href}
              className="line-clamp-1 font-medium transition-colors hover:text-primary"
              onActivate={activate}
            >
              {row.title}
            </DetailLink>
            {row.original_title && row.original_title !== row.title && (
              <div className="line-clamp-1 text-sm text-base-content/60">{row.original_title}</div>
            )}
          </div>
          {row.category && (
            <CategoryBadge category={row.category} override={row.category_override} />
          )}
          <ListProgressBadge progress={row.progress} />
        </div>
      </td>
      <td className="hidden text-center text-base-content/70 md:table-cell">
        {formatYear(t, row.year)}
      </td>
      <td className="hidden lg:table-cell">
        <div className="flex flex-col gap-0.5">
          <StatusBadge status={row.status} size="sm" />
          {episodes && <span className="text-xs text-base-content/60">{episodes}</span>}
        </div>
      </td>
      <td className="hidden text-center lg:table-cell">
        {quality ? (
          <span className="badge badge-primary badge-sm">{quality}</span>
        ) : (
          <span className="text-base-content/40">—</span>
        )}
      </td>
      <td
        className="hidden text-right text-sm text-base-content/70 xl:table-cell"
        title={t("Size on disk")}
      >
        {row.total_size > 0 ? (
          <span className="tabular-nums">{formatFileSize(row.total_size)}</span>
        ) : (
          <span className="text-base-content/40">—</span>
        )}
      </td>
    </tr>
  );
}
