import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { profileUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../library/HeroIcon";
import type { PersonStub } from "./PersonModal";

/** How a round headshot grows out of its card when the card around it (`group`) is pointed at or focused. */
export const HEADSHOT_POP =
  "relative origin-bottom motion-safe:transition-[scale,box-shadow] duration-300 ease-out group-hover:scale-135 group-hover:z-10 group-hover:shadow-2xl group-hover:ring-2 group-hover:ring-primary group-focus-visible:scale-135 group-focus-visible:z-10 group-focus-visible:shadow-2xl group-focus-visible:ring-2 group-focus-visible:ring-primary";
const AVATAR = "mx-auto mt-5 mb-2 h-16 w-16 rounded-full md:h-20 md:w-20";

type Member = {
  name?: string | null;
  character?: string | null;
  profile_path?: string | null;
  tmdb_person_id?: number | null;
};

/**
 * `PersonComponents.cast_person/1` as a card. It opens the person popup; a member TMDB could not
 * match links to the people search for their name, so the user picks the right person.
 */
export function CastPerson({
  member,
  index,
  idPrefix = "cast-person",
  onOpen,
}: {
  member: Member;
  /** An actor credited twice is in the cast twice. */
  index: number;
  idPrefix?: string;
  onOpen: (person: PersonStub) => void;
}) {
  const t = useT();
  const name = member.name ?? "";
  const photo = profileUrl(member.profile_path);
  const id = member.tmdb_person_id;
  const body = (searches: boolean): ReactNode => (
    <>
      {photo ? (
        <img
          src={photo}
          alt=""
          loading="lazy"
          className={`${AVATAR} object-cover ${HEADSHOT_POP}`}
        />
      ) : (
        <span className={`${AVATAR} flex items-center justify-center bg-base-300 ${HEADSHOT_POP}`}>
          <HeroIcon name="user" className="h-8 w-8 text-base-content/30" />
        </span>
      )}
      <span className="line-clamp-1 text-sm font-medium">
        {name}
        {searches && (
          <HeroIcon
            name="magnifying-glass"
            className="ml-0.5 h-3 w-3 align-middle text-base-content/40"
          />
        )}
      </span>
      {member.character && (
        <span className="line-clamp-1 text-xs text-base-content/60">{member.character}</span>
      )}
    </>
  );
  if (id == null) {
    return (
      <Link
        id={`${idPrefix}-search-${index}`}
        to="/discover"
        search={{ type: "person", q: name }}
        className="group block w-full text-center"
        title={t("Search for %{name}", { name })}
      >
        {body(true)}
      </Link>
    );
  }
  return (
    <button
      id={`${idPrefix}-${id}-${index}`}
      type="button"
      className="group block w-full cursor-pointer text-center"
      onClick={() => onOpen({ id, name, profilePath: member.profile_path ?? null })}
    >
      {body(false)}
    </button>
  );
}
