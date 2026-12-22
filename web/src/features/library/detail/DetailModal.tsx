import { type ReactNode, useId } from "react";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";

/** `CoreComponents.modal/1`: a titled box whose content scrolls between its title and its actions. */
export function DetailModal({
  id,
  title,
  onClose,
  actions,
  children,
}: {
  id: string;
  title: string;
  onClose: () => void;
  actions: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const heading = useId();
  return (
    <div
      id={id}
      className="modal modal-open px-3 pt-3 pb-3 sm:px-4"
      role="dialog"
      aria-modal="true"
      aria-labelledby={heading}
    >
      <div className="modal-box relative flex max-h-[calc(100dvh-1.5rem)] w-full flex-col overflow-hidden p-4 sm:max-h-[calc(100dvh-3rem)] sm:p-6">
        <h3 id={heading} className="mb-3 shrink-0 pr-10 text-lg font-bold">
          {title}
        </h3>
        <div className="-mx-1 min-h-0 flex-1 overflow-y-auto px-1 py-2">{children}</div>
        <div className="modal-action mt-4 shrink-0 border-t border-base-300 pt-3">{actions}</div>
        <button
          type="button"
          className="btn btn-circle btn-ghost btn-sm absolute top-2 right-2"
          aria-label={t("Close")}
          onClick={onClose}
        >
          <HeroIcon name="x-mark" className="h-5 w-5" />
        </button>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
