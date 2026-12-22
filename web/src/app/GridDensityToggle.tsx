import { useState } from "react";
import { useT } from "../i18n";
import { type GridDensity, readGridDensity, writeGridDensity } from "./gridDensity";

const LEVELS: { value: GridDensity; path: string; phoneHidden?: boolean }[] = [
  {
    value: "comfortable",
    path: "M5.25 7.5A2.25 2.25 0 0 1 7.5 5.25h9a2.25 2.25 0 0 1 2.25 2.25v9a2.25 2.25 0 0 1-2.25 2.25h-9A2.25 2.25 0 0 1 5.25 16.5v-9Z",
  },
  {
    value: "compact",
    path: "M9 4.5v15m6-15v15m-10.875 0h15.75c.621 0 1.125-.504 1.125-1.125V5.625c0-.621-.504-1.125-1.125-1.125H4.125C3.504 4.5 3 5.004 3 5.625v12.75c0 .621.504 1.125 1.125 1.125Z",
  },
  {
    value: "dense",
    phoneHidden: true,
    path: "M3.75 6A2.25 2.25 0 0 1 6 3.75h2.25A2.25 2.25 0 0 1 10.5 6v2.25a2.25 2.25 0 0 1-2.25 2.25H6a2.25 2.25 0 0 1-2.25-2.25V6ZM3.75 15.75A2.25 2.25 0 0 1 6 13.5h2.25a2.25 2.25 0 0 1 2.25 2.25V18a2.25 2.25 0 0 1-2.25 2.25H6A2.25 2.25 0 0 1 3.75 18v-2.25ZM13.5 6a2.25 2.25 0 0 1 2.25-2.25H18A2.25 2.25 0 0 1 20.25 6v2.25A2.25 2.25 0 0 1 18 10.5h-2.25a2.25 2.25 0 0 1-2.25-2.25V6ZM13.5 15.75a2.25 2.25 0 0 1 2.25-2.25H18a2.25 2.25 0 0 1 2.25 2.25V18A2.25 2.25 0 0 1 18 20.25h-2.25A2.25 2.25 0 0 1 13.5 18v-2.25Z",
  },
];

export function gridDensityLabel(t: ReturnType<typeof useT>, value: GridDensity): string {
  switch (value) {
    case "comfortable":
      return t("Comfortable");
    case "compact":
      return t("Compact");
    case "dense":
      return t("Dense");
  }
}

/** Remembers the per-browser choice, as Elixir's grid-density cookie does. */
export function useGridDensity(): [GridDensity, (density: GridDensity) => void] {
  const [density, setDensity] = useState<GridDensity>(readGridDensity);
  const update = (next: GridDensity) => {
    writeGridDensity(next);
    setDensity(next);
  };
  return [density, update];
}

/** `grid_density_toggle/1`: icon-only segmented control. */
export function GridDensityToggle({
  density,
  onChange,
}: {
  density: GridDensity;
  onChange: (density: GridDensity) => void;
}) {
  const t = useT();
  return (
    <div role="radiogroup" aria-label={t("Grid density")} className="join">
      {LEVELS.map((level) => {
        const label = gridDensityLabel(t, level.value);
        return (
          <label
            key={level.value}
            className={`btn btn-sm join-item ${density === level.value ? "btn-active" : "btn-ghost"} ${
              level.phoneHidden ? "max-sm:hidden" : ""
            }`}
            title={label}
          >
            <input
              type="radio"
              name="grid-density"
              className="sr-only"
              aria-label={label}
              checked={density === level.value}
              onChange={() => onChange(level.value)}
            />
            <svg
              viewBox="0 0 24 24"
              className="h-4 w-4"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              aria-hidden="true"
            >
              <path strokeLinecap="round" strokeLinejoin="round" d={level.path} />
            </svg>
          </label>
        );
      })}
    </div>
  );
}
