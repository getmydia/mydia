import { useState } from "react";
import { useT } from "../../../i18n";
import { CastPerson } from "../../metadata/CastPerson";
import type { PersonStub } from "../../metadata/PersonModal";
import { TrailerPlayer } from "../../metadata/TrailerPlayer";
import { HeroIcon } from "../HeroIcon";
import { PosterRail } from "../Rails";
import type { Detail } from "./model";

type Video = Detail["videos"][number];

/** `Modals.trailer_modal/1`, with a button per trailer when there are several. */
function TrailerModal({ videos, onClose }: { videos: Video[]; onClose: () => void }) {
  const t = useT();
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-label={t("Trailer")}>
      <div className="modal-box relative max-w-4xl overflow-hidden bg-black p-0">
        <button
          type="button"
          className="btn btn-circle btn-sm absolute top-2 right-2 z-10 border-0 bg-black/50 hover:bg-black/70"
          aria-label={t("Close")}
          onClick={onClose}
        >
          <HeroIcon name="x-mark" className="h-5 w-5 text-white" />
        </button>
        <TrailerPlayer videos={videos} autoplay onDark />
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/80" onClick={onClose} />
    </div>
  );
}

/** `OverviewComponents.overview_section/1`. */
export function Overview({
  item,
  onOpenPerson,
}: {
  item: Detail;
  onOpenPerson: (person: PersonStub) => void;
}) {
  const t = useT();
  const [trailer, setTrailer] = useState(false);
  return (
    <div className="mb-4 space-y-4 text-sm">
      <div className="flex flex-wrap items-start gap-4">
        <p
          className="line-clamp-2 min-w-[200px] flex-1 leading-relaxed text-base-content/70"
          title={item.overview ?? undefined}
        >
          {item.overview || t("No overview available.")}
        </p>
        <div className="ml-auto flex flex-shrink-0 items-center gap-2">
          {item.videos.length > 0 && (
            <button
              id="trailer-button"
              type="button"
              className="btn btn-sm btn-soft btn-primary gap-1.5 2xl:btn-md"
              onClick={() => setTrailer(true)}
            >
              <HeroIcon name="play-circle" className="h-4 w-4 2xl:h-5 2xl:w-5" />
              <span>{t("Trailer")}</span>
            </button>
          )}
          {item.crew.length > 0 && (
            <div className="dropdown dropdown-end">
              <button
                id="crew-button"
                type="button"
                className="btn btn-sm btn-soft btn-primary gap-1.5 2xl:btn-md"
              >
                <HeroIcon name="users" className="h-4 w-4 2xl:h-5 2xl:w-5" />
                <span>{t("Crew")}</span>
                <HeroIcon name="chevron-down" className="h-3 w-3 opacity-60 2xl:h-4 2xl:w-4" />
              </button>
              <div className="dropdown-content card card-compact z-50 w-72 max-w-[calc(100vw-2rem)] border border-base-300 bg-base-100 p-2 shadow-xl">
                <ul id="crew-list" aria-label={t("Crew")} className="card-body space-y-1 p-3">
                  {item.crew.map((c) => (
                    <li key={`${c.name}|${c.job}`} className="text-sm">
                      <span className="font-medium">{c.name}</span>{" "}
                      <span className="text-base-content/60">· {c.job}</span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}
        </div>
      </div>
      {item.cast.length > 0 && (
        <PosterRail id="media-cast-row" role="list" label={t("Cast")}>
          {item.cast.map((c, index) => (
            // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
            <div
              key={`${c.name}|${c.character ?? ""}`}
              role="listitem"
              className="w-24 shrink-0 snap-start"
            >
              <CastPerson
                member={c}
                index={index}
                idPrefix="media-cast-person"
                onOpen={onOpenPerson}
              />
            </div>
          ))}
        </PosterRail>
      )}
      {trailer && <TrailerModal videos={item.videos} onClose={() => setTrailer(false)} />}
    </div>
  );
}
