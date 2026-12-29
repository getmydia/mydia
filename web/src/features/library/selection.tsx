import type { MouseEvent, ReactNode } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "./HeroIcon";

/**
 * `SelectionComponents.start_selection_button/1`: the round check that appears while a card or
 * row (its `group` ancestor) is hovered, or the button itself has keyboard focus. It starts
 * selecting with that item, so nobody has to scroll back up to the Select button. Tailwind emits
 * `hover` variants inside `@media (hover: hover)`, so on a touch screen it never shows and a tap
 * on the poster still opens the title.
 */
export function StartSelectionButton({
  title,
  size = "sm",
  className = "",
  onClick,
}: {
  title: string;
  size?: "sm" | "xs";
  className?: string;
  onClick: () => void;
}) {
  const t = useT();
  return (
    <button
      type="button"
      aria-label={t("Select %{title}", { title })}
      title={t.pt("selection", "Select")}
      className={`btn btn-circle ${size === "sm" ? "btn-sm" : "btn-xs"} pointer-events-none border-2 border-base-300 bg-base-100/90 opacity-0 shadow-lg transition-opacity duration-150 hover:border-primary hover:text-primary focus-visible:opacity-100 group-hover:pointer-events-auto group-hover:opacity-100 ${className}`}
      onClick={onClick}
    >
      <HeroIcon name="check" className={size === "sm" ? "h-4 w-4" : "h-3 w-3"} />
    </button>
  );
}

/**
 * A card's or row's checkbox while selecting: Elixir's `selection-indicator`, a daisyUI swap
 * between two icons. The checkbox itself lies over them, transparent, so it takes the clicks.
 */
export function SelectionCheckbox({
  title,
  variant,
  checked,
  onChange,
  className = "",
}: {
  title: string;
  variant: "card" | "row";
  checked: boolean;
  onChange: () => void;
  className?: string;
}) {
  const t = useT();
  const card = variant === "card";
  return (
    <span
      className={`swap rounded-full outline-offset-2 outline-primary has-focus-visible:outline-2 ${card ? "swap-flip" : ""} ${className}`}
    >
      <input
        type="checkbox"
        className="absolute inset-0 z-10 h-full w-full cursor-pointer"
        checked={checked}
        onChange={onChange}
        aria-label={t("Select %{title}", { title })}
      />
      <span
        className={`swap-on ${card ? "btn btn-circle btn-primary btn-sm shadow-lg" : "text-primary"}`}
      >
        <HeroIcon
          name={card ? "check" : "check-circle-solid"}
          className={card ? "h-4 w-4" : "h-6 w-6"}
        />
      </span>
      <span
        className={`swap-off ${card ? "btn btn-circle btn-sm border-2 border-base-300 bg-base-100/90 shadow-lg" : "text-base-content/30"}`}
      >
        <HeroIcon
          name={card ? "plus" : "check-circle"}
          className={card ? "h-4 w-4 opacity-40" : "h-6 w-6"}
        />
      </span>
    </span>
  );
}

/** While selecting, a click anywhere on a card or row toggles it; its own controls handle theirs. */
export function selectOnClick(selecting: boolean, onToggle: () => void) {
  return selecting
    ? (e: MouseEvent<HTMLElement>) => {
        if (!(e.target as Element).closest("a, button, input")) {
          onToggle();
        }
      }
    : undefined;
}

function ToolbarButton({
  id,
  icon,
  label,
  disabled,
  onClick,
}: {
  id?: string;
  icon: string;
  label: string;
  disabled: boolean;
  onClick: () => void;
}) {
  return (
    <div className="tooltip tooltip-top" data-tip={label}>
      <button
        id={id}
        type="button"
        className="btn btn-square btn-ghost btn-sm"
        aria-label={label}
        disabled={disabled}
        onClick={onClick}
      >
        <HeroIcon name={icon} className="h-4 w-4" />
      </button>
    </div>
  );
}

type Action = { run: () => void; busy?: boolean };

type SelectionBarProps = {
  count: number;
  total: number;
  selectingAll: boolean;
  onSelectAll: () => void;
  onClear: () => void;
  onDone: () => void;
};

/**
 * The floating toolbar of selection mode (`index.html.heex`'s `#selection-toolbar`): the count,
 * the page's own actions (`children`) and Done.
 */
