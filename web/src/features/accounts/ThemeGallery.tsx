import type { CustomTheme } from "../../app/theme";
import { useT } from "../../i18n";
import { HeroIcon } from "./kit";

export type ThemeOption = readonly [id: string, label: string];

/** Names as Elixir's `Mydia.Accounts.Themes.builtin/0`; slots from `app/theme.ts`. */
const LIGHT_THEMES: ThemeOption[] = [
  ["mydia-light", "Mydia Light"],
  ["nord", "Nord"],
  ["emerald", "Emerald"],
  ["zinc-light", "Zinc Light"],
];
const DARK_THEMES: ThemeOption[] = [
  ["mydia-dark", "Mydia Dark"],
  ["mydia-oled", "Mydia OLED"],
  ["dim", "Dim"],
  ["dracula", "Dracula"],
  ["night", "Night"],
  ["sunset", "Sunset"],
  ["frappe", "Catppuccin Frappé"],
  ["macchiato", "Catppuccin Macchiato"],
  ["mocha", "Catppuccin Mocha"],
  ["zinc-dark", "Zinc Dark"],
];

/** The built-in themes of a scheme, then the ones an admin imported. */
export function themesOf(scheme: "light" | "dark", custom: CustomTheme[]): ThemeOption[] {
  return [
    ...(scheme === "light" ? LIGHT_THEMES : DARK_THEMES),
    ...custom.filter((c) => c.scheme === scheme).map((c) => [c.id, c.label] as const),
  ];
}

/** The stored theme, or `fallback` when an admin has deleted it, as it is on screen. */
export function chosenTheme(
  value: unknown,
  themes: readonly ThemeOption[],
  fallback: string,
): string {
  return themes.some(([id]) => id === value) ? (value as string) : fallback;
}

/** The theme cards of one slot: a radio group whose cards preview their own theme. */
export function ThemeGallery({
  id,
  title,
  slot,
  themes,
  selected,
  inUse,
  onPick,
}: {
  id: string;
  title: string;
  slot: "light" | "dark";
  themes: readonly ThemeOption[];
  selected: string;
  inUse: boolean;
  onPick: (id: string) => void;
}) {
  const t = useT();
  return (
    <fieldset id={id} className="mt-6">
      <legend className="mb-3 flex items-center gap-2 text-sm font-medium">
        {title}
        {inUse && (
          <span data-role="in-use" className="badge badge-primary badge-sm">
            {t("In use")}
          </span>
        )}
      </legend>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
        {themes.map(([themeId, label]) => (
          <label key={themeId} id={`${id}-${themeId}`} className="group cursor-pointer">
            <input
              type="radio"
              name={`${slot}_theme`}
              value={themeId}
              checked={themeId === selected}
              onChange={() => onPick(themeId)}
              className="peer sr-only"
            />
            <div className="rounded-box ring-offset-2 ring-offset-base-100 transition duration-150 group-hover:-translate-y-0.5 peer-checked:ring-2 peer-checked:ring-primary peer-focus-visible:ring-2 peer-focus-visible:ring-base-content/40">
              <div
                data-theme={themeId}
                className="rounded-box border border-base-300 bg-base-200 p-2 text-base-content"
              >
                <div className="flex gap-2">
                  <div className="aspect-[2/3] w-8 shrink-0 rounded bg-base-300" />
                  <div className="flex-1 space-y-1.5">
                    <div className="h-2 w-3/4 rounded bg-base-content/70" />
                    <div className="h-2 w-1/2 rounded bg-base-content/30" />
                    <div className="flex gap-1 pt-0.5">
                      <span className="h-2 w-3 rounded-full bg-info" />
                      <span className="h-2 w-3 rounded-full bg-success" />
                      <span className="h-2 w-3 rounded-full bg-warning" />
                      <span className="h-2 w-3 rounded-full bg-error" />
                    </div>
                    <div className="h-3 w-10 rounded bg-primary" />
                  </div>
                </div>
              </div>
            </div>
            <span className="mt-2 flex items-center gap-1 text-sm">
              {themeId === selected && (
                <HeroIcon name="check-circle-mini" className="size-4 text-primary" />
              )}
              {label}
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}
