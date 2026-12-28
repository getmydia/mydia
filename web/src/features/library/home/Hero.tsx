import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { type KeyboardEvent, type PointerEvent, useEffect, useRef, useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { backdropUrl } from "../../../app/media";
import { useT } from "../../../i18n";
import { type Item, ItemActions, titleOf } from "../../metadata/DiscoverParts";
import type { DiscoverMediaType } from "../../metadata/libraryApi";
import { detailsQuery, type Titles } from "../../metadata/titles";
import { HeroIcon } from "../HeroIcon";
import { slidesOf, trendingQuery } from "./trending";

const ADVANCE_MS = 8_000;
const TRAILER_DELAY_MS = 1_500;
const GENRES_PER_SLIDE = 2;
const NOCOOKIE_ORIGIN = "https://www.youtube-nocookie.com";

type Video = components["schemas"]["Video"];

const matches = (query: string) =>
  typeof window.matchMedia === "function" && window.matchMedia(query).matches;

/** `Hero.pick_trailer/1`: an official trailer, else any trailer, else a teaser. */
export function pickTrailer(videos: Video[] | undefined): string | null {
  const youtube = (videos ?? []).filter((v) => v.site === "YouTube" && v.key);
  const video =
    youtube.find((v) => v.type === "Trailer" && v.official) ??
    youtube.find((v) => v.type === "Trailer") ??
    youtube.find((v) => v.type === "Teaser");
  return video?.key ?? null;
}

/** `origin` lets the player accept the unmute command from this page. */
function trailerUrl(key: string): string {
  const params = new URLSearchParams({
    autoplay: "1",
    mute: "1",
    controls: "0",
    loop: "1",
    playlist: key,
    playsinline: "1",
    rel: "0",
    enablejsapi: "1",
    origin: window.location.origin,
  });
  return `${NOCOOKIE_ORIGIN}/embed/${encodeURIComponent(key)}?${params}`;
}

/**
 * The veil between a slide's picture and its text, strongest behind the text at the bottom. It takes
 * the page's colour, which washes a picture out more on a light theme, so it is thinner there, and
 * thinner again over a trailer. `HALO` keeps the text readable where the veil is thin; it is a
 * filter because the clamped title clips a text shadow.
 */
const VEIL =
  "pointer-events-none absolute inset-0 bg-gradient-to-t from-base-300 to-transparent transition-opacity duration-700 via-base-300/45 dark:via-base-300/50";
const HALO =
  "[filter:drop-shadow(0_0_2px_var(--color-base-300))_drop-shadow(0_0_8px_var(--color-base-300))]";

/** The muted trailer that plays behind a slide while the pointer rests on it. */
function HoverTrailer({
  videoKey,
  title,
  onLoaded,
  onUnmuted,
}: {
  videoKey: string;
  title: string;
  onLoaded: () => void;
  onUnmuted: () => void;
}) {
  const t = useT();
  const frame = useRef<HTMLIFrameElement>(null);
  const [loaded, setLoaded] = useState(false);
  const [muted, setMuted] = useState(true);
  return (
    <>
      <iframe
        ref={frame}
        src={trailerUrl(videoKey)}
        title={title}
        allow="autoplay; encrypted-media"
        tabIndex={-1}
        onLoad={() => {
          setLoaded(true);
          onLoaded();
        }}
        className={`pointer-events-none absolute inset-0 h-full w-full scale-[1.35] transition-opacity duration-700 ${loaded ? "opacity-100" : "opacity-0"}`}
      />
      {/* Only once the player has loaded, so the command reaches a player that listens. */}
      {loaded && muted && (
        <button
          type="button"
          aria-label={t("Unmute trailer")}
          className="btn btn-ghost btn-xs btn-circle absolute top-12 left-3 z-10 bg-base-100/40 backdrop-blur sm:top-3"
          onClick={() => {
            frame.current?.contentWindow?.postMessage(
              JSON.stringify({ event: "command", func: "unMute", args: [] }),
              NOCOOKIE_ORIGIN,
            );
            setMuted(false);
            onUnmuted();
          }}
        >
          <HeroIcon name="speaker-x-mark" className="h-4 w-4" />
        </button>
      )}
    </>
  );
}

/**
 * `HeroComponents.hero_side/1` with its `HeroCarousel` hook: rotates every eight seconds unless
 * paused, pointed at, focused or in a background tab, and plays a muted trailer while a mouse
 * rests on the slide. Nothing is asked of YouTube before that.
 */
function Carousel({
  type,
  aspect,
  label,
  slides,
  titles,
}: {
  type: DiscoverMediaType;
  aspect: string;
  label: string;
  slides: Item[];
  titles: Titles;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const side = type === "movie" ? "movie" : "tv";
  const root = useRef<HTMLElement>(null);
  const [index, setIndex] = useState(0);
  const [paused, setPaused] = useState(false);
  const [hovered, setHovered] = useState(false);
  const [pointed, setPointed] = useState(false);
  const [focused, setFocused] = useState(false);
  const [trailer, setTrailer] = useState<{ slide: string; key: string; loaded: boolean } | null>(
    null,
  );
  const [still] = useState(() => matches("(prefers-reduced-motion: reduce)"));
  const [trailers] = useState(() => !still && matches("(hover: hover) and (pointer: fine)"));
  const count = slides.length;
  const active = count > 0 ? index % count : 0;
  const waiting = paused || hovered || focused;
  const rotating = !still && count > 1 && !waiting;

  const genres = useQuery({
    queryKey: ["metadata", "genres", type],
    staleTime: 3600_000,
    queryFn: async () => {
      const { data } = await api.GET("/api/v1/metadata/genres", { params: { query: { type } } });
      return data ?? [];
    },
  });
  const genreNames = (item: Item) =>
    item.genre_ids
      .flatMap((id) => (genres.data ?? []).find((g) => g.id === id)?.name ?? [])
      .slice(0, GENRES_PER_SLIDE);

  useEffect(() => {
    if (!rotating) {
      return;
    }
    const timer = window.setInterval(() => {
      if (!document.hidden) {
        setIndex((i) => (i + 1) % count);
      }
    }, ADVANCE_MS);
    return () => window.clearInterval(timer);
  }, [rotating, count]);

  const current = slides[active];
  const slideKey = current?.provider_id;
  const latest = useRef(current);
  latest.current = current;
  useEffect(() => {
    setTrailer(null);
    if (!trailers || !pointed || !slideKey) {
      return;
    }
    let left = false;
    const timer = window.setTimeout(async () => {
      if (!latest.current) {
        return;
      }
      const details = await queryClient.fetchQuery(detailsQuery(latest.current)).catch(() => null);
      const key = pickTrailer(details?.videos);
      if (key && !left) {
        setTrailer({ slide: slideKey, key, loaded: false });
      }
    }, TRAILER_DELAY_MS);
    return () => {
      left = true;
      window.clearTimeout(timer);
    };
  }, [trailers, pointed, slideKey, queryClient]);

  /** Arrow keys move between slides while a dot has focus, and focus follows the active dot. */
  const onDotKey = (e: KeyboardEvent) => {
    const step = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (step === 0) {
      return;
    }
    e.preventDefault();
    const next = (active + step + count) % count;
    setIndex(next);
    root.current?.querySelector<HTMLElement>(`#hero-${side}-dot-${next}`)?.focus();
  };

  return (
    <section
      ref={root}
      id={`hero-${side}`}
      aria-roledescription="carousel"
      aria-live={rotating ? "off" : "polite"}
      aria-label={label}
      className={`relative overflow-hidden rounded-box bg-base-300 ${aspect}`}
      onPointerEnter={(e: PointerEvent) => {
        setHovered(true);
        // A finger resting on a touchscreen also enters; only a mouse or pen starts a trailer.
        setPointed(e.pointerType !== "touch");
      }}
      onPointerLeave={() => {
        setHovered(false);
        setPointed(false);
      }}
      onFocus={() => setFocused(true)}
      onBlur={(e) => setFocused(e.currentTarget.contains(e.relatedTarget))}
    >
      {slides.map((item, i) => {
        const rating =
          typeof item.vote_average === "number" && item.vote_average > 0
            ? item.vote_average.toFixed(1)
            : null;
        const playing = i === active && trailer?.slide === item.provider_id ? trailer : null;
        const meta = [...(item.year == null ? [] : [String(item.year)]), ...genreNames(item)];
        return (
          <article
            key={item.provider_id}
            id={`hero-${side}-slide-${item.provider_id}`}
            aria-roledescription="slide"
            aria-label={titleOf(item)}
            aria-hidden={i !== active}
            className={`absolute inset-0 ${i === active ? "" : "hidden"}`}
          >
            <img
              src={backdropUrl(item.backdrop_path) ?? ""}
              alt=""
              loading={i === 0 ? "eager" : "lazy"}
              className="absolute inset-0 h-full w-full object-cover"
            />
            <div data-hero-trailer className="absolute inset-0 overflow-hidden">
              {playing && (
                <HoverTrailer
                  key={playing.key}
                  videoKey={playing.key}
                  title={titleOf(item)}
                  onLoaded={() => setTrailer((t) => t && { ...t, loaded: true })}
                  // A removed button sends no blur in Firefox, which would leave the slides stopped.
                  onUnmuted={() => setFocused(false)}
                />
              )}
            </div>
            <div
              className={`${VEIL} ${playing?.loaded ? "opacity-85 dark:opacity-90" : "opacity-100"}`}
            />
            {rating && (
              <span
                data-role="hero-rating"
                className="badge badge-warning badge-sm absolute top-3 right-3 gap-1 font-semibold"
              >
                <HeroIcon name="hero-star-solid" className="h-3 w-3" />
                {rating}
              </span>
            )}
            <div className="absolute inset-x-0 bottom-0 flex flex-col gap-1.5 p-4 md:p-6">
              <span className="badge badge-primary badge-sm font-semibold tracking-wider uppercase">
                {label}
              </span>
              <h3 className={`line-clamp-2 text-2xl leading-tight font-bold xl:text-3xl ${HALO}`}>
                {titleOf(item)}
              </h3>
              {meta.length > 0 && (
                <p data-role="hero-meta" className={`text-sm text-base-content/90 ${HALO}`}>
                  {meta.join(" · ")}
                </p>
              )}
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <ItemActions
                  item={item}
                  actions={titles.actions}
                  ignored={false}
                  className="w-auto min-w-32"
                />
                <button
                  id={`hero-${side}-details-${item.provider_id}`}
                  type="button"
                  className="btn btn-sm btn-ghost bg-base-100/30 backdrop-blur"
                  onClick={() => titles.openTitle(item)}
                >
                  <HeroIcon name="hero-information-circle" className="h-4 w-4" /> {t("Details")}
                </button>
              </div>
            </div>
          </article>
        );
      })}
      {count > 1 && (
        <div className="absolute top-3 left-3 flex items-center gap-1.5 sm:top-auto sm:right-4 sm:bottom-4 sm:left-auto md:right-6 md:bottom-6">
          {!still && (
            <button
              id={`hero-${side}-pause`}
              type="button"
              aria-label={t("Pause rotation")}
              aria-pressed={paused}
              className="btn btn-ghost btn-xs btn-circle mr-1 bg-base-100/30 backdrop-blur"
              onClick={() => setPaused(!paused)}
            >
              <HeroIcon name={paused ? "play-solid" : "pause-solid"} className="h-3 w-3" />
            </button>
          )}
          {slides.map((item, i) => (
            <button
              key={item.provider_id}
              id={`hero-${side}-dot-${i}`}
              type="button"
              aria-label={t("Show slide %{number}", { number: i + 1 })}
              aria-current={i === active}
              className={`h-2 rounded-full transition-all duration-300 ${i === active ? "w-6 bg-primary" : "w-2 bg-base-content/40"}`}
              onClick={() => setIndex(i)}
              onKeyDown={onDotKey}
            />
          ))}
        </div>
      )}
    </section>
  );
}

/** `HeroComponents.hero_widget/1`: the trending movies and shows side by side. */
export function Hero({ titles }: { titles: Titles }) {
  const t = useT();
  const [movies, tv] = useQueries({
    queries: [trendingQuery("movie"), trendingQuery("tv_show")],
  });
  const sides = [
    { type: "movie" as const, side: "movie", label: t("Trending movies"), query: movies },
    { type: "tv_show" as const, side: "tv", label: t("Trending TV shows"), query: tv },
  ]
    .map((s) => ({
      ...s,
      loading: s.query.isPending,
      slides: slidesOf(s.query.data).map(titles.decorate),
    }))
    .filter((s) => s.loading || s.slides.length > 0);
  if (sides.length === 0) {
    return null;
  }
  // 21:9 suits a carousel that spans the page, or half of a very wide one; half of a laptop-width
  // page at 21:9 is too short for the title and actions.
  const aspect =
    sides.length === 1
      ? "aspect-video lg:col-span-2 lg:aspect-[21/9]"
      : "aspect-video min-[1920px]:aspect-[21/9]";
  return (
    <div id="hero-widget" className="mb-6 grid grid-cols-1 gap-3 md:mb-8 md:gap-4 lg:grid-cols-2">
      {sides.map((s) =>
        s.loading ? (
          <div
            key={s.side}
            id={`hero-${s.side}-skeleton`}
            className={`skeleton rounded-box ${aspect}`}
          />
        ) : (
          <Carousel
            key={s.side}
            type={s.type}
            aspect={aspect}
            label={s.label}
            slides={s.slides}
            titles={titles}
          />
        ),
      )}
    </div>
  );
}
