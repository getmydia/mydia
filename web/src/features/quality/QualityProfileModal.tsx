import { useMutation } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import { AppLink } from "../accounts/kit";
import { labelledError } from "../accounts/messages";
import { HeroIcon } from "../indexers/heroicon";
import {
  type CustomFormat,
  createQualityProfile,
  type ProfileFormatScore,
  type QualityProfile,
  type QualityStandards,
  setProfileScores,
  updateQualityProfile,
} from "./api";

const VIDEO_CODECS = [
  "h265",
  "h264",
  "av1",
  "hevc",
  "x264",
  "x265",
  "vc1",
  "mpeg2",
  "xvid",
  "divx",
];
const AUDIO_CODECS = [
  "aac",
  "ac3",
  "eac3",
  "dts",
  "dts-hd",
  "truehd",
  "atmos",
  "flac",
  "mp3",
  "opus",
];
const AUDIO_CHANNELS = ["1.0", "2.0", "2.1", "5.1", "6.1", "7.1", "7.1.2", "7.1.4"];
const RESOLUTIONS = ["360p", "480p", "576p", "720p", "1080p", "2160p", "4320p"];
const VALID_SOURCES = ["BluRay", "REMUX", "WEB-DL", "WEBRip", "HDTV", "SDTV", "DVD", "DVDRip"];
const CAM_TIER_SOURCES = ["CAM", "Telesync", "Telecine", "Screener", "Workprint"];
const HDR_FORMATS = ["hdr10", "hdr10+", "dolby_vision", "hlg"];

const numberOrNull = (value: string) => (value.trim() ? Number(value) : null);
const text = (value: number | null | undefined) => (value == null ? "" : String(value));

