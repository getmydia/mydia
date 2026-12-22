import { useState } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "../library/HeroIcon";

export type Trailer = { key: string; name?: string | null };

/** `TrailerComponents.trailer_player/1`: the first trailer, and a button per trailer when there are several. */
export function TrailerPlayer({
  videos,
  autoplay = false,
  onDark = false,
}: {
  videos: Trailer[];
  autoplay?: boolean;
  /** On a black dialog the buttons need light text. */
  onDark?: boolean;
}) {
  const t = useT();
  const [index, setIndex] = useState(0);
  const video = videos[index] ?? videos[0];
  if (!video) {
    return null;
  }
  const label = (v: Trailer, i: number) => v.name || t("Trailer %{number}", { number: i + 1 });
  const ghost = `btn-ghost ${onDark ? "text-white/80 hover:bg-white/10 hover:text-white" : ""}`;
  return (
    <div className="space-y-2">
      <div className="relative aspect-video overflow-hidden rounded-lg bg-black">
        <iframe
          key={video.key}
          className="h-full w-full"
          src={`https://www.youtube-nocookie.com/embed/${encodeURIComponent(video.key)}?rel=0${autoplay ? "&autoplay=1" : ""}`}
          title={label(video, index)}
          allow="autoplay; encrypted-media; fullscreen; picture-in-picture"
          referrerPolicy="strict-origin-when-cross-origin"
          loading="lazy"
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
              className={`btn btn-xs max-w-48 ${i === index ? "btn-primary" : ghost}`}
              onClick={() => setIndex(i)}
            >
              <span className="truncate">{label(v, i)}</span>
            </button>
          ))}
        <a
          href={`https://www.youtube.com/watch?v=${encodeURIComponent(video.key)}`}
          target="_blank"
          rel="noopener noreferrer"
          className={`btn btn-xs ml-auto ${ghost}`}
        >
          <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3" /> {t("Open on YouTube")}
        </a>
      </div>
    </div>
  );
}
