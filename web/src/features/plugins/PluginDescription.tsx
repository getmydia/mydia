import { useState } from "react";
import { useT } from "../../i18n";

const DESCRIPTION_TOGGLE_CHARS = 120;

/** `Components.plugin_description/1`: clamped to two lines with a More/Less toggle. */
export function PluginDescription({ id, text }: { id: string; text: string | null | undefined }) {
  const t = useT();
  const [expanded, setExpanded] = useState(false);
  if (!text) {
    return null;
  }
  const toggle = text.length > DESCRIPTION_TOGGLE_CHARS;
  return (
    <div id={id} className="text-sm text-base-content/70">
      <p id={`${id}-text`} className={`whitespace-pre-line ${expanded ? "" : "line-clamp-2"}`}>
        {text}
      </p>
      {toggle && (
        <button
          id={`${id}-toggle`}
          type="button"
          className="link link-hover text-xs"
          onClick={() => setExpanded((value) => !value)}
        >
          {expanded ? t("Less") : t("More")}
        </button>
      )}
    </div>
  );
}

export function EmptyCatalogMessage({ sourceCount }: { sourceCount: number }) {
  const t = useT();
  if (sourceCount > 1) {
    return (
      <>
        {t.nt(
          "The plugin store has no plugins yet (checked %{count} source).",
          "The plugin store has no plugins yet (checked %{count} sources).",
          sourceCount,
        )}
      </>
    );
  }
  return <>{t("The plugin store has no plugins yet.")}</>;
}
