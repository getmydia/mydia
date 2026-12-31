import { HeroIcon } from "./heroIcons";

export type SegmentOption<V extends string> = {
  value: V;
  label: string;
  id?: string;
  icon?: string;
  /** Shown as a badge after the label, when above 0. */
  count?: number;
  /** What the count means. */
  title?: string;
  className?: string;
};

/** `MydiaWeb.SegmentedControl.segmented_control/1`: a daisyUI `join` where exactly one option is selected. */
export function SegmentedControl<V extends string>({
  id,
  value,
  label,
  size = "sm",
  options,
  onSelect,
  className,
}: {
  id?: string;
  value: V;
  label: string;
  size?: "sm" | "md";
  options: readonly SegmentOption<V>[];
  onSelect: (value: V) => void;
  className?: string;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div
      className={["join", className].filter(Boolean).join(" ")}
      id={id}
      role="group"
      aria-label={label}
    >
      {options.map((option) => {
        const selected = option.value === value;
        return (
          <button
            key={option.value}
            id={option.id}
            type="button"
            className={[
              "btn join-item",
              size === "sm" && "btn-sm",
              "gap-1.5",
              selected && "btn-primary",
              !selected && "border-base-content/20 dark:hover:bg-base-300",
              option.className,
            ]
              .filter(Boolean)
              .join(" ")}
            aria-pressed={selected ? "true" : "false"}
            onClick={() => onSelect(option.value)}
          >
            {option.icon && <HeroIcon name={option.icon} className="w-4 h-4" />}
            {option.label}
            {option.count != null && option.count > 0 && (
              <span className="badge badge-sm tabular-nums" title={option.title}>
                {option.count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
