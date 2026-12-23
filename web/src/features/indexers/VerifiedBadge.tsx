import { useId } from "react";
import { formatDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import type { CardigannEngineKind, IndexerCardigannDefinition } from "./api";
import { HeroIcon } from "./heroicon";
import { engineName } from "./presentation";

/**
 * Whether the search results of a library tracker matched Prowlarr's on `engine`,
 * the one that serves searches. A tracker verified only on the other engine names
 * that one, without a colour. Nothing is shown for a tracker verified on neither,
 * which does not mean that it is broken.
 *
 * On a phone the explanation is centred on the row, which has to be `relative`:
 * centred on the badge it would leave the screen.
 */
export function VerifiedBadge({
  definition,
  engine,
  verifiedOn,
}: {
  definition: IndexerCardigannDefinition;
  engine: CardigannEngineKind;
  verifiedOn: string | null;
}) {
  const t = useT();
  const id = useId();
  const [other] = definition.verified_engines;
  if (!other || !verifiedOn) {
    return null;
  }
  // A day without a time: in the user's own zone it could be the day before.
  const date = formatDisplay(verifiedOn, "date", { timeZone: "UTC", clock: "h24" });
  const verified = definition.verified_engines.includes(engine);
  const tip = verified
    ? t("Search results matched Prowlarr's on the %{engine} engine (checked %{date}).", {
        engine: engineName(t, engine),
        date,
      })
    : t(
        "Search results matched Prowlarr's only on the %{engine} engine (checked %{date}). Change it under How library indexers run.",
        { engine: engineName(t, other), date },
      );
  return (
    <span
      className="tooltip inline-flex max-sm:static max-sm:before:max-w-full max-sm:after:hidden"
      data-tip={tip}
    >
      {/* A button, so that a keyboard and a tap reach the explanation too. */}
      <button
        type="button"
        aria-describedby={id}
        className={`badge badge-xs gap-1 cursor-help ${verified ? "badge-soft badge-success" : "badge-ghost font-normal text-base-content/70"}`}
      >
        {verified && <HeroIcon name="hero-check" className="w-3 h-3" />}
        {verified ? t("Verified") : t("Verified on %{engine}", { engine: engineName(t, other) })}
      </button>
      <span id={id} hidden>
        {tip}
      </span>
    </span>
  );
}