/** A labelled group of checkboxes over a fixed list of values. */
function CheckGroup({
  label,
  aside,
  help,
  columns,
  options,
  selected,
  onChange,
  display = (value) => value,
}: {
  label: string;
  aside?: string;
  help?: string;
  columns: string;
  options: readonly string[];
  selected: string[];
  onChange: (next: string[]) => void;
  display?: (value: string) => string;
}) {
  return (
    <fieldset>
      <legend className="label mb-1 w-full flex-wrap justify-between text-base-content">
        <span className="text-sm font-semibold">{label}</span>
        {aside && <span className="text-xs opacity-70">{aside}</span>}
      </legend>
      {help && <p className="mb-3 text-sm opacity-70">{help}</p>}
      <div className={`grid gap-2 ${columns}`}>
        {options.map((value) => (
          <label key={value} className="flex cursor-pointer items-center gap-2 py-0.5">
            <input
              type="checkbox"
              className="checkbox checkbox-sm checkbox-primary"
              checked={selected.includes(value)}
              onChange={() =>
                onChange(
                  selected.includes(value)
                    ? selected.filter((v) => v !== value)
                    : [...selected, value],
                )
              }
            />
            <span className="text-sm">{display(value)}</span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

function NumberField({
  id,
  label,
  hint,
  bold,
  onChange,
  ...input
}: {
  id: string;
  label: ReactNode;
  hint?: string;
  bold?: boolean;
  value: string;
  onChange: (value: string) => void;
  min?: number;
  max?: number;
  step?: string;
  placeholder?: string;
}) {
  return (
    <div>
      <label htmlFor={id} className={`mb-1 block text-sm ${bold ? "font-semibold" : ""}`}>
        {label}
      </label>
      <input
        {...input}
        id={id}
        type="number"
        className="input input-bordered w-full"
        aria-describedby={hint ? `${id}-hint` : undefined}
        onChange={(e) => onChange(e.target.value)}
      />
      {hint && (
        <p id={`${id}-hint`} className="mt-1 text-xs text-base-content/70">
          {hint}
        </p>
      )}
    </div>
  );
}

/** `ModalComponents.quality_profile_modal/1`: the create and edit form, in three tabs. */
export function QualityProfileModal({
  existing,
  customFormats,
  onClose,
  onSaved,
}: {
  existing: QualityProfile | null;
  customFormats: CustomFormat[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [tab, setTab] = useState<"basic" | "standards" | "exclude">("basic");
  const [name, setName] = useState(existing?.name ?? "");
  const [description, setDescription] = useState(existing?.description ?? "");
  const [upgradesAllowed, setUpgradesAllowed] = useState(existing?.upgrades_allowed ?? true);
  const [upgradeUntilScore, setUpgradeUntilScore] = useState(
    String(existing?.upgrade_until_score ?? 85),
  );
  const [minUpgradeMargin, setMinUpgradeMargin] = useState(
    String(existing?.min_upgrade_margin ?? 5),
  );
  const [grabDelayHours, setGrabDelayHours] = useState(String(existing?.grab_delay_hours ?? 0));

  const initStd: QualityStandards = existing?.quality_standards ?? {};
  const [videoCodecs, setVideoCodecs] = useState(initStd.preferred_video_codecs ?? []);
  const [audioCodecs, setAudioCodecs] = useState(initStd.preferred_audio_codecs ?? []);
  const [audioChannels, setAudioChannels] = useState(initStd.preferred_audio_channels ?? []);
  const [minResolution, setMinResolution] = useState(initStd.min_resolution ?? "");
  const [maxResolution, setMaxResolution] = useState(initStd.max_resolution ?? "");
  const [targetResolution, setTargetResolution] = useState(initStd.target_resolution ?? "");
  const [preferredResolutions, setPreferredResolutions] = useState(
    initStd.preferred_resolutions ?? [],
  );
  const [preferredSources, setPreferredSources] = useState(initStd.preferred_sources ?? []);
  const [excludedSources, setExcludedSources] = useState(initStd.excluded_sources ?? []);
  const [minRatio, setMinRatio] = useState(text(initStd.min_ratio));
  const [freeleech, setFreeleech] = useState(initStd.freeleech_preference ?? "ignore");
  const [movieMin, setMovieMin] = useState(text(initStd.movie_min_size_mb));
  const [movieMax, setMovieMax] = useState(text(initStd.movie_max_size_mb));
  const [episodeMin, setEpisodeMin] = useState(text(initStd.episode_min_size_mb));
  const [episodeMax, setEpisodeMax] = useState(text(initStd.episode_max_size_mb));
  const [targetAudio, setTargetAudio] = useState(initStd.target_audio ?? false);
  const [hdrFormats, setHdrFormats] = useState(initStd.hdr_formats ?? []);
  // An empty list ranks HDR below SDR; without a list the score treats HDR as it does by default.
  const [preferSdr, setPreferSdr] = useState(initStd.hdr_formats?.length === 0);
  const [requireHdr, setRequireHdr] = useState(initStd.require_hdr ?? false);

  const [scores, setScores] = useState<Record<string, { score: number; reject: boolean }>>(() =>
    Object.fromEntries(
      (existing?.custom_format_scores ?? []).map((s) => [
        s.format_slug,
        { score: s.score, reject: s.reject },
      ]),
    ),
  );
  const [formatsOpen] = useState(() =>
    (existing?.custom_format_scores ?? []).some((s) => s.score !== 0 || s.reject),
  );
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const saveMutation = useMutation({
    mutationFn: async () => {
      const orNull = (list: string[]) => (list.length > 0 ? list : null);
      const standards: QualityStandards = {
        preferred_video_codecs: orNull(videoCodecs),
        preferred_audio_codecs: orNull(audioCodecs),
        preferred_audio_channels: orNull(audioChannels),
        min_resolution: minResolution || null,
        max_resolution: maxResolution || null,
        preferred_resolutions: preferredResolutions,
        target_resolution: targetResolution || null,
        target_audio: targetAudio,
        preferred_sources: orNull(preferredSources),
        excluded_sources: orNull(excludedSources),
        min_ratio: numberOrNull(minRatio),
        freeleech_preference: freeleech,
        movie_min_size_mb: numberOrNull(movieMin),
        movie_max_size_mb: numberOrNull(movieMax),
        episode_min_size_mb: numberOrNull(episodeMin),
        episode_max_size_mb: numberOrNull(episodeMax),
        hdr_formats: preferSdr && hdrFormats.length === 0 ? [] : orNull(hdrFormats),
        require_hdr: requireHdr,
      };
      // A cleared number falls back to its default, as a new profile has it.
      const payload = {
        name,
        description,
        upgrades_allowed: upgradesAllowed,
        upgrade_until_score: numberOrNull(upgradeUntilScore) ?? 85,
        min_upgrade_margin: numberOrNull(minUpgradeMargin) ?? 5,
        grab_delay_hours: numberOrNull(grabDelayHours) ?? 0,
        quality_standards: standards,
      };
      const saved = existing
        ? await updateQualityProfile(existing.id, payload)
        : await createQualityProfile(payload);
      const scoreEntries: ProfileFormatScore[] = Object.entries(scores).map(
        ([format_slug, val]) => ({
          format_slug,
          score: val.score,
          reject: val.reject,
        }),
      );
      if (scoreEntries.length > 0 || (existing?.custom_format_scores.length ?? 0) > 0) {
        await setProfileScores(saved.id, scoreEntries);
      }
      return saved;
    },
    onSuccess: onSaved,
    onError: (e) => {
      setErrorMsg(
        labelledError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"), {
          name: t("Name"),
          quality_standards: t("Quality Standards"),
        }),
      );
    },
  });

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    saveMutation.mutate();
  };

  const tabs = [
    ["basic", t("Basic Info")],
    ["standards", t("Quality Standards")],
    ["exclude", t("Exclude")],
  ] as const;

  const resolutionSelect = (
    id: string,
    label: string,
    none: string,
    value: string,
    set: (value: string) => void,
  ) => (
    <div>
      <label htmlFor={id} className="mb-1 block text-sm">
        {label}
      </label>
      <select
        id={id}
        className="select select-bordered w-full"
        value={value}
        onChange={(e) => set(e.target.value)}
      >
        <option value="">{none}</option>
        {RESOLUTIONS.map((r) => (
          <option key={r} value={r}>
            {r}
          </option>
        ))}
      </select>
    </div>
  );

  const sizeLimits = (
    prefix: string,
    title: string,
    min: [string, (value: string) => void],
    max: [string, (value: string) => void],
  ) => (
    <fieldset className="space-y-2">
      <legend className="mb-1 text-sm font-semibold">{title}</legend>
      <NumberField
        id={`${prefix}-min-size`}
        label={t("Minimum")}
        min={0}
        step="1"
        placeholder={t("Min size (MB)")}
        value={min[0]}
        onChange={min[1]}
      />
      <NumberField
        id={`${prefix}-max-size`}
        label={t("Maximum")}
        min={0}
        step="1"
        placeholder={t("Max size (MB)")}
        value={max[0]}
        onChange={max[1]}
      />
    </fieldset>
  );

  return (
    <Modal
      id="quality-profile-modal"
      icon={existing ? "hero-pencil-square" : "hero-plus-circle"}
      size="lg"
      title={existing ? t("Edit Quality Profile") : t("New Quality Profile")}
      subtitle={
        existing ? t("Update profile settings") : t("Define which releases this profile accepts")
      }
      onClose={onClose}
    >
      {errorMsg && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{errorMsg}</span>
        </div>
      )}

      <div role="tablist" className="tabs tabs-bordered mb-6">
        {tabs.map(([key, label]) => (
          <button
            key={key}
            type="button"
            role="tab"
            aria-selected={tab === key}
            className={`tab ${tab === key ? "tab-active" : ""}`}
            onClick={() => setTab(key)}
          >
            {label}
          </button>
        ))}
      </div>

      <form id="quality-profile-form" onSubmit={onSubmit} noValidate>
        <div className={tab === "basic" ? "space-y-4" : "hidden"}>
          {existing?.is_system && (
            <div className="alert alert-warning">
              <HeroIcon name="hero-lock-closed" className="w-5 h-5" />
              <div>
                <div className="font-semibold">{t("System Profile")}</div>
                <div className="text-sm">
                  {t("This is a built-in system profile. Some fields may be restricted.")}
                </div>
              </div>
            </div>
          )}
          <label className="block">
            <span className="mb-1 block text-sm">{t("Name")}</span>
            <input
              type="text"
              className="input input-bordered w-full"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          <label className="block">
            <span className="mb-1 block text-sm">{t("Description")}</span>
            <textarea
              className="textarea textarea-bordered w-full"
              rows={3}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </label>
          <label className="flex cursor-pointer items-center gap-2">
            <input
              type="checkbox"
              className="checkbox checkbox-sm"
              checked={upgradesAllowed}
              onChange={(e) => setUpgradesAllowed(e.target.checked)}
            />
            <span className="text-sm">{t("Allow automatic quality upgrades")}</span>
          </label>
          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            <NumberField
              id="quality-profile-upgrade-score"
              label={t("Upgrade cutoff score")}
              min={0}
              max={100}
              value={upgradeUntilScore}
              onChange={setUpgradeUntilScore}
              hint={t(
                "Files scoring below this are eligible for an automatic upgrade. Setting it near 100 means almost nothing is ever good enough, so the sweep will keep searching indefinitely.",
              )}
            />
            <NumberField
              id="quality-profile-upgrade-margin"
              label={t("Minimum upgrade margin")}
              min={0}
              max={100}
              value={minUpgradeMargin}
              onChange={setMinUpgradeMargin}
              hint={t(
                "How much higher a candidate release's score must be than the current file's before it counts as a real upgrade. Keeps a sweep from swapping files for a negligible gain.",
              )}
            />
          </div>
          <NumberField
            id="quality-profile-grab-delay"
            label={t("Wait before grabbing (hours)")}
            min={0}
            max={168}
            value={grabDelayHours}
            onChange={setGrabDelayHours}
            hint={t(
              "Hold automatic grabs until the first acceptable release is this old, so better releases have time to appear. A release that already meets the upgrade cutoff is grabbed right away. Searches you start yourself never wait. 0 grabs immediately.",
            )}
          />
        </div>

        <div className={tab === "standards" ? "space-y-6" : "hidden"}>
          <div className="alert alert-info">
            <HeroIcon name="hero-information-circle" className="w-5 h-5" />
            <span className="text-sm">
              {t(
                "Configure quality standards including codecs, bitrates, resolutions, and file sizes. Leave fields empty to allow any value.",
              )}
            </span>
          </div>
          <CheckGroup
            label={t("Preferred Video Codecs")}
            aside={t("In priority order")}
            columns="grid-cols-3 md:grid-cols-5"
            options={VIDEO_CODECS}
            selected={videoCodecs}
            onChange={setVideoCodecs}
          />

          <div className="divider">{t("Audio Settings")}</div>
          <CheckGroup
            label={t("Preferred Audio Codecs")}
            columns="grid-cols-3 md:grid-cols-5"
            options={AUDIO_CODECS}
            selected={audioCodecs}
            onChange={setAudioCodecs}
          />
          <CheckGroup
            label={t("Preferred Audio Channels")}
            columns="grid-cols-3 md:grid-cols-4"
            options={AUDIO_CHANNELS}
            selected={audioChannels}
            onChange={setAudioChannels}
          />
          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-primary"
              checked={targetAudio}
              onChange={(e) => setTargetAudio(e.target.checked)}
            />
            <span>
              <span className="block text-sm font-semibold">
                {t("Always upgrade to preferred sound")}
              </span>
              <span className="block text-xs text-base-content/70">
                {t(
                  "Files without a preferred audio codec, or preferred channels when no codec is chosen, always count as upgradable.",
                )}
              </span>
            </span>
          </label>

          <div className="divider">{t("Resolution Settings")}</div>
          <p id="resolution-limits-hint" className="text-xs text-base-content/70">
            {t(
              "Automatic grabs and upgrades never go outside these. Manual search still lists everything and marks what is outside.",
            )}
          </p>
          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            {resolutionSelect(
              "quality-profile-min-resolution",
              t("Minimum Resolution"),
              t("No minimum"),
              minResolution,
              setMinResolution,
            )}
            {resolutionSelect(
              "quality-profile-max-resolution",
              t("Maximum Resolution"),
              t("No maximum"),
              maxResolution,
              setMaxResolution,
            )}
          </div>
          <div>
            {resolutionSelect(
              "quality-profile-target-resolution",
              t("Target Resolution"),
              t("No target"),
              targetResolution,
              setTargetResolution,
            )}
            <p className="mt-1 text-xs text-base-content/70">
              {t(
                "Files below this resolution always count as upgradable, and any release at it outranks them.",
              )}
            </p>
          </div>
          <CheckGroup
            label={t("Preferred Resolutions")}
            columns="grid-cols-3 md:grid-cols-4"
            options={RESOLUTIONS}
            selected={preferredResolutions}
            onChange={setPreferredResolutions}
          />

          <div className="divider">{t("Source Preferences")}</div>
          <CheckGroup
            label={t("Preferred Sources")}
            aside={t("In priority order")}
            columns="grid-cols-2 md:grid-cols-3"
            options={VALID_SOURCES}
            selected={preferredSources}
            onChange={setPreferredSources}
          />
          <NumberField
            id="quality-profile-min-ratio"
            label={t("Minimum seeder ratio (torrents)")}
            bold
            min={0}
            step="0.05"
            placeholder={t("e.g. 0.2")}
            value={minRatio}
            onChange={setMinRatio}
            hint={t(
              "A preference: torrents below this seeder/leecher ratio rank lower but can still be grabbed. Leave blank to disable.",
            )}
          />
          <div>
            <label
              htmlFor="quality-profile-freeleech-preference"
              className="mb-1 block text-sm font-semibold"
            >
              {t("Freeleech")}
            </label>
            <select
              id="quality-profile-freeleech-preference"
              className="select select-bordered w-full"
              value={freeleech}
              onChange={(e) => setFreeleech(e.target.value)}
            >
              <option value="ignore">{t("Ignore")}</option>
              <option value="prefer">{t("Prefer freeleech")}</option>
            </select>
            <p className="mt-1 text-xs text-base-content/70">
              {t(
                "A preference: among comparable releases, freeleech and half-leech torrents rank higher. It breaks ties and does not outweigh resolution.",
              )}
            </p>
          </div>

          <div className="divider">{t("File Size Limits (MB)")}</div>
          <p id="size-limits-hint" className="text-xs text-base-content/70">
            {t(
              "Automatic grabs and upgrades never go outside these. A season pack is judged per episode. Manual search still lists everything and marks what is outside.",
            )}
          </p>
          <div className="grid grid-cols-1 gap-6 md:grid-cols-2">
            {sizeLimits(
              "quality-profile-movie",
              t("Movie File Sizes"),
              [movieMin, setMovieMin],
              [movieMax, setMovieMax],
            )}
            {sizeLimits(
              "quality-profile-episode",
              t("Episode File Sizes"),
              [episodeMin, setEpisodeMin],
              [episodeMax, setEpisodeMax],
            )}
          </div>

          <div className="divider">HDR/Dolby Vision</div>
          <CheckGroup
            label={t("Preferred HDR Formats")}
            columns="grid-cols-2 md:grid-cols-4"
            options={HDR_FORMATS}
            selected={hdrFormats}
            onChange={setHdrFormats}
            display={(value) => value.toUpperCase()}
          />
          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-primary"
              disabled={hdrFormats.length > 0}
              checked={preferSdr && hdrFormats.length === 0}
              onChange={(e) => setPreferSdr(e.target.checked)}
            />
            <span>
              <span className="block text-sm font-semibold">{t("Prefer SDR")}</span>
              <span className="block text-xs text-base-content/70">
                {t(
                  "Ranks releases with HDR below those without. Only when no HDR format is chosen.",
                )}
              </span>
            </span>
          </label>
          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-primary"
              checked={requireHdr}
              onChange={(e) => setRequireHdr(e.target.checked)}
            />
            <span>
              <span className="block text-sm font-semibold">{t("Require HDR")}</span>
              <span className="block text-xs text-base-content/70">
                {t("Automatic grabs and upgrades skip releases without HDR in the name")}
              </span>
            </span>
          </label>

          <details
            id="profile-custom-formats"
            className="collapse collapse-arrow border border-base-300"
            open={formatsOpen}
          >
            <summary className="collapse-title font-semibold">{t("Custom Formats")}</summary>
            <div className="collapse-content space-y-2">
              <p className="text-sm opacity-70">
                {t(
                  "Score releases by what their title contains. A rejected format is never grabbed.",
                )}{" "}
                {t("Define formats on the Custom Formats page.")}{" "}
                <AppLink to="/admin/custom-formats" className="link">
                  {t("Open Custom Formats")}
                </AppLink>
              </p>
              <div className="divide-y divide-base-200">
                {customFormats.map((cf) => {
                  const current = scores[cf.slug] ?? { score: 0, reject: false };
                  return (
                    <div key={cf.slug} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2">
                      <div className="min-w-48 flex-1">
                        <div className="font-medium">{cf.name}</div>
                        <div
                          className="line-clamp-2 text-xs opacity-60"
                          title={cf.description ?? undefined}
                        >
                          {cf.description}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-3">
                        <input
                          id={`custom-format-score-${cf.slug}`}
                          type="number"
                          aria-label={t("%{name} score", { name: cf.name })}
                          className="input input-bordered input-sm w-24"
                          value={current.score}
                          onChange={(e) =>
                            setScores({
                              ...scores,
                              [cf.slug]: { ...current, score: Number(e.target.value) || 0 },
                            })
                          }
                        />
                        <label className="flex cursor-pointer items-center gap-2">
                          <input
                            id={`custom-format-reject-${cf.slug}`}
                            type="checkbox"
                            className="checkbox checkbox-sm checkbox-error"
                            checked={current.reject}
                            onChange={(e) =>
                              setScores({
                                ...scores,
                                [cf.slug]: { ...current, reject: e.target.checked },
                              })
                            }
                          />
                          <span className="text-sm">{t("Reject")}</span>
                        </label>
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          </details>
        </div>

        <div className={tab === "exclude" ? "space-y-4" : "hidden"}>
          <CheckGroup
            label={t("Never Grab These Release Types")}
            aside={t("Dropped before ranking, even if nothing else is available")}
            help={t(
              "Camcorder and pre-release captures. When a film is still in cinemas these are often the only releases that exist, so without this list Mydia will download one rather than wait for a proper release.",
            )}
            columns="grid-cols-2 md:grid-cols-3"
            options={CAM_TIER_SOURCES}
            selected={excludedSources}
            onChange={setExcludedSources}
          />
        </div>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={saveMutation.isPending}>
            {t("Save Profile")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
