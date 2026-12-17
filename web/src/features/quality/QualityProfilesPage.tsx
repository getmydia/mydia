import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import {
  type CustomFormat,
  type ProfileFormatScore,
  type QualityProfile,
  type QualityStandards,
  type ScoreReleaseResponse,
  createQualityProfile,
  customFormatsQuery,
  deleteQualityProfile,
  qualityProfilesKey,
  qualityProfilesQuery,
  scoreRelease,
  setDefaultQualityProfile,
  setProfileScores,
  updateQualityProfile,
} from "./api";

const VIDEO_CODECS = ["h265", "h264", "av1", "hevc", "x264", "x265", "vc1", "mpeg2", "xvid", "divx"];
const AUDIO_CODECS = ["aac", "ac3", "eac3", "dts", "dts-hd", "truehd", "atmos", "flac", "mp3", "opus"];
const AUDIO_CHANNELS = ["1.0", "2.0", "2.1", "5.1", "6.1", "7.1", "7.1.2", "7.1.4"];
const RESOLUTIONS = ["360p", "480p", "576p", "720p", "1080p", "2160p", "4320p"];
const VALID_SOURCES = ["BluRay", "REMUX", "WEB-DL", "WEBRip", "HDTV", "SDTV", "DVD", "DVDRip"];
const CAM_TIER_SOURCES = ["CAM", "Telesync", "Telecine", "Screener", "Workprint"];
const HDR_FORMATS = ["hdr10", "hdr10+", "dolby_vision", "hlg"];

function toggleValue(list: string[], value: string): string[] {
  return list.includes(value) ? list.filter((v) => v !== value) : [...list, value];
}

