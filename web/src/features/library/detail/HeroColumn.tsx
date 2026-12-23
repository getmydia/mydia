import { useQuery } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import { posterUrl } from "../../../app/media";
import { useShellFlags } from "../../../app/navData";
import { useT } from "../../../i18n";
import { shortDate } from "../dateNames";
import { HeroIcon } from "../HeroIcon";
import { CategoryBadge, formatFileSize } from "../PosterCard";
import { useItemData } from "./itemData";
import { audioChoiceLabel, availabilityLabel, bestFile, type Detail, playerUrl } from "./model";
import {
  AddToCollectionModal,
  AvailabilityModal,
  DownloadAudioModal,
  itemOptionsQuery,
  QualityProfileModal,
  TargetLibraryModal,
  useFavorite,
} from "./Pickers";
import { PosterPicker } from "./PosterPicker";

type Picker = "poster" | "quality" | "audio" | "availability" | "library" | "collection";

/** One row of the info card: a button when `onClick` is given (`HeroRow.row_button/1`). */
function InfoRow({
  id,
  icon,
  tint,
  label,
  title,
  onClick,
  children,
}: {
  id?: string;
  icon: string;
  tint: string;
  label: string;
  title?: string;
  onClick?: () => void;
  children: ReactNode;
}) {
  const body = (
    <>
      <div className={`flex h-8 w-8 flex-shrink-0 items-center justify-center rounded-lg ${tint}`}>
        <HeroIcon name={icon} className="h-4 w-4" />
      </div>
      <div className="min-w-0 flex-1 text-left">
        <div className="text-xs text-base-content/50">{label}</div>
        {children}
      </div>
    </>
  );
  if (!onClick) {
    return (
      <div id={id} className="flex items-center gap-2.5 px-2 py-1.5">
        {body}
      </div>
    );
  }
  return (
    <button
      id={id}
      type="button"
      title={title}
      className="btn btn-ghost btn-block group h-auto min-h-0 flex-nowrap justify-start gap-2.5 px-2 py-1.5 text-left font-normal hover:bg-base-300/50"
      onClick={onClick}
    >
      {body}
      <HeroIcon
        name="chevron-right"
        className="h-4 w-4 flex-shrink-0 text-base-content/30 transition-colors group-hover:text-base-content/60"
      />
    </button>
  );
}

const VALUE = "truncate text-sm font-medium";

