import { useT } from "../i18n";

/** `AudioLanguageComponents.audio_badge/1`: the audio a release carries, `EN+JA` or `JA (assumed)`. */
export function AudioBadge({
  languages,
  assumed = false,
  rank = null,
}: {
  languages: string[];
  assumed?: boolean;
  rank?: number | null;
}) {
  const t = useT();
  if (languages.length === 0) {
    return null;
  }
  const label = languages.map((l) => l.toUpperCase()).join("+");
  const names = languages.map((l) => languageName(l)).join(", ");
  const title = assumed
    ? rank !== null
      ? t(
          "Audio: %{names}, assumed because the release title names no audio language, preference rank %{rank}",
          { names, rank },
        )
      : t("Audio: %{names}, assumed because the release title names no audio language", { names })
    : rank !== null
      ? t("Audio: %{names}, preference rank %{rank}", { names, rank })
      : t("Audio: %{names}", { names });
  return (
    <span
      className={`badge badge-sm whitespace-nowrap font-mono ${assumed ? "badge-ghost" : "badge-outline"}`}
      title={title}
    >
      {assumed ? t("%{languages} (assumed)", { languages: label }) : label}
    </span>
  );
}

function languageName(code: string): string {
  try {
    return new Intl.DisplayNames(["en"], { type: "language" }).of(code) ?? code;
  } catch {
    return code;
  }
}