// SIMPLIFIED(page:/admin/quality): the quality profile import-by-URL modal,
// per-profile JSON export menu and community preset browser from
// AdminQualityProfilesLive are deferred; the list, create/edit/duplicate/delete,
// default profile select, scoring and custom format score assignment are ported.
export function QualityProfilesPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const profiles = useQuery(qualityProfilesQuery);
  const formats = useQuery(customFormatsQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<QualityProfile | "new" | null>(null);
  const [deleting, setDeleting] = useState<QualityProfile | null>(null);
  const [forceDelete, setForceDelete] = useState(false);

  // Release scorer state
  const [testRelease, setTestRelease] = useState("");
  const [testProfileId, setTestProfileId] = useState("");
  const [scoreResult, setScoreResult] = useState<ScoreReleaseResponse | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Quality Profiles")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: qualityProfilesKey });

  const defaultMutation = useMutation({
    mutationFn: (profileId: string | null) => setDefaultQualityProfile(profileId),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Default quality profile updated") });
      void refresh();
    },
    onError: () => setFlash({ kind: "error", text: t("Failed to update default quality profile") }),
  });

  const duplicateMutation = useMutation({
    mutationFn: async (profile: QualityProfile) => {
      const cloned = await createQualityProfile({
        name: `${profile.name} (Copy)`,
        description: profile.description,
        upgrades_allowed: profile.upgrades_allowed,
        upgrade_until_score: profile.upgrade_until_score,
        min_upgrade_margin: profile.min_upgrade_margin,
        grab_delay_hours: profile.grab_delay_hours,
        quality_standards: profile.quality_standards ?? { preferred_resolutions: ["1080p"] },
      });
      if (profile.custom_format_scores.length > 0) {
        await setProfileScores(cloned.id, profile.custom_format_scores);
      }
      return cloned;
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Quality profile cloned successfully") });
      void refresh();
    },
    onError: (e) => {
      const msg = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: ({ id, force }: { id: string; force: boolean }) => deleteQualityProfile(id, force),
    onSuccess: (_, vars) => {
      setFlash({
        kind: "info",
        text: vars.force
          ? t("Quality profile deleted and unassigned from media items")
          : t("Quality profile deleted successfully"),
      });
      setDeleting(null);
      setForceDelete(false);
      void refresh();
    },
    onError: (e, vars) => {
      if (!vars.force && e instanceof ApiFailure && e.message.toLowerCase().includes("in use")) {
        setForceDelete(true);
        return;
      }
      const msg = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
      setDeleting(null);
      setForceDelete(false);
    },
  });

  const scoreMutation = useMutation({
    mutationFn: () =>
      scoreRelease({
        release_name: testRelease,
        profile_id: testProfileId || null,
      }),
    onSuccess: (res) => setScoreResult(res),
    onError: (e) => {
      const msg = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
    },
  });

  const defaultProfile = profiles.data?.find((p) => p.is_default);

  return (
    <div className="space-y-4 p-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 className="text-3xl font-bold">{t("Quality Profiles")}</h1>
        <div className="flex flex-wrap gap-2">
          <a href="/admin/custom-formats" className="btn btn-sm btn-ghost">
            {t("Custom Formats")}
          </a>
          <button
            id="quality-profile-new"
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => setEditing("new")}
          >
            {t("New")}
          </button>
        </div>
      </div>

      <FlashBanner flash={flash} />

      <div className="rounded-box bg-base-200 p-4">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
          <div className="flex-1">
            <label htmlFor="default-quality-profile-select" className="font-medium">
              {t("Default Quality Profile")}
            </label>
            <div className="text-xs opacity-60">
              {t("Used when adding new media items to your library")}
            </div>
          </div>
          <select
            id="default-quality-profile-select"
            className="select select-bordered select-sm w-full sm:w-64"
            value={defaultProfile?.id ?? ""}
            disabled={defaultMutation.isPending}
            onChange={(e) => defaultMutation.mutate(e.target.value || null)}
          >
            <option value="">{t("None (no default)")}</option>
            {profiles.data?.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </div>
      </div>

      {profiles.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {profiles.data && profiles.data.length === 0 && (
        <p className="text-base-content/70">
          {t("No quality profiles configured yet. Create one to get started.")}
        </p>
      )}

      <ul className="divide-y divide-base-300 rounded-box bg-base-200" id="quality-profiles">
        {profiles.data?.map((profile) => {
          const standards = profile.quality_standards ?? {};
          const codecs = standards.preferred_video_codecs ?? [];
          const resolutions = standards.preferred_resolutions ?? [];
          return (
            <li
              key={profile.id}
              id={`quality-profile-${profile.id}`}
              className="flex flex-wrap items-center justify-between gap-2 p-4"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2 font-semibold">
                  <span>{profile.name}</span>
                  {profile.is_default && (
                    <span className="badge badge-primary badge-sm">{t("Default")}</span>
                  )}
                  {profile.is_system && (
                    <span className="badge badge-outline badge-sm">{t("System")}</span>
                  )}
                </div>
                <div className="text-xs text-base-content/70">
                  {codecs.length > 0 && (
                    <span className="mr-3">
                      <span className="font-medium">{t("Codecs:")}</span> {codecs.slice(0, 3).join(", ")}
                    </span>
                  )}
                  {resolutions.length > 0 && (
                    <span className="mr-3">
                      <span className="font-medium">{t("Res:")}</span> {resolutions.slice(0, 2).join(", ")}
                    </span>
                  )}
                  {(standards.movie_min_size_mb != null || standards.movie_max_size_mb != null) && (
                    <span className="mr-3">
                      <span className="font-medium">{t("Movies:")}</span>{" "}
                      {standards.movie_min_size_mb ?? 0}-{standards.movie_max_size_mb ?? "∞"}MB
                    </span>
                  )}
                </div>
              </div>

              <div className="flex items-center gap-2">
                <button
                  id={`edit-quality-profile-${profile.id}`}
                  type="button"
                  className="btn btn-ghost btn-sm"
                  onClick={() => setEditing(profile)}
                >
                  {t("Edit")}
                </button>
                <button
                  id={`duplicate-quality-profile-${profile.id}`}
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={duplicateMutation.isPending}
                  onClick={() => duplicateMutation.mutate(profile)}
                >
                  {t("Duplicate")}
                </button>
                <button
                  id={`delete-quality-profile-${profile.id}`}
                  type="button"
                  className="btn btn-ghost btn-sm text-error"
                  onClick={() => {
                    setForceDelete(false);
                    setDeleting(profile);
                  }}
                >
                  {t("Delete")}
                </button>
              </div>
            </li>
          );
        })}
      </ul>

      <div className="rounded-box bg-base-200 p-4 space-y-3" id="release-scorer">
        <div className="font-semibold">{t("Test Release Scoring")}</div>
        <form
          className="flex flex-col gap-2 sm:flex-row"
          onSubmit={(e) => {
            e.preventDefault();
            if (testRelease.trim()) scoreMutation.mutate();
          }}
        >
          <input
            id="score-release-input"
            type="text"
            className="input input-bordered input-sm flex-1"
            placeholder="Movie.2026.1080p.BluRay.x265-GRP"
            value={testRelease}
            onChange={(e) => setTestRelease(e.target.value)}
          />
          <select
            id="score-profile-select"
            className="select select-bordered select-sm sm:w-52"
            value={testProfileId}
            onChange={(e) => setTestProfileId(e.target.value)}
          >
            <option value="">{t("Quality Profile (Optional)")}</option>
            {profiles.data?.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
          <button
            id="score-release-submit"
            type="submit"
            className="btn btn-sm btn-secondary"
            disabled={scoreMutation.isPending || !testRelease.trim()}
          >
            {t("Score")}
          </button>
        </form>
        {scoreResult && (
          <div className="rounded-box bg-base-100 p-3 text-sm space-y-1">
            <div className="flex flex-wrap gap-2">
              <span className="badge badge-outline">
                {scoreResult.parsed.resolution ?? scoreResult.parsed.effective_resolution}
              </span>
              {scoreResult.parsed.source && (
                <span className="badge badge-outline">{scoreResult.parsed.source}</span>
              )}
              {scoreResult.parsed.codec && (
                <span className="badge badge-outline">{scoreResult.parsed.codec}</span>
              )}
              {scoreResult.quality_score && (
                <span className="badge badge-primary">
                  {t("Score")}: {scoreResult.quality_score.score}
                </span>
              )}
              <span className="badge badge-ghost">
                {t("Custom Formats")}: {scoreResult.custom_formats.score}
              </span>
              {scoreResult.rejected && (
                <span className="badge badge-error">{t("Rejected")}</span>
              )}
            </div>
            {scoreResult.limit_violation && (
              <p className="text-xs text-error">{scoreResult.limit_violation}</p>
            )}
          </div>
        )}
      </div>

      {editing && (
        <QualityProfileModal
          existing={editing === "new" ? null : editing}
          customFormats={formats.data ?? []}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            setFlash({ kind: "info", text: t("Quality profile saved successfully") });
            void refresh();
          }}
        />
      )}

      {deleting && (
        <Modal
          id="delete-quality-profile-modal"
          title={t("Delete Quality Profile?")}
          subtitle={
            forceDelete
              ? t("%{name} is currently assigned to media items.", { name: deleting.name })
              : t("Delete %{name}?", { name: deleting.name })
          }
          onClose={() => {
            setDeleting(null);
            setForceDelete(false);
          }}
        >
          {forceDelete && (
            <p className="text-sm text-warning">
              {t(
                "Deleting this profile will unassign it from all affected media items. They will have no quality profile assigned.",
              )}
            </p>
          )}
          <div className="modal-action">
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                setDeleting(null);
                setForceDelete(false);
              }}
            >
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={deleteMutation.isPending}
              onClick={() => deleteMutation.mutate({ id: deleting.id, force: forceDelete })}
            >
              {forceDelete ? t("Delete Anyway") : t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function QualityProfileModal({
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
  const [upgradeUntilScore, setUpgradeUntilScore] = useState(String(existing?.upgrade_until_score ?? 85));
  const [minUpgradeMargin, setMinUpgradeMargin] = useState(String(existing?.min_upgrade_margin ?? 5));
  const [grabDelayHours, setGrabDelayHours] = useState(String(existing?.grab_delay_hours ?? 0));

  const initStd = existing?.quality_standards ?? { preferred_resolutions: ["1080p"] };
  const [videoCodecs, setVideoCodecs] = useState<string[]>(initStd.preferred_video_codecs ?? []);
  const [audioCodecs, setAudioCodecs] = useState<string[]>(initStd.preferred_audio_codecs ?? []);
  const [audioChannels, setAudioChannels] = useState<string[]>(initStd.preferred_audio_channels ?? []);
  const [minResolution, setMinResolution] = useState(initStd.min_resolution ?? "");
  const [maxResolution, setMaxResolution] = useState(initStd.max_resolution ?? "");
  const [preferredResolutions, setPreferredResolutions] = useState<string[]>(
    initStd.preferred_resolutions ?? ["1080p"],
  );
  const [preferredSources, setPreferredSources] = useState<string[]>(initStd.preferred_sources ?? []);
  const [excludedSources, setExcludedSources] = useState<string[]>(initStd.excluded_sources ?? []);
  const [minRatio, setMinRatio] = useState(initStd.min_ratio != null ? String(initStd.min_ratio) : "");
  const [freeleech, setFreeleech] = useState(initStd.freeleech_preference ?? "ignore");
  const [movieMin, setMovieMin] = useState(
    initStd.movie_min_size_mb != null ? String(initStd.movie_min_size_mb) : "",
  );
  const [movieMax, setMovieMax] = useState(
    initStd.movie_max_size_mb != null ? String(initStd.movie_max_size_mb) : "",
  );
  const [episodeMin, setEpisodeMin] = useState(
    initStd.episode_min_size_mb != null ? String(initStd.episode_min_size_mb) : "",
  );
  const [episodeMax, setEpisodeMax] = useState(
    initStd.episode_max_size_mb != null ? String(initStd.episode_max_size_mb) : "",
  );
  const [hdrFormats, setHdrFormats] = useState<string[]>(initStd.hdr_formats ?? []);
  const [requireHdr, setRequireHdr] = useState(initStd.require_hdr ?? false);

  const initialScores: Record<string, { score: number; reject: boolean }> = {};
  for (const s of existing?.custom_format_scores ?? []) {
    initialScores[s.format_slug] = { score: s.score, reject: s.reject };
  }
  const [scores, setScores] = useState<Record<string, { score: number; reject: boolean }>>(initialScores);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const saveMutation = useMutation({
    mutationFn: async () => {
      const standards: QualityStandards = {
        preferred_video_codecs: videoCodecs.length > 0 ? videoCodecs : null,
        preferred_audio_codecs: audioCodecs.length > 0 ? audioCodecs : null,
        preferred_audio_channels: audioChannels.length > 0 ? audioChannels : null,
        min_resolution: minResolution || null,
        max_resolution: maxResolution || null,
        preferred_resolutions: preferredResolutions,
        preferred_sources: preferredSources.length > 0 ? preferredSources : null,
        excluded_sources: excludedSources.length > 0 ? excludedSources : null,
        min_ratio: minRatio.trim() ? Number(minRatio) : null,
        freeleech_preference: freeleech,
        movie_min_size_mb: movieMin.trim() ? Number(movieMin) : null,
        movie_max_size_mb: movieMax.trim() ? Number(movieMax) : null,
        episode_min_size_mb: episodeMin.trim() ? Number(episodeMin) : null,
        episode_max_size_mb: episodeMax.trim() ? Number(episodeMax) : null,
        hdr_formats: hdrFormats.length > 0 ? hdrFormats : null,
        require_hdr: requireHdr,
      };
      const payload = {
        name,
        description,
        upgrades_allowed: upgradesAllowed,
        upgrade_until_score: Number(upgradeUntilScore),
        min_upgrade_margin: Number(minUpgradeMargin),
        grab_delay_hours: Number(grabDelayHours),
        quality_standards: standards,
      };
      const saved = existing
        ? await updateQualityProfile(existing.id, payload)
        : await createQualityProfile(payload);
      const scoreEntries: ProfileFormatScore[] = Object.entries(scores).map(([format_slug, val]) => ({
        format_slug,
        score: val.score,
        reject: val.reject,
      }));
      if (scoreEntries.length > 0 || (existing?.custom_format_scores.length ?? 0) > 0) {
        await setProfileScores(saved.id, scoreEntries);
      }
      return saved;
    },
    onSuccess: onSaved,
    onError: (e) => {
      setErrorMsg(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"));
    },
  });

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    saveMutation.mutate();
  };

  return (
    <Modal
      id="quality-profile-modal"
      title={existing ? t("Edit Quality Profile") : t("New Quality Profile")}
      subtitle={existing ? t("Update profile settings") : t("Define which releases this profile accepts")}
      onClose={onClose}
    >
      {errorMsg && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{errorMsg}</span>
        </div>
      )}

      <div role="tablist" className="tabs tabs-bordered mb-4">
        <button
          type="button"
          role="tab"
          className={`tab ${tab === "basic" ? "tab-active" : ""}`}
          onClick={() => setTab("basic")}
        >
          {t("Basic Info")}
        </button>
        <button
          type="button"
          role="tab"
          className={`tab ${tab === "standards" ? "tab-active" : ""}`}
          onClick={() => setTab("standards")}
        >
          {t("Quality Standards")}
        </button>
        <button
          type="button"
          role="tab"
          className={`tab ${tab === "exclude" ? "tab-active" : ""}`}
          onClick={() => setTab("exclude")}
        >
          {t("Exclude")}
        </button>
      </div>

      <form id="quality-profile-form" onSubmit={onSubmit} noValidate className="space-y-4">
        <div className={tab === "basic" ? "space-y-4" : "hidden"}>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Name")}</span>
            <input
              type="text"
              className="input input-bordered w-full"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Description")}</span>
            <textarea
              className="textarea textarea-bordered w-full"
              rows={2}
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
            <span className="label-text">{t("Allow automatic quality upgrades")}</span>
          </label>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Upgrade cutoff score")}</span>
              <input
                id="quality-profile-upgrade-score"
                type="number"
                min={0}
                max={100}
                className="input input-bordered w-full"
                value={upgradeUntilScore}
                onChange={(e) => setUpgradeUntilScore(e.target.value)}
              />
            </label>
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Minimum upgrade margin")}</span>
              <input
                id="quality-profile-upgrade-margin"
                type="number"
                min={0}
                max={100}
                className="input input-bordered w-full"
                value={minUpgradeMargin}
                onChange={(e) => setMinUpgradeMargin(e.target.value)}
              />
            </label>
          </div>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Wait before grabbing (hours)")}</span>
            <input
              id="quality-profile-grab-delay"
              type="number"
              min={0}
              max={168}
              className="input input-bordered w-full"
              value={grabDelayHours}
              onChange={(e) => setGrabDelayHours(e.target.value)}
            />
          </label>
        </div>

        <div className={tab === "standards" ? "space-y-4" : "hidden"}>
          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred Resolutions")}</div>
            <div className="grid grid-cols-3 gap-2">
              {RESOLUTIONS.map((res) => (
                <label key={res} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={preferredResolutions.includes(res)}
                    onChange={() => setPreferredResolutions(toggleValue(preferredResolutions, res))}
                  />
                  <span className="text-sm">{res}</span>
                </label>
              ))}
            </div>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <label className="form-control">
              <span className="label-text mb-1 text-sm">{t("Minimum Resolution")}</span>
              <select
                className="select select-bordered select-sm"
                value={minResolution}
                onChange={(e) => setMinResolution(e.target.value)}
              >
                <option value="">{t("No minimum")}</option>
                {RESOLUTIONS.map((r) => (
                  <option key={r} value={r}>
                    {r}
                  </option>
                ))}
              </select>
            </label>
            <label className="form-control">
              <span className="label-text mb-1 text-sm">{t("Maximum Resolution")}</span>
              <select
                className="select select-bordered select-sm"
                value={maxResolution}
                onChange={(e) => setMaxResolution(e.target.value)}
              >
                <option value="">{t("No maximum")}</option>
                {RESOLUTIONS.map((r) => (
                  <option key={r} value={r}>
                    {r}
                  </option>
                ))}
              </select>
            </label>
          </div>

          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred Video Codecs")}</div>
            <div className="grid grid-cols-3 gap-2">
              {VIDEO_CODECS.map((c) => (
                <label key={c} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={videoCodecs.includes(c)}
                    onChange={() => setVideoCodecs(toggleValue(videoCodecs, c))}
                  />
                  <span className="text-sm">{c}</span>
                </label>
              ))}
            </div>
          </div>

          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred Audio Codecs")}</div>
            <div className="grid grid-cols-3 gap-2">
              {AUDIO_CODECS.map((c) => (
                <label key={c} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={audioCodecs.includes(c)}
                    onChange={() => setAudioCodecs(toggleValue(audioCodecs, c))}
                  />
                  <span className="text-sm">{c}</span>
                </label>
              ))}
            </div>
          </div>

          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred Audio Channels")}</div>
            <div className="grid grid-cols-4 gap-2">
              {AUDIO_CHANNELS.map((c) => (
                <label key={c} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={audioChannels.includes(c)}
                    onChange={() => setAudioChannels(toggleValue(audioChannels, c))}
                  />
                  <span className="text-sm">{c}</span>
                </label>
              ))}
            </div>
          </div>

          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred Sources")}</div>
            <div className="grid grid-cols-2 gap-2">
              {VALID_SOURCES.map((src) => (
                <label key={src} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={preferredSources.includes(src)}
                    onChange={() => setPreferredSources(toggleValue(preferredSources, src))}
                  />
                  <span className="text-sm">{src}</span>
                </label>
              ))}
            </div>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <label className="form-control">
              <span className="label-text mb-1 text-sm">{t("Minimum seeder ratio (torrents)")}</span>
              <input
                type="number"
                step="0.05"
                min={0}
                className="input input-bordered input-sm"
                value={minRatio}
                onChange={(e) => setMinRatio(e.target.value)}
              />
            </label>
            <label className="form-control">
              <span className="label-text mb-1 text-sm">{t("Freeleech")}</span>
              <select
                id="quality-profile-freeleech-preference"
                className="select select-bordered select-sm"
                value={freeleech}
                onChange={(e) => setFreeleech(e.target.value)}
              >
                <option value="ignore">{t("Ignore")}</option>
                <option value="prefer">{t("Prefer freeleech")}</option>
              </select>
            </label>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <label className="form-control">
              <span className="label-text mb-1 text-xs">{t("Movie File Sizes")} ({t("Minimum")})</span>
              <input
                type="number"
                min={0}
                className="input input-bordered input-sm"
                value={movieMin}
                onChange={(e) => setMovieMin(e.target.value)}
              />
            </label>
            <label className="form-control">
              <span className="label-text mb-1 text-xs">{t("Movie File Sizes")} ({t("Maximum")})</span>
              <input
                type="number"
                min={0}
                className="input input-bordered input-sm"
                value={movieMax}
                onChange={(e) => setMovieMax(e.target.value)}
              />
            </label>
            <label className="form-control">
              <span className="label-text mb-1 text-xs">{t("Episode File Sizes")} ({t("Minimum")})</span>
              <input
                type="number"
                min={0}
                className="input input-bordered input-sm"
                value={episodeMin}
                onChange={(e) => setEpisodeMin(e.target.value)}
              />
            </label>
            <label className="form-control">
              <span className="label-text mb-1 text-xs">{t("Episode File Sizes")} ({t("Maximum")})</span>
              <input
                type="number"
                min={0}
                className="input input-bordered input-sm"
                value={episodeMax}
                onChange={(e) => setEpisodeMax(e.target.value)}
              />
            </label>
          </div>

          <div>
            <div className="mb-1 text-sm font-semibold">{t("Preferred HDR Formats")}</div>
            <div className="grid grid-cols-2 gap-2">
              {HDR_FORMATS.map((fmt) => (
                <label key={fmt} className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    className="checkbox checkbox-xs checkbox-primary"
                    checked={hdrFormats.includes(fmt)}
                    onChange={() => setHdrFormats(toggleValue(hdrFormats, fmt))}
                  />
                  <span className="text-sm uppercase">{fmt}</span>
                </label>
              ))}
            </div>
            <label className="mt-2 flex cursor-pointer items-center gap-2">
              <input
                type="checkbox"
                className="checkbox checkbox-sm checkbox-primary"
                checked={requireHdr}
                onChange={(e) => setRequireHdr(e.target.checked)}
              />
              <span className="text-sm font-semibold">{t("Require HDR")}</span>
            </label>
          </div>

          {customFormats.length > 0 && (
            <details
              id="profile-custom-formats"
              className="collapse collapse-arrow border border-base-300"
              open={(existing?.custom_format_scores.length ?? 0) > 0}
            >
              <summary className="collapse-title font-semibold">{t("Custom Formats")}</summary>
              <div className="collapse-content space-y-2">
                {customFormats.map((cf) => {
                  const current = scores[cf.slug] ?? { score: 0, reject: false };
                  return (
                    <div key={cf.slug} className="flex flex-wrap items-center justify-between gap-2 py-1">
                      <div className="min-w-0 flex-1">
                        <div className="text-sm font-medium">{cf.name}</div>
                        {cf.description && <div className="truncate text-xs opacity-60">{cf.description}</div>}
                      </div>
                      <div className="flex items-center gap-2">
                        <input
                          id={`custom-format-score-${cf.slug}`}
                          type="number"
                          aria-label={`${cf.name} score`}
                          className="input input-bordered input-xs w-20"
                          value={current.score}
                          onChange={(e) =>
                            setScores({
                              ...scores,
                              [cf.slug]: { ...current, score: Number(e.target.value) || 0 },
                            })
                          }
                        />
                        <label className="flex cursor-pointer items-center gap-1">
                          <input
                            id={`custom-format-reject-${cf.slug}`}
                            type="checkbox"
                            className="checkbox checkbox-xs checkbox-error"
                            checked={current.reject}
                            onChange={(e) =>
                              setScores({
                                ...scores,
                                [cf.slug]: { ...current, reject: e.target.checked },
                              })
                            }
                          />
                          <span className="text-xs">{t("Reject")}</span>
                        </label>
                      </div>
                    </div>
                  );
                })}
              </div>
            </details>
          )}
        </div>

        <div className={tab === "exclude" ? "space-y-3" : "hidden"}>
          <div className="text-sm font-semibold">{t("Never Grab These Release Types")}</div>
          <div className="grid grid-cols-2 gap-2">
            {CAM_TIER_SOURCES.map((src) => (
              <label key={src} className="flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  className="checkbox checkbox-sm checkbox-primary"
                  checked={excludedSources.includes(src)}
                  onChange={() => setExcludedSources(toggleValue(excludedSources, src))}
                />
                <span className="text-sm">{src}</span>
              </label>
            ))}
          </div>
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
