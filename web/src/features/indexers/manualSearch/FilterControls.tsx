import { type ReactNode, useEffect, useRef, useState } from "react";
import { useT } from "../../../i18n";
import { HeroIcon } from "../../library/HeroIcon";
import type { Translate } from "../presentation";
import {
  type FilterOptions,
  type ListFilter,
  type ManualFilters,
  NO_FILTERS,
  QUALITY_OPTIONS,
  type SortBy,
} from "./filters";

function sortOptions(t: Translate): [SortBy, string][] {
  return [
    ["quality", t("Best Score")],
    ["seeders", t("Most Seeds")],
    ["size", t("Largest")],
    ["date", t("Newest")],
  ];
}

const qualityLabel = (quality: string) => (quality === "2160p" ? "4K" : quality);

type Chip = { dimension: keyof ManualFilters; label: string; title?: string };

/** One chip per filter in use. */
function chips(t: Translate, filters: ManualFilters): Chip[] {
  const found: Chip[] = [];
  if (filters.quality.length > 0) {
    found.push({ dimension: "quality", label: filters.quality.map(qualityLabel).join(", ") });
  }
  if (filters.indexer.length > 0) {
    // Indexer names are long, so the chip names two and counts the rest.
    const shown = filters.indexer.slice(0, 2).join(", ");
    const rest = filters.indexer.length - 2;
    found.push({
      dimension: "indexer",
      label:
        rest > 0
          ? t.nt("%{indexers} +%{count} more", "%{indexers} +%{count} more", rest, {
              indexers: shown,
            })
          : shown,
      title: filters.indexer.join(", "),
    });
  }
  if (filters.source.length > 0) {
    found.push({ dimension: "source", label: filters.source.join(", ") });
  }
  if (filters.codec.length > 0) {
    found.push({ dimension: "codec", label: filters.codec.join(", ") });
  }
  if (filters.minSeeders > 0) {
    found.push({
      dimension: "minSeeders",
      label: t.nt("≥ %{count} seed", "≥ %{count} seeds", filters.minSeeders),
    });
  }
  return found;
}

