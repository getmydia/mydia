import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { posterUrl, profileUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../library/HeroIcon";
import { type Item, titleOf } from "./DiscoverParts";

/** What is known of a person before their page loads: enough to paint the header. */
export type PersonStub = { id: number; name: string; profilePath: string | null };

type Details = components["schemas"]["PersonDetails"];
type Title = components["schemas"]["PersonTitle"];
type T = ReturnType<typeof useT>;

/** Posters shown per section before "Show all". */
const INITIAL = 12;

const joined = (parts: (string | number | null | undefined)[]) =>
  parts.filter((part) => part != null && part !== "").join(" · ");

/** `PersonComponents.facts_line/2`. */
function facts(t: T, person: Details): string {
  const year = person.birthday?.slice(0, 4);
  const place = person.place_of_birth;
  const born =
    year && place
      ? t("Born %{year} in %{place}", { year, place })
      : year
        ? t("Born %{year}", { year })
        : place
          ? t("Born in %{place}", { place })
          : null;
  const credits = person.movies.length + person.shows.length;
  return joined([
    person.known_for_department,
    born,
    credits > 0 ? t.nt("%{count} credit", "%{count} credits", credits) : null,
  ]);
}

function CreditSection({
  id,
  heading,
  titles,
  onSelect,
}: {
  id: string;
  heading: string;
  titles: Title[];
  onSelect: (item: Item) => void;
}) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  const [ownedOnly, setOwnedOnly] = useState(false);
  if (titles.length === 0) {
    return null;
  }
  // The owned titles can sit past the first twelve, so the filter looks at all of them.
  const shown = ownedOnly
    ? titles.filter((title) => title.library_item_id)
    : expanded
      ? titles
      : titles.slice(0, INITIAL);
  return (
    <div id={id}>
      <div className="mb-3 flex items-baseline justify-between">
        <h3 className="text-lg font-semibold">
          {heading}{" "}
          <span className="text-sm font-normal text-base-content/50">{titles.length}</span>
        </h3>
        {titles.some((title) => title.library_item_id) && (
          <div className="join">
            <button
              id={`${id}-filter-all`}
              type="button"
              aria-pressed={!ownedOnly}
              className={`btn btn-xs join-item ${ownedOnly ? "" : "btn-active"}`}
              onClick={() => setOwnedOnly(false)}
            >
              {t("All")}
            </button>
            <button
              id={`${id}-filter-owned`}
              type="button"
              aria-pressed={ownedOnly}
              className={`btn btn-xs join-item ${ownedOnly ? "btn-active" : ""}`}
              onClick={() => {
                setOwnedOnly(true);
                setExpanded(true);
              }}
            >
              {t("In library")}
            </button>
          </div>
        )}
      </div>
      <div className="grid grid-cols-3 gap-3 sm:grid-cols-4 md:grid-cols-6">
        {shown.map((title) => (
          <button
            key={title.provider_id}
            id={`person-credit-${title.media_type}-${title.provider_id}`}
            type="button"
            className="group text-left"
            onClick={() => onSelect(title)}
          >
            <div className="relative aspect-[2/3] overflow-hidden rounded-lg bg-base-300">
              {title.poster_path && (
                <img
                  src={posterUrl(title.poster_path, "w342")}
                  alt=""
                  loading="lazy"
                  className="h-full w-full object-cover transition group-hover:scale-105"
                />
              )}
              {title.library_item_id && (
                <span className="badge badge-success badge-xs absolute top-1 right-1">
                  <HeroIcon name="check" className="h-3 w-3" />
                </span>
              )}
            </div>
            <p className="mt-1 line-clamp-1 text-sm">{titleOf(title)}</p>
            <p className="line-clamp-1 text-xs text-base-content/60">
              {joined([
                title.year,
                title.media_type === "tv_show" && title.episode_count
                  ? t.nt("%{count} ep", "%{count} eps", title.episode_count)
                  : title.character,
              ])}
            </p>
          </button>
        ))}
      </div>
      {!expanded && titles.length > INITIAL && (
        <button
          id={`${id}-show-all`}
          type="button"
          className="btn btn-ghost btn-sm mt-2"
          onClick={() => setExpanded(true)}
        >
          {t("Show all %{count}", { count: titles.length })}
        </button>
      )}
    </div>
  );
}

