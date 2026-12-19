import type { ReactNode } from "react";
import { HeroIcon } from "./heroIcons";

export type Segment<V extends string> = {
  value: V;
  label: string;
  /** A Heroicon name; without one the segment shows only its label. */
  icon?: string;
  id?: string;
  /** Classes for the segment's outermost element (the tooltip wrapper when icon only). */
  className?: string;
};

/**
 * `MydiaWeb.SegmentedControl.segmented_control/1`: a `join` of buttons with
 * `aria-pressed`; icon-only segments carry their label as `aria-label` and a
 * tooltip wrapper.
 */
export function SegmentedControl<V extends string>({
  id,
  value,
  onChange,
  label,
  iconOnly = false,
  size = "sm",
  segments,
  className,
}: {
  id?: string;
  value: V;
  onChange: (value: V) => void;
  label: string;
  iconOnly?: boolean;
  size?: "sm" | "md";
  segments: Segment<V>[];
  className?: string;
}) {
  const button = (s: Segment<V>): ReactNode => {
    const selected = s.value === value;
    return (
      <button
        id={s.id}
        type="button"
        className={[
          "btn join-item",
          size === "sm" && "btn-sm",
          iconOnly && "btn-square",
          !iconOnly && "gap-1.5",
          selected ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300",
          !iconOnly && s.className,
        ]
          .filter(Boolean)
          .join(" ")}
        aria-label={iconOnly ? s.label : undefined}
        aria-pressed={selected}
        onClick={() => onChange(s.value)}
      >
        {s.icon && <HeroIcon name={s.icon} className="h-4 w-4" />}
        {!iconOnly && s.label}
      </button>
    );
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div
      id={id}
      role="group"
      aria-label={label}
      className={["join", className].filter(Boolean).join(" ")}
    >
      {segments.map((s) =>
        iconOnly ? (
          <div
            key={s.value}
            className={["tooltip tooltip-bottom", s.className].filter(Boolean).join(" ")}
            data-tip={s.label}
          >
            {button(s)}
          </div>
        ) : (
          <span key={s.value} className="contents">
            {button(s)}
          </span>
        ),
      )}
    </div>
  );
}
