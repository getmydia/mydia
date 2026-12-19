import type { ReactNode } from "react";
import { useT } from "../../i18n";
import { AdminSection, ConfigSourceBadge } from "../accounts/kit";
import { list, type Row, type Save, show } from "./controls";

/** `MydiaWeb.Languages.all/0`: the ISO 639-1 codes the UI offers, in menu order. */
const ALL: readonly (readonly [string, string])[] = [
  ["en", "English"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["zh", "Chinese"],
  ["hi", "Hindi"],
  ["ru", "Russian"],
  ["ar", "Arabic"],
  ["th", "Thai"],
  ["tr", "Turkish"],
  ["pl", "Polish"],
  ["nl", "Dutch"],
  ["sv", "Swedish"],
  ["da", "Danish"],
  ["no", "Norwegian"],
  ["fi", "Finnish"],
];
/** The languages that get a permanent chip; the rest sit behind "More languages". */
const COMMON = ["en", "es", "fr", "de", "it", "pt", "ja", "zh"];

/** `Mydia.Locale.available/0` native names, by code. */
const NATIVE_NAMES: Record<string, string> = {
  cnr: "Crnogorski",
  en: "English",
  es: "Español",
  pt_BR: "Português (Brasil)",
  sr: "Српски",
};

const nameOf = (code: string) => ALL.find(([c]) => c === code)?.[1] ?? code;

/** `LanguageSettings.language_options/1`: every offered language plus a current value outside them. */
function languageOptions(current: readonly string[]): (readonly [string, string])[] {
  const extra = current
    .filter((c) => c !== "" && c !== "original" && !ALL.some(([a]) => a === c))
    .map((c) => [c, c] as const);
  return [...ALL, ...extra];
}

function LanguageRow({
  id,
  label,
  settingKey,
  row,
  description,
  stacked,
  children,
}: {
  id: string;
  label: string;
  settingKey: string;
  row: Row;
  description: string;
  stacked?: boolean;
  children: ReactNode;
}) {
  return (
    <div id={id} className="p-3 sm:p-4">
      <div
        className={`flex ${stacked ? "flex-col gap-3" : "flex-col sm:flex-row sm:items-center gap-2 sm:gap-4"}`}
      >
        <div className="flex-1 min-w-0">
          <div className="font-medium flex items-center gap-2 flex-wrap">
            {label}
            <ConfigSourceBadge source={row.source} />
          </div>
          <div className="text-xs opacity-50 font-mono truncate">{settingKey}</div>
          <div className="text-xs opacity-60 mt-1">{description}</div>
        </div>
        <div className={stacked ? "" : "sm:ml-auto"}>{children}</div>
      </div>
    </div>
  );
}

function SubtitleChips({
  field,
  label,
  row,
  canBeEmpty,
  onSave,
}: {
  field: string;
  label: string;
  row: Row;
  canBeEmpty: boolean;
  onSave: (codes: string[]) => void;
}) {
  const t = useT();
  const selected = list(row);
  const locked = !row.editable;
  const chips = [
    ...COMMON.map((code) => [code, nameOf(code)] as const),
    ...selected.filter((c) => !COMMON.includes(c)).map((c) => [c, nameOf(c)] as const),
  ];
  const chipCodes = chips.map(([c]) => c);
  const more = ALL.filter(([c]) => !chipCodes.includes(c));
  // Chips submit in display order; keep the configured order for what stays and append what is new.
  const toggle = (code: string, on: boolean) => {
    const next = on ? [...selected, code] : selected.filter((c) => c !== code);
    onSave(next);
  };
  return (
    <div className="flex flex-wrap items-center gap-2 justify-start">
      {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
      <div className="filter" role="group" aria-label={label}>
        {chips.map(([code, name]) => (
          <input
            key={code}
            id={`language-${field}-${code}`}
            className="btn btn-sm"
            type="checkbox"
            name={`${field}[]`}
            value={code}
            aria-label={name}
            checked={selected.includes(code)}
            disabled={locked || (!canBeEmpty && selected.length === 1 && selected[0] === code)}
            onChange={(e) => toggle(code, e.target.checked)}
          />
        ))}
      </div>
      {more.length > 0 && (
        <select
          id={`language-${field}-add`}
          name={`${field}_add`}
          className="select select-sm select-bordered w-40"
          disabled={locked}
          value=""
          onChange={(e) => e.target.value !== "" && toggle(e.target.value, true)}
        >
          <option value="">{t("More languages")}</option>
          {more.map(([code, name]) => (
            <option key={code} value={code}>
              {name}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

/** `AdminSettingsLive.LanguageComponents.language_section/1`. */
export function LanguageSection({
  rows,
  onSave,
}: {
  rows: Record<string, Row | undefined>;
  onSave: Save;
}) {
  const t = useT();
  const downloadAudio = rows["downloads.audio_language"];
  const playbackAudio = rows["streaming.audio_language"];
  const defaultTrack = rows["streaming.prefer_default_audio_track"];
  const subtitles = rows["downloads.subtitle_language"];
  const playbackSubtitles = rows["streaming.subtitle_language"];
  const metadata = rows["metadata.language"];
  const ui = rows["ui.default_locale"];

  const downloadValue = show(downloadAudio?.value);
  const playback = list(playbackAudio).slice(0, 2);
  const [preferred, fallback] = [playback[0], playback[1]];
  const playbackOptions = [
    ["original", t("Original language")] as const,
    ...languageOptions(playback),
  ];
  const savePlayback = (next: { preferred?: string; fallback?: string }) => {
    const p = next.preferred ?? preferred ?? "";
    const f = next.fallback ?? fallback ?? "";
    if (p === "") {
      return;
    }
    onSave("streaming.audio_language", (f === "" || f === p ? [p] : [p, f]).join(","));
  };
  const hidden = list(playbackAudio).length - playback.length;

  return (
    <AdminSection id="language-settings" title={t("Language")} icon="language">
      <form id="language-settings-form" onSubmit={(e) => e.preventDefault()}>
        <div className="bg-base-200 rounded-box divide-y divide-base-300">
          {downloadAudio && (
            <LanguageRow
              id="language-row-download-audio"
              label={t("Download audio")}
              settingKey="downloads.audio_language"
              row={downloadAudio}
              description={t(
                "Search and upgrades prefer releases with this audio. Choosing a language prefers that dub and falls back to the original. Each show can override this.",
              )}
            >
              <select
                id="language-download-audio"
                name="download_audio_language"
                className="select select-sm select-bordered w-full sm:w-56"
                disabled={!downloadAudio.editable}
                value={downloadValue}
                onChange={(e) => onSave("downloads.audio_language", e.target.value)}
              >
                {downloadValue === "" && <option value="">{t("No preference")}</option>}
                <option value="original">{t("Original language")}</option>
                {languageOptions([downloadValue]).map(([code, name]) => (
                  <option key={code} value={code}>
                    {name}
                  </option>
                ))}
              </select>
            </LanguageRow>
          )}

          {playbackAudio && (
            <LanguageRow
              id="language-row-playback-audio"
              label={t("Playback audio")}
              settingKey="streaming.audio_language"
              row={playbackAudio}
              description={t(
                "Which audio track plays. Tries Preferred, then Fallback, then the track the file marks as default.",
              )}
            >
              <div className="flex flex-col gap-1">
                <div className="flex flex-col sm:flex-row gap-2">
                  <label className="flex flex-col gap-1">
                    <span className="text-xs opacity-60">{t("Preferred")}</span>
                    <select
                      id="language-playback-preferred"
                      name="playback_audio[preferred]"
                      className="select select-sm select-bordered w-full sm:w-44"
                      disabled={!playbackAudio.editable}
                      value={preferred ?? ""}
                      onChange={(e) => savePlayback({ preferred: e.target.value })}
                    >
                      {preferred === undefined && <option value="">{t("No preference")}</option>}
                      {playbackOptions.map(([code, name]) => (
                        <option key={code} value={code}>
                          {name}
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="flex flex-col gap-1">
                    <span className="text-xs opacity-60">{t("Fallback")}</span>
                    <select
                      id="language-playback-fallback"
                      name="playback_audio[fallback]"
                      className="select select-sm select-bordered w-full sm:w-44"
                      disabled={!playbackAudio.editable}
                      value={fallback ?? ""}
                      onChange={(e) => savePlayback({ fallback: e.target.value })}
                    >
                      <option value="">{t.pt("fallback language", "None")}</option>
                      {playbackOptions.map(([code, name]) => (
                        <option key={code} value={code}>
                          {name}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
                {hidden > 0 && (
                  <p id="language-playback-truncation" className="text-xs text-warning">
                    {t.nt(
                      "%{count} more configured language. Saving here keeps only these two.",
                      "%{count} more configured languages. Saving here keeps only these two.",
                      hidden,
                    )}
                  </p>
                )}
              </div>
            </LanguageRow>
          )}

          {defaultTrack && (
            <LanguageRow
              id="language-row-default-track"
              label={t("Use the file's default track")}
              settingKey="streaming.prefer_default_audio_track"
              row={defaultTrack}
              description={t(
                "Ignore the playback languages above and play the track the file marks as default.",
              )}
            >
              <label className="label cursor-pointer gap-2">
                <input
                  id="language-prefer-default-track"
                  type="checkbox"
                  name="prefer_default_audio_track"
                  value="true"
                  className="toggle toggle-primary toggle-sm"
                  checked={defaultTrack.value === true}
                  disabled={!defaultTrack.editable}
                  onChange={(e) =>
                    onSave("streaming.prefer_default_audio_track", String(e.target.checked))
                  }
                />
              </label>
            </LanguageRow>
          )}

          {subtitles && (
            <LanguageRow
              id="language-row-subtitles"
              label={t("Subtitle languages")}
              settingKey="downloads.subtitle_language"
              row={subtitles}
              description={t(
                "Subtitles fetched for your files, and the languages subtitle search starts with.",
              )}
              stacked
            >
              <SubtitleChips
                field="subtitle_language"
                label={t("Subtitle languages")}
                row={subtitles}
                canBeEmpty={false}
                onSave={(codes) =>
                  codes.length > 0 && onSave("downloads.subtitle_language", codes.join(","))
                }
              />
            </LanguageRow>
          )}

          {playbackSubtitles && (
            <LanguageRow
              id="language-row-subtitle-playback"
              label={t("Playback subtitles")}
              settingKey="streaming.subtitle_language"
              row={playbackSubtitles}
              description={t(
                "Subtitles switched on automatically for a show nobody has picked one for. Leave empty for none.",
              )}
              stacked
            >
              <SubtitleChips
                field="subtitle_playback_language"
                label={t("Playback subtitles")}
                row={playbackSubtitles}
                canBeEmpty
                onSave={(codes) => onSave("streaming.subtitle_language", codes.join(","))}
              />
            </LanguageRow>
          )}

          {metadata && (
            <LanguageRow
              id="language-row-metadata"
              label={t("Metadata language")}
              settingKey="metadata.language"
              row={metadata}
              description={t(
                'Locale sent to TMDB/TVDB through the metadata relay (ISO 639-1 like "de" or BCP 47 like "de-DE"). Affects displayed titles, descriptions, and posters.',
              )}
            >
              <input
                key={show(metadata.value)}
                id="language-metadata-language"
                type="text"
                name="metadata_language"
                defaultValue={show(metadata.value)}
                placeholder="en-US"
                disabled={!metadata.editable}
                className="input input-sm input-bordered w-full sm:w-44 font-mono"
                onBlur={(e) =>
                  e.currentTarget.value.trim() !== show(metadata.value) &&
                  onSave("metadata.language", e.currentTarget.value.trim())
                }
              />
            </LanguageRow>
          )}

          {ui && (
            <LanguageRow
              id="language-row-ui"
              label={t("Interface language")}
              settingKey="ui.default_locale"
              row={ui}
              description={t(
                "Used when a user picks Automatic and their browser asks for no language Mydia has.",
              )}
            >
              <select
                id="language-ui-language"
                name="ui_language"
                disabled={!ui.editable}
                className="select select-sm select-bordered w-full sm:w-44"
                value={show(ui.value)}
                onChange={(e) => onSave("ui.default_locale", e.target.value)}
              >
                {[...(ui.options ?? Object.keys(NATIVE_NAMES))].sort().map((code) => (
                  <option key={code} value={code}>
                    {NATIVE_NAMES[code] ?? code}
                  </option>
                ))}
              </select>
            </LanguageRow>
          )}
        </div>
      </form>
    </AdminSection>
  );
}