function Biography({ text }: { text: string }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <div id="person-bio-block">
      {/* The header cannot shrink, so the whole text scrolls in a box of its own. */}
      <p
        id="person-bio"
        className={`mt-2 leading-relaxed whitespace-pre-line text-base-content/80 ${open ? "max-h-[30vh] overflow-y-auto" : "line-clamp-4"}`}
      >
        {text}
      </p>
      <button
        id="person-bio-toggle"
        type="button"
        className="link link-hover text-sm"
        onClick={() => setOpen(!open)}
      >
        {open ? t("Show less") : t("Read more")}
      </button>
    </div>
  );
}

/** `PersonComponents.person_modal/1`. A title opened from it stacks on top. */
export function PersonModal({
  stub,
  decorate,
  onSelect,
  onClose,
}: {
  stub: PersonStub;
  /** Marks the titles added since the page loaded. */
  decorate: (item: Item) => Item;
  onSelect: (item: Item) => void;
  onClose: () => void;
}) {
  const t = useT();
  const query = useQuery({
    queryKey: ["metadata", "person", stub.id],
    retry: false,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/metadata/people/{id}", {
        params: { path: { id: stub.id } },
      });
      if (error || !data) {
        throw new Error("person failed", { cause: error });
      }
      return data;
    },
  });
  const person = query.data;
  const mark = (titles: Title[]) => titles.map((title) => ({ ...title, ...decorate(title) }));
  const movies = mark(person?.movies ?? []);
  const shows = mark(person?.shows ?? []);
  const owned = [...movies, ...shows].filter((title) => title.library_item_id).length;
  const name = person?.name || stub.name;
  const photo = profileUrl(person?.profile_path ?? stub.profilePath, "h632");
  const line = person ? facts(t, person) : "";
  return (
    <div
      id="person-modal"
      className="modal modal-open z-[890]"
      role="dialog"
      aria-modal="true"
      aria-labelledby="person-modal-name"
    >
      <div className="modal-box flex max-h-[90vh] w-11/12 max-w-4xl flex-col overflow-hidden p-0">
        <div
          id="person-modal-header"
          className="relative flex shrink-0 gap-4 bg-gradient-to-br from-base-300 to-base-100 p-4 md:gap-6 md:p-6"
        >
          <button
            id="person-modal-close"
            type="button"
            aria-label={t("Close")}
            className="btn btn-circle btn-ghost btn-sm absolute top-3 right-3 z-10"
            // biome-ignore lint/a11y/noAutofocus: moves focus into the dialog, as Elixir's focus_wrap does
            autoFocus
            onClick={onClose}
          >
            <HeroIcon name="x-mark" className="h-5 w-5" />
          </button>
          {photo ? (
            <img
              src={photo}
              alt={name}
              className="h-40 w-28 shrink-0 rounded-xl object-cover shadow-lg md:h-56 md:w-40"
            />
          ) : (
            <div className="flex h-40 w-28 shrink-0 items-center justify-center rounded-xl bg-base-300 md:h-56 md:w-40">
              <HeroIcon name="user" className="h-12 w-12 text-base-content/30" />
            </div>
          )}
          <div className="flex min-w-0 flex-col gap-2">
            <h2 id="person-modal-name" className="pr-10 text-2xl font-bold md:text-3xl">
              {name}
            </h2>
            {line && <p className="text-sm text-base-content/70">{line}</p>}
            {owned > 0 && (
              <div className="mt-1 flex gap-2">
                <span id="person-owned-count" className="badge badge-success badge-soft">
                  {t.nt("%{count} in your library", "%{count} in your library", owned)}
                </span>
              </div>
            )}
            {person?.biography && <Biography text={person.biography} />}
          </div>
        </div>
        <div id="person-modal-body" className="flex-1 space-y-8 overflow-y-auto p-4 md:p-6">
          {query.isError ? (
            <div id="person-modal-error" role="alert" className="alert alert-error">
              <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
              <span>{t("Could not load details for %{name}.", { name })}</span>
              <button
                id="person-modal-retry"
                type="button"
                className="btn btn-sm"
                onClick={() => void query.refetch()}
              >
                {t("Try again")}
              </button>
            </div>
          ) : person ? (
            <>
              <CreditSection
                id="person-movies"
                heading={t("Movies")}
                titles={movies}
                onSelect={onSelect}
              />
              <CreditSection
                id="person-shows"
                heading={t("Shows")}
                titles={shows}
                onSelect={onSelect}
              />
            </>
          ) : (
            <div id="person-modal-loading" className="flex items-center justify-center py-12">
              <span className="loading loading-spinner loading-lg" />
              <span className="ml-3 text-base-content/70">{t("Loading details...")}</span>
            </div>
          )}
        </div>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/70" onClick={onClose} />
    </div>
  );
}
