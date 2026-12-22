import { Link } from "@tanstack/react-router";
import { useState } from "react";
import { profileUrl } from "../../../app/media";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { PosterRail } from "../Rails";
import type { Detail } from "./model";

type Video = Detail["videos"][number];

/** `Modals.trailer_modal/1`, with a button per trailer when there are several. */
function TrailerModal({ videos, onClose }: { videos: Video[]; onClose: () => void }) {
  const t = useT();
  const [index, setIndex] = useState(0);
  const video = videos[index] ?? videos[0];
  if (!video) {
    return null;
  }
  const label = (v: Video, i: number) => v.name || t("Trailer %{number}", { number: i + 1 });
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
        <div className="space-y-2">
          <div className="relative aspect-video overflow-hidden rounded-lg bg-black">
            <iframe
              key={video.key}
              className="h-full w-full"
              src={`https://www.youtube-nocookie.com/embed/${encodeURIComponent(video.key)}?autoplay=1&rel=0`}
              title={label(video, index)}
              allow="autoplay; encrypted-media; fullscreen; picture-in-picture"
              referrerPolicy="strict-origin-when-cross-origin"
              allowFullScreen
            />
          </div>
          <div className="flex flex-wrap items-center gap-1 px-2 pb-2">
            {videos.length > 1 &&
              videos.map((v, i) => (
                <button
                  key={v.key}
                  type="button"
                  title={label(v, i)}
                  aria-pressed={i === index}
                  className={`btn btn-xs max-w-48 ${i === index ? "btn-primary" : "btn-ghost text-white/80 hover:bg-white/10 hover:text-white"}`}
                  onClick={() => setIndex(i)}
                >
                  <span className="truncate">{label(v, i)}</span>
                </button>
              ))}
            <a
              href={`https://www.youtube.com/watch?v=${encodeURIComponent(video.key)}`}
              target="_blank"
              rel="noopener noreferrer"
              className="btn btn-ghost btn-xs ml-auto text-white/80 hover:bg-white/10 hover:text-white"
            >
              <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3" />{" "}
              {t("Open on YouTube")}
            </a>
          </div>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/80" onClick={onClose} />
    </div>
  );
}

const POP =
  "relative origin-bottom motion-safe:transition-[scale,box-shadow] duration-300 ease-out group-hover:scale-135 group-hover:z-10 group-hover:shadow-2xl group-hover:ring-2 group-hover:ring-primary group-focus-visible:scale-135 group-focus-visible:z-10 group-focus-visible:shadow-2xl group-focus-visible:ring-2 group-focus-visible:ring-primary";
const AVATAR = "mx-auto mt-5 mb-2 h-16 w-16 rounded-full md:h-20 md:w-20";

/** `PersonComponents.cast_person/1` as a card linking to the person search. */
function CastPerson({ member, index }: { member: Detail["cast"][number]; index: number }) {
  const t = useT();
  const photo = profileUrl(member.profile_path);
  return (
    <Link
      id={`media-cast-person-${index}`}
      to="/discover"
      search={{ type: "person", q: member.name }}
      className="group block w-full text-center"
      title={t("Search for %{name}", { name: member.name })}
    >
      {photo ? (
        <img src={photo} alt="" loading="lazy" className={`${AVATAR} object-cover ${POP}`} />
      ) : (
        <div className={`${AVATAR} flex items-center justify-center bg-base-300 ${POP}`}>
          <HeroIcon name="user" className="h-8 w-8 text-base-content/30" />
        </div>
      )}
      <p className="line-clamp-1 text-sm font-medium">{member.name}</p>
      {member.character && (
        <p className="line-clamp-1 text-xs text-base-content/60">{member.character}</p>
      )}
    </Link>
  );
}

/** `OverviewComponents.overview_section/1`. */
export function Overview({ item }: { item: Detail }) {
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
              <CastPerson member={c} index={index} />
            </div>
          ))}
        </PosterRail>
      )}
      {trailer && <TrailerModal videos={item.videos} onClose={() => setTrailer(false)} />}
    </div>
  );
}