/** `sort_menu/1`: the sort control below `lg`, where the column headers are hidden. */
export function SortMenu({ sortBy, onSort }: { sortBy: SortBy; onSort: (value: SortBy) => void }) {
  const t = useT();
  const options = sortOptions(t);
  return (
    <div id="manual-search-sort" className="dropdown dropdown-end lg:hidden">
      {/* biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
      <div tabIndex={0} role="button" className="btn btn-ghost btn-sm gap-1" aria-label={t("Sort")}>
        <HeroIcon name="arrows-up-down" className="h-4 w-4" />
        <span className="hidden sm:inline">{options.find(([value]) => value === sortBy)?.[1]}</span>
      </div>
      <ul
        // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
        tabIndex={0}
        className="dropdown-content menu menu-sm z-40 w-44 rounded-box bg-base-100 p-2 shadow-lg"
      >
        {options.map(([value, label]) => (
          <li key={value}>
            <button
              type="button"
              className={sortBy === value ? "menu-active" : undefined}
              onClick={(event) => {
                onSort(value);
                // The menu stays open while it holds focus.
                event.currentTarget.blur();
              }}
            >
              {label}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * The Filters button with the active chips, and the panel it slides in over the
 * results (`chip_bar/1`, `filter_drawer/1` and `filter_panel/1`). `children` is
 * the scrolling results pane.
 */
export function FilterDrawer({
  visible,
  filters,
  options,
  resultCount,
  closeAfterGrab,
  onChange,
  onCloseAfterGrab,
  children,
}: {
  visible: boolean;
  filters: ManualFilters;
  options: FilterOptions;
  resultCount: number;
  closeAfterGrab: boolean;
  onChange: (filters: ManualFilters) => void;
  onCloseAfterGrab: (next: boolean) => void;
  children: ReactNode;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const reset = useRef<HTMLButtonElement>(null);
  const active = chips(t, filters);

  // The panel comes after every result in the DOM, so focus moves into it.
  useEffect(() => {
    if (open) {
      reset.current?.focus();
    }
  }, [open]);

  const close = () => {
    setOpen(false);
    button.current?.focus();
  };
  const clear = (dimension: keyof ManualFilters) =>
    onChange({ ...filters, [dimension]: NO_FILTERS[dimension] });
  const toggle = (filter: ListFilter, value: string, checked: boolean) =>
    onChange({
      ...filters,
      [filter]: checked
        ? [...filters[filter], value]
        : filters[filter].filter((selected) => selected !== value),
    });

  const choices = (
    legend: string,
    filter: ListFilter,
    values: string[],
    label = (value: string) => value,
  ) =>
    values.length > 0 && (
      <fieldset className="fieldset">
        <legend className="fieldset-legend">{legend}</legend>
        <div className="filter flex-wrap gap-1">
          {values.map((value) => (
            <input
              key={value}
              type="checkbox"
              className="btn btn-sm"
              name={`${filter}[]`}
              value={value}
              aria-label={label(value)}
              checked={filters[filter].includes(value)}
              onChange={(event) => toggle(filter, value, event.target.checked)}
            />
          ))}
        </div>
      </fieldset>
    );

  return (
    <>
      {visible && (
        <div
          id="manual-search-chip-bar"
          className="flex shrink-0 items-center gap-2 overflow-x-auto border-b border-base-300 bg-base-200/50 px-3 py-2"
        >
          <button
            ref={button}
            type="button"
            id="manual-search-filters-button"
            className="btn btn-sm btn-primary shrink-0"
            aria-controls="manual-search-filter-sheet"
            aria-expanded={open}
            onClick={() => setOpen(true)}
          >
            <HeroIcon name="adjustments-horizontal" className="h-4 w-4" />
            {t("Filters")}
            {active.length > 0 && <span className="badge badge-sm">{active.length}</span>}
          </button>
          {active.length > 0 && (
            <div className="flex items-center gap-2">
              {active.map(({ dimension, label, title }) => (
                <span
                  key={dimension}
                  id={`manual-search-chip-${dimension}`}
                  className="badge badge-soft badge-primary shrink-0 gap-1 whitespace-nowrap"
                  title={title}
                >
                  {label}
                  <button
                    type="button"
                    className="btn btn-ghost btn-circle btn-xs -me-1 size-4 opacity-70 hover:opacity-100"
                    aria-label={t("Remove filter: %{filter}", { filter: title ?? label })}
                    onClick={() => clear(dimension)}
                  >
                    <HeroIcon name="x-mark" className="h-3 w-3" />
                  </button>
                </span>
              ))}
            </div>
          )}
        </div>
      )}
      <div
        id="manual-search-drawer"
        className="drawer drawer-end relative min-h-0 flex-1 grid-rows-[minmax(0,1fr)]"
      >
        {visible && (
          <input
            id="manual-search-filter-toggle"
            type="checkbox"
            className="drawer-toggle peer"
            tabIndex={-1}
            checked={open}
            onChange={(event) => (event.target.checked ? setOpen(true) : close())}
            aria-label={t("Show filters")}
          />
        )}
        {/* On a phone the panel covers nearly the whole dialog, so the results leave the tab order
            once it has slid in; from `sm` they stay visible behind the overlay, inert.
            `col-start-1`: daisyUI's `drawer-end` puts the content in the first column only next to
            a `drawer-toggle`, which is absent until there is something to filter. */}
        <div className="drawer-content col-start-1 flex min-h-0 flex-col max-sm:transition-[visibility] max-sm:duration-300 max-sm:peer-checked:invisible">
          <div
            id="manual-search-results-pane"
            className="min-h-0 flex-1 overflow-y-auto"
            inert={visible && open}
          >
            {children}
          </div>
        </div>
        {visible && (
          <div className="drawer-side absolute! inset-0! z-30 col-start-1! h-full! peer-checked:[transition:opacity_.2s_ease-out_.1s,visibility_0s]">
            <label
              htmlFor="manual-search-filter-toggle"
              className="drawer-overlay"
              aria-label={t("Close filters")}
            />
            <aside
              id="manual-search-filter-sheet"
              aria-label={t("Filters")}
              className="flex h-full w-80 max-w-[85%] flex-col bg-base-100 shadow-2xl"
            >
              <div className="flex shrink-0 items-center justify-between gap-2 px-4 pt-3 pb-1">
                <h4 className="font-semibold">{t("Filters")}</h4>
                <div className="flex items-center gap-1">
                  <button
                    ref={reset}
                    type="button"
                    id="manual-search-clear-filters"
                    className="btn btn-ghost btn-xs"
                    onClick={() => onChange(NO_FILTERS)}
                  >
                    {t("Reset")}
                  </button>
                  <button
                    type="button"
                    id="manual-search-filter-close"
                    className="btn btn-ghost btn-sm btn-square"
                    aria-label={t("Close filters")}
                    onClick={close}
                  >
                    <HeroIcon name="x-mark" className="h-4 w-4" />
                  </button>
                </div>
              </div>
              <form
                id="manual-search-filter-form"
                className="min-h-0 flex-1 overflow-y-auto px-4 pb-3"
                onSubmit={(event) => event.preventDefault()}
              >
                {choices(t("Quality"), "quality", QUALITY_OPTIONS, qualityLabel)}
                {options.indexers.length > 0 && (
                  <fieldset className="fieldset min-w-0">
                    <legend className="fieldset-legend">{t("Indexer")}</legend>
                    <ul className="menu menu-sm w-full min-w-0 p-0">
                      {options.indexers.map(({ name, count }) => (
                        <li key={name} className="w-full min-w-0">
                          <label className="flex w-full min-w-0 items-center gap-2">
                            <input
                              type="checkbox"
                              className="checkbox checkbox-sm checkbox-primary"
                              name="indexer[]"
                              value={name}
                              checked={filters.indexer.includes(name)}
                              onChange={(event) => toggle("indexer", name, event.target.checked)}
                            />
                            <span className="min-w-0 flex-1 wrap-anywhere">{name}</span>
                            <span className="text-xs text-base-content/60">{count}</span>
                          </label>
                        </li>
                      ))}
                    </ul>
                  </fieldset>
                )}
                {choices(t("Source"), "source", options.sources)}
                {choices(t("Codec"), "codec", options.codecs)}
                <fieldset className="fieldset">
                  <legend className="fieldset-legend">
                    {t("Minimum seeders: %{count}", { count: filters.minSeeders })}
                  </legend>
                  <input
                    type="range"
                    name="min_seeders"
                    min={0}
                    max={50}
                    step={1}
                    value={filters.minSeeders}
                    className="range range-primary"
                    aria-label={t("Minimum seeders: %{count}", { count: filters.minSeeders })}
                    onChange={(event) =>
                      onChange({ ...filters, minSeeders: Number(event.target.value) })
                    }
                  />
                </fieldset>
              </form>
              <label
                className="label shrink-0 cursor-pointer justify-between gap-2 border-t border-base-300 px-4 py-2"
                id="close-after-grab-toggle"
                title={t("Close this dialog as soon as a release is grabbed")}
              >
                <span className="text-sm">{t("Close after grabbing")}</span>
                <input
                  type="checkbox"
                  className="toggle toggle-sm toggle-primary"
                  checked={closeAfterGrab}
                  onChange={(event) => onCloseAfterGrab(event.target.checked)}
                />
              </label>
              <div className="shrink-0 border-t border-base-300 p-3">
                <button
                  type="button"
                  id="manual-search-show-results"
                  className="btn btn-primary btn-block"
                  onClick={close}
                >
                  {t.nt("Show %{count} result", "Show %{count} results", resultCount)}
                </button>
              </div>
            </aside>
          </div>
        )}
      </div>
    </>
  );
}