export function SelectionBar({
  count,
  total,
  selectingAll,
  onSelectAll,
  onClear,
  onDone,
  children,
}: SelectionBarProps & { children: ReactNode }) {
  const t = useT();
  const none = count === 0;
  const allSelected = total > 0 && count === total;
  return (
    <div
      id="selection-toolbar"
      // Below lg the mobile dock takes the bottom edge, so sit above it.
      className="fixed bottom-[calc(6rem+env(safe-area-inset-bottom,0px))] left-1/2 z-50 -translate-x-1/2 lg:bottom-6"
    >
      <div className="rounded-box border border-base-300 bg-base-100 px-2 py-2 shadow-2xl">
        {/* Two rows below sm, one from sm up. */}
        <div className="flex flex-col items-stretch gap-1 sm:flex-row sm:items-center">
          <div className="flex items-center justify-center gap-1 sm:contents">
            <label
              className="flex cursor-pointer items-center gap-2 rounded-lg px-3 py-1.5 transition-colors hover:bg-base-200"
              title={allSelected ? t("Deselect all") : t("Select all")}
            >
              <input
                type="checkbox"
                className="checkbox checkbox-primary checkbox-sm"
                checked={allSelected}
                onChange={allSelected ? onClear : onSelectAll}
              />
              {none ? (
                <span className="text-sm">{t("Select All")}</span>
              ) : (
                <>
                  <span className="font-medium tabular-nums">{count}</span>
                  <span className="hidden text-sm text-base-content/60 sm:inline">
                    {t.pt("selection count", "selected")}
                  </span>
                </>
              )}
            </label>
            {!none && !allSelected && (
              <button
                type="button"
                className="btn btn-ghost btn-sm whitespace-nowrap"
                disabled={selectingAll}
                onClick={onSelectAll}
              >
                {t("Select all %{count}", { count: total })}
              </button>
            )}
          </div>
          <div className="mx-1 hidden h-6 w-px bg-base-300 sm:block" />
          <div className="flex items-center justify-center gap-1 sm:contents">
            <div className="flex items-center">{children}</div>
            <div className="mx-1 h-6 w-px bg-base-300" />
            <button
              type="button"
              className="btn btn-primary btn-sm"
              title={t("Done (Esc)")}
              onClick={onDone}
            >
              {t("Done")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

/** The listing's selection toolbar, with every bulk action on library items. */
export function SelectionToolbar({
  autoSearch,
  monitor,
  unmonitor,
  edit,
  addToCollection,
  refresh,
  reclassify,
  move,
  remove,
  ...bar
}: SelectionBarProps &
  Record<
    | "autoSearch"
    | "monitor"
    | "unmonitor"
    | "edit"
    | "addToCollection"
    | "refresh"
    | "reclassify"
    | "move"
    | "remove",
    Action
  >) {
  const t = useT();
  const none = bar.count === 0;
  const off = (action: Action) => none || !!action.busy;
  const menuItem = (icon: string, label: string, action: Action, className = "") => (
    <li>
      <button
        type="button"
        className={`gap-2 ${className}`}
        disabled={off(action)}
        onClick={(e) => {
          // A daisyUI focus dropdown stays open while something inside it has focus.
          e.currentTarget.blur();
          action.run();
        }}
      >
        <HeroIcon name={icon} className="h-4 w-4" /> {label}
      </button>
    </li>
  );
  return (
    <SelectionBar {...bar}>
      <ToolbarButton
        id="batch-auto-search-btn"
        icon="magnifying-glass"
        label={t("Auto Search")}
        disabled={off(autoSearch)}
        onClick={autoSearch.run}
      />
      <ToolbarButton
        icon="bookmark"
        label={t.pt("monitoring", "Monitor")}
        disabled={off(monitor)}
        onClick={monitor.run}
      />
      <ToolbarButton
        icon="bookmark-slash"
        label={t.pt("monitoring", "Unmonitor")}
        disabled={off(unmonitor)}
        onClick={unmonitor.run}
      />
      <ToolbarButton
        icon="pencil-square"
        label={t("Edit")}
        disabled={off(edit)}
        onClick={edit.run}
      />
      <ToolbarButton
        icon="folder-plus"
        label={t("Add to Collection")}
        disabled={off(addToCollection)}
        onClick={addToCollection.run}
      />
      <div className={`dropdown dropdown-end dropdown-top ${none ? "pointer-events-none" : ""}`}>
        {/* biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
        <div
          tabIndex={none ? -1 : 0}
          role="button"
          aria-label={t("More actions")}
          aria-disabled={none}
          className={`btn btn-square btn-ghost btn-sm ${none ? "btn-disabled" : ""}`}
        >
          <HeroIcon name="ellipsis-horizontal" className="h-4 w-4" />
        </div>
        <ul className="menu dropdown-content z-[1] mb-2 w-48 rounded-box border border-base-300 bg-base-100 p-2 shadow-lg">
          {menuItem("arrow-path", t("Refresh metadata"), refresh)}
          {menuItem("tag", t("Re-classify"), reclassify)}
          {menuItem("arrows-right-left", t("Move to library"), move)}
          {menuItem("trash", t("Delete"), remove, "text-error")}
        </ul>
      </div>
    </SelectionBar>
  );
}
