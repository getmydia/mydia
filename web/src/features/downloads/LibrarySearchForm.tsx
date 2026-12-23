import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { useDebouncedValue } from "../library/useDebouncedValue";
import { type LibraryMatch, searchLibraryQuery } from "./api";
import { HeroIcon } from "./heroIcons";

/** `LibrarySearchForm.library_search_form/1`: the inline picker that matches a torrent to a library title. */
export function LibrarySearchForm({
  id,
  disabled,
  onSelect,
}: {
  id: string;
  disabled: boolean;
  onSelect: (item: LibraryMatch) => void;
}) {
  const t = useT();
  const [value, setValue] = useState("");
  const query = useDebouncedValue(value.trim(), 300);
  const search = useQuery(searchLibraryQuery(query));
  const results = query.length >= 2 ? (search.data ?? []) : [];
  return (
    <div className="relative mt-2">
      <form id={`library-search-form-${id}`} onSubmit={(event) => event.preventDefault()}>
        <input
          type="text"
          name="library_search"
          value={value}
          onChange={(event) => setValue(event.target.value)}
          className="input input-bordered input-sm w-full"
          autoComplete="off"
          placeholder={t("Search library...")}
          aria-label={t("Search library...")}
        />
      </form>
      {results.length > 0 && (
        <ul className="menu menu-sm absolute z-10 w-full mt-1 flex-nowrap bg-base-100 border border-base-300 rounded-box shadow-lg max-h-48 overflow-y-auto">
          {results.map((item) => (
            <li key={item.id}>
              <button
                type="button"
                className="flex gap-3 items-center text-left"
                disabled={disabled}
                onClick={() => onSelect(item)}
              >
                {item.posterPath ? (
                  <img
                    src={posterUrl(item.posterPath, "w92")}
                    alt={item.title}
                    className="w-8 h-12 object-cover rounded flex-shrink-0"
                  />
                ) : (
                  <div className="w-8 h-12 bg-base-300 rounded flex items-center justify-center flex-shrink-0">
                    <HeroIcon name="film" className="w-4 h-4 text-base-content/30" />
                  </div>
                )}
                <div className="flex-1 min-w-0">
                  <div className="font-medium text-sm line-clamp-1">{item.title}</div>
                  <div className="flex gap-2 items-center mt-0.5">
                    {item.year && <span className="text-xs text-base-content/60">{item.year}</span>}
                    <span className="badge badge-xs badge-outline">
                      {item.type === "tv_show" ? t("TV") : t("Movie")}
                    </span>
                  </div>
                </div>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