/** `MediaLive.Show.Components.hero_section/1`: the poster, quick actions and settings. */
export function HeroColumn({
  item,
  canEdit,
  play,
  autoSearching,
  onAutoSearch,
  onManualSearch,
  monitoringBusy,
  onToggleMonitored,
  onChangeCategory,
}: {
  item: Detail;
  canEdit: boolean;
  /** The show's next episode; a movie plays its own best file. */
  play: { href: string; label: string } | null;
  autoSearching: boolean;
  onAutoSearch: () => void;
  onManualSearch: () => void;
  monitoringBusy: boolean;
  onToggleMonitored: () => void;
  onChangeCategory: () => void;
}) {
  const t = useT();
  const [picker, setPicker] = useState<Picker | null>(null);
  const { player_enabled } = useShellFlags();
  const favorite = useFavorite(item.id);
  const { findFile } = useItemData();
  const options = useQuery({ ...itemOptionsQuery(item.id), enabled: canEdit }).data;
  const open = (p: Picker) => (canEdit ? () => setPicker(p) : undefined);
  const close = () => setPicker(null);

  const movie = item.type === "movie";
  const file = movie ? bestFile(item.files.filter((f) => !f.extra_kind)) : undefined;
  const action = file
    ? { href: playerUrl("movie", item.id, file.id, item.title), label: t("Play Movie") }
    : play;
  const size =
    item.files.reduce((n, f) => n + (f.size ?? 0), 0) +
    item.seasons.reduce((n, s) => n + s.size, 0);
  const start = item.search_start;
  const target = item.target_library;
  const reason =
    target &&
    {
      explicit: t("chosen"),
      existing_files: t("matches existing files"),
      type_default: t("library default"),
      first_compatible: t("first compatible library"),
    }[target.reason];
  const favoriteTitle = favorite.on ? t("Remove from Favorites") : t("Add to Favorites");

  return (
    <div className="md:sticky md:top-20 md:max-h-[calc(100vh-6rem)] md:self-start md:overflow-y-auto md:overscroll-contain lg:top-4 lg:max-h-[calc(100vh-2rem)] @7xl:static @7xl:max-h-none @7xl:self-stretch @7xl:px-2 @7xl:pb-8 @7xl:[scrollbar-gutter:stable]">
      <div className="card group relative mx-auto mb-4 w-48 bg-base-100 shadow-xl sm:w-56 md:w-full">
        <figure className="aspect-[2/3] overflow-hidden rounded-box bg-base-300">
          <img
            id="media-poster"
            src={posterUrl(item.poster_path)}
            alt={item.title}
            className="h-full w-full object-cover"
          />
        </figure>
        {/* Shown on hover and keyboard focus; always shown where there is no hover (touch). */}
        {canEdit && (
          <button
            id="poster-edit-button"
            type="button"
            className="btn btn-circle btn-sm absolute top-2 right-2 opacity-0 transition-opacity group-hover:opacity-100 focus:opacity-100 [@media(hover:none)]:opacity-100"
            aria-label={t("Change poster")}
            title={t("Change poster")}
            onClick={() => setPicker("poster")}
          >
            <HeroIcon name="pencil" className="h-4 w-4" />
          </button>
        )}
      </div>

      <div className="flex flex-col gap-2">
        {player_enabled && action && (
          <>
            <a
              id={movie ? "play-movie" : "play-next-episode"}
              href={action.href}
              className="btn btn-primary btn-block"
            >
              <HeroIcon name="play-circle-solid" className="h-5 w-5" /> {action.label}
            </a>
            <div className="divider my-1" />
          </>
        )}

        <div className="grid grid-cols-2 gap-2">
          <div className="col-span-2 mb-1 text-xs font-semibold tracking-wider text-base-content/50 uppercase">
            {t.pt("search", "Search")}
          </div>
          {canEdit && (
            <button
              type="button"
              id="auto-search-button"
              className="btn btn-primary"
              disabled={autoSearching}
              onClick={onAutoSearch}
            >
              {autoSearching ? (
                <>
                  <span className="loading loading-spinner loading-sm" /> {t("Searching...")}
                </>
              ) : (
                <>
                  <HeroIcon name="bolt" className="h-5 w-5" /> {t("Auto")}
                </>
              )}
            </button>
          )}
          <button
            type="button"
            id="manual-search-button"
            className={`btn btn-outline ${canEdit ? "" : "col-span-2"}`}
            onClick={onManualSearch}
          >
            <HeroIcon name="magnifying-glass" className="h-5 w-5" /> {t("Manual")}
          </button>
          {findFile && movie && item.files.length === 0 && (
            <button
              type="button"
              id="find-file-button"
              className="btn btn-outline col-span-2"
              onClick={() => findFile()}
            >
              <HeroIcon name="document-magnifying-glass" className="h-5 w-5" />{" "}
              {t("Find file on disk")}
            </button>
          )}
          <button
            type="button"
            id="favorite-button"
            className={`btn ${favorite.on ? "btn-error" : "btn-outline"}`}
            title={favoriteTitle}
            aria-label={favoriteTitle}
            aria-pressed={favorite.on}
            disabled={favorite.toggle.isPending}
            onClick={() => favorite.toggle.mutate()}
          >
            <HeroIcon name={favorite.on ? "heart-solid" : "heart"} className="h-5 w-5" />
            <span className="hidden sm:inline">{favorite.on ? t("Favorited") : t("Favorite")}</span>
          </button>
          <button
            type="button"
            id="collection-button"
            className="btn btn-outline w-full"
            aria-label={t("Add to Collection")}
            onClick={() => setPicker("collection")}
          >
            <HeroIcon name="folder-plus" className="h-5 w-5" />
            <span className="hidden sm:inline">{t("Collection")}</span>
          </button>
        </div>

        {canEdit && (
          <button
            type="button"
            id="media-monitor-toggle"
            className={`btn w-full ${item.monitored ? "btn-success" : "btn-ghost"}`}
            aria-pressed={item.monitored}
            disabled={monitoringBusy}
            onClick={onToggleMonitored}
          >
            <HeroIcon name={item.monitored ? "bookmark-solid" : "bookmark"} className="h-5 w-5" />
            <span>
              {item.monitored
                ? t.pt("monitoring", "Monitored")
                : t.pt("monitoring", "Not Monitored")}
            </span>
          </button>
        )}

        <div className="mt-3 space-y-1 rounded-box bg-base-200/50 p-2">
          <InfoRow
            id="quality-profile-row"
            icon="adjustments-horizontal"
            tint="bg-primary/10 text-primary"
            label={t("Quality Profile")}
            title={t("Click to change quality profile")}
            onClick={open("quality")}
          >
            <div className={VALUE}>
              {item.quality_profile_name ?? (
                <span className="text-base-content/40">{t("Not Set")}</span>
              )}
            </div>
          </InfoRow>
          <InfoRow
            id="download-audio-row"
            icon="language"
            tint="bg-info/10 text-info"
            label={t("Download Audio")}
            title={t("Click to change which audio search prefers")}
            onClick={open("audio")}
          >
            <div className={VALUE}>
              {item.download_audio_language
                ? audioChoiceLabel(t, item.download_audio_language, item.original_language ?? null)
                : t("Server default (%{language})", {
                    language: audioChoiceLabel(t, item.default_download_audio_language, null),
                  })}
            </div>
          </InfoRow>
          {movie && start && (
            <InfoRow
              id="availability-row"
              icon="calendar"
              tint="bg-warning/10 text-warning"
              label={t("Search Starts")}
              title={t("Click to change when automatic search starts")}
              onClick={open("availability")}
            >
              <div className={VALUE}>
                {start.available
                  ? t("Now")
                  : start.eligible_on
                    ? t("On %{date}", { date: shortDate(t, start.eligible_on) })
                    : t("When a release date is known")}
                <span className="text-base-content/50"> · {availabilityLabel(t, start.level)}</span>
              </div>
            </InfoRow>
          )}
          <InfoRow
            id="target-library-row"
            icon="folder"
            tint="bg-accent/10 text-accent"
            label={t.pt("library", "Library")}
            title={t("Click to change the download library")}
            onClick={(options?.libraries.length ?? 0) > 1 ? open("library") : undefined}
          >
            <div className={VALUE}>
              {target ? (
                <>
                  {target.name}{" "}
                  <span className="text-xs font-normal text-base-content/50">{reason}</span>
                </>
              ) : (
                <span className="text-base-content/40">{t("No compatible library")}</span>
              )}
            </div>
          </InfoRow>
          <InfoRow
            id="hero-category-row"
            icon="tag"
            tint="bg-secondary/10 text-secondary"
            label={t("Category")}
            title={t("Click to change category")}
            onClick={canEdit ? onChangeCategory : undefined}
          >
            <div className="text-sm font-medium">
              {item.category ? (
                <CategoryBadge
                  category={item.category}
                  size="sm"
                  override={item.category_override}
                />
              ) : (
                <span className="badge badge-ghost badge-sm">
                  {movie ? t("Movie") : t("TV Show")}
                </span>
              )}
            </div>
          </InfoRow>
          {item.path && (
            <InfoRow icon="folder" tint="bg-accent/10 text-accent" label={t("Path")}>
              <div className="truncate font-mono text-xs" title={item.path}>
                {item.path}
              </div>
            </InfoRow>
          )}
          <InfoRow
            id="hero-size-on-disk"
            icon="circle-stack"
            tint="bg-info/10 text-info"
            label={t("Size on Disk")}
          >
            <div className="font-mono text-sm font-medium">{formatFileSize(size)}</div>
          </InfoRow>
        </div>
      </div>

      {picker === "poster" && <PosterPicker item={item} onClose={close} />}
      {picker === "quality" && <QualityProfileModal item={item} onClose={close} />}
      {picker === "audio" && <DownloadAudioModal item={item} onClose={close} />}
      {picker === "availability" && <AvailabilityModal item={item} onClose={close} />}
      {picker === "library" && <TargetLibraryModal item={item} onClose={close} />}
      {picker === "collection" && <AddToCollectionModal item={item} onClose={close} />}
    </div>
  );
}
