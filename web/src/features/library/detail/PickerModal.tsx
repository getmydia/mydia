import { type ReactNode, useId } from "react";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";

/** The frame of the hero column's page-level pickers (`PickerModals`). */
export function PickerModal({
  id,
  title,
  closeLabel,
  onClose,
  children,
}: {
  id: string;
  title: string;
  closeLabel?: string;
  onClose: () => void;
  children: ReactNode;
}) {
  const t = useT();
  const heading = useId();
  return (
    <div
      id={id}
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={heading}
    >
      <div className="modal-box max-w-sm">
        <h3 id={heading} className="mb-2 text-lg font-bold">
          {title}
        </h3>
        {children}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {closeLabel ?? t("Cancel")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

/** One choice of a picker's menu; the active one carries a check. */
export function PickerOption({
  id,
  active,
  disabled,
  onSelect,
  children,
}: {
  id?: string;
  active: boolean;
  disabled?: boolean;
  onSelect: () => void;
  children: ReactNode;
}) {
  return (
    <li>
      <button
        id={id}
        type="button"
        className={`justify-between ${active ? "active" : ""}`}
        aria-current={active || undefined}
        disabled={disabled}
        onClick={onSelect}
      >
        <span>{children}</span>
        {active && <HeroIcon name="check" className="h-4 w-4" />}
      </button>
    </li>
  );
}
