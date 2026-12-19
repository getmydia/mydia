import { useEffect, useState } from "react";
import { useT } from "../../i18n";
import { Hero } from "../system/admin/Hero";

/** The playback speeds the settings menu offers. */
export const SPEEDS = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0] as const;

export type StreamingMode = "direct" | "remux" | "hls_copy" | "transcode";

export type NextEpisode = {
  id: string;
  title: string | null;
  seasonNumber: number;
  episodeNumber: number;
  posterPath: string | null | undefined;
};

/** `formatTime`: `m:ss`, or `h:mm:ss` from an hour up. */
export function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds)) {
    return "0:00";
  }
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const secs = Math.floor(seconds % 60);
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}`
    : `${minutes}:${String(secs).padStart(2, "0")}`;
}

const GHOST_BUTTON = "btn btn-ghost btn-circle hover:text-white hover:bg-white/10";

/** The 10-second skip icons of `video_player_components.ex`. */
function SkipIcon({ forward }: { forward: boolean }) {
  return (
    <svg className="w-6 h-6" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
      <path
        d={
          forward
            ? "M11.5 3C6.85 3 2.92 6.03 1.53 10.22L3.9 11C4.95 7.81 7.96 5.5 11.5 5.5C13.46 5.5 15.23 6.22 16.62 7.38L14 10H21V3L18.4 5.6C16.55 4 14.15 3 11.5 3Z"
            : "M12.5 3C17.15 3 21.08 6.03 22.47 10.22L20.1 11C19.05 7.81 16.04 5.5 12.5 5.5C10.54 5.5 8.77 6.22 7.38 7.38L10 10H3V3L5.6 5.6C7.45 4 9.85 3 12.5 3Z"
        }
      />
      <text x="12" y="17" fontSize="7" fontWeight="600" textAnchor="middle" fill="currentColor">
        10
      </text>
    </svg>
  );
}

function SolidIcon({ d, className }: { d: string; className: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" className={className} aria-hidden="true">
      <path fillRule="evenodd" clipRule="evenodd" d={d} />
    </svg>
  );
}

const PLAY_D =
  "M4.5 5.653c0-1.427 1.529-2.33 2.779-1.643l11.54 6.347c1.295.712 1.295 2.573 0 3.286L7.28 19.99c-1.25.687-2.779-.217-2.779-1.643V5.653Z";
const PAUSE_D =
  "M6.75 5.25a.75.75 0 0 1 .75-.75H9a.75.75 0 0 1 .75.75v13.5a.75.75 0 0 1-.75.75H7.5a.75.75 0 0 1-.75-.75V5.25Zm7.5 0A.75.75 0 0 1 15 4.5h1.5a.75.75 0 0 1 .75.75v13.5a.75.75 0 0 1-.75.75H15a.75.75 0 0 1-.75-.75V5.25Z";

export type ControlsProps = {
  visible: boolean;
  playing: boolean;
  muted: boolean;
  /** 0 to 100. */
  volume: number;
  currentTime: number;
  duration: number;
  playbackRate: number;
  isFullscreen: boolean;
  streamingMode: StreamingMode | null;
  /** HLS quality levels' heights, empty when the stream is not HLS. */
  levels: number[];
  /** -1 is automatic. */
  level: number;
  onTogglePlay: () => void;
  onSkip: (seconds: number) => void;
  onToggleMute: () => void;
  onVolume: (value: number) => void;
  onSeekPercent: (value: number) => void;
  onSpeed: (speed: number) => void;
  onQuality: (level: number) => void;
  onToggleFullscreen: () => void;
};

/** The control bar of the Alpine `videoPlayer()` component: progress, buttons, settings menu. */
export function PlayerControls(props: ControlsProps) {
  const t = useT();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [menu, setMenu] = useState<"speed" | "quality" | null>(null);
  const closeSettings = () => {
    setSettingsOpen(false);
    setMenu(null);
  };
  // `@click.outside="closeSettings"`.
  // biome-ignore lint/correctness/useExhaustiveDependencies: attach the outside-click listener while the settings menu is open
  useEffect(() => {
    if (!settingsOpen) {
      return;
    }
    const onDown = (event: MouseEvent) => {
      if (!(event.target instanceof Element) || !event.target.closest(".settings-container")) {
        closeSettings();
      }
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [settingsOpen]);

  const percent = props.duration > 0 ? (props.currentTime / props.duration) * 100 : 0;
  const speedDisplay = props.playbackRate === 1 ? t("Normal") : `${props.playbackRate}x`;
  const heightOfLevel = props.levels[props.level];
  const qualityDisplay =
    props.level === -1 || heightOfLevel === undefined ? t("Auto") : `${heightOfLevel}p`;
  const modeDisplay =
    props.streamingMode === "direct"
      ? t("Direct")
      : props.streamingMode === "remux"
        ? t("Direct (Remux)")
        : props.streamingMode === "hls_copy"
          ? t("Direct (HLS)")
          : props.streamingMode === "transcode"
            ? t("Transcoding")
            : null;

  const volumeIcon =
    props.muted || props.volume === 0 ? (
      <Hero name="speaker-x-mark" className="w-5 h-5" />
    ) : props.volume > 50 ? (
      <Hero name="speaker-wave" className="w-5 h-5" />
    ) : (
      <Hero name="speaker-wave" className="w-5 h-5 opacity-70" />
    );

  return (
    <div
      className={`controls absolute bottom-0 left-0 right-0 bg-gradient-to-t from-black/80 to-transparent px-4 pb-4 pt-12 transition-opacity duration-300 ${props.visible ? "" : "pointer-events-none opacity-0"}`}
    >
      <div className="progress-container mb-4 group cursor-pointer">
        <input
          type="range"
          min="0"
          max="100"
          step="0.1"
          value={percent}
          onChange={(e) => props.onSeekPercent(Number(e.target.value))}
          className="progress-bar range range-xs range-primary w-full opacity-80 hover:opacity-100 transition-opacity"
        />
      </div>

      <div className="flex items-center gap-1">
        <button
          type="button"
          onClick={props.onTogglePlay}
          className={`${GHOST_BUTTON} text-white/90 hover:text-white`}
          aria-label={t("Play/Pause")}
        >
          {props.playing ? (
            <SolidIcon d={PAUSE_D} className="w-7 h-7" />
          ) : (
            <SolidIcon d={PLAY_D} className="w-7 h-7" />
          )}
        </button>

        <button
          type="button"
          onClick={() => props.onSkip(-10)}
          className={`${GHOST_BUTTON} text-white/80`}
          aria-label={t("Skip backward 10 seconds")}
        >
          <SkipIcon forward={false} />
        </button>

        <button
          type="button"
          onClick={() => props.onSkip(10)}
          className={`${GHOST_BUTTON} text-white/80`}
          aria-label={t("Skip forward 10 seconds")}
        >
          <SkipIcon forward />
        </button>

        <div className="hidden md:flex items-center gap-1 ml-2">
          <button
            type="button"
            onClick={props.onToggleMute}
            className={`${GHOST_BUTTON} text-white/80`}
            aria-label={t("Mute/Unmute")}
          >
            {volumeIcon}
          </button>
          <input
            type="range"
            min="0"
            max="100"
            value={props.volume}
            onChange={(e) => props.onVolume(Number(e.target.value))}
            className="volume-slider range range-xs range-primary w-20 opacity-70 hover:opacity-100 transition-opacity"
          />
        </div>

        <div className="text-white/80 text-sm font-medium ml-3 hidden sm:block tabular-nums">
          <span>{formatTime(props.currentTime)}</span> <span className="mx-1 text-white/50">/</span>{" "}
          <span className="text-white/60">{formatTime(props.duration)}</span>
        </div>

        {modeDisplay && (
          <div className="hidden sm:flex items-center ml-3">
            <span
              className={`badge badge-sm badge-soft font-medium ${props.streamingMode === "transcode" ? "badge-warning" : "badge-success"}`}
            >
              {modeDisplay}
            </span>
          </div>
        )}

        <div className="flex-1" />

        <div className="settings-container relative">
          <button
            type="button"
            onClick={() => (settingsOpen ? closeSettings() : setSettingsOpen(true))}
            className={`${GHOST_BUTTON} text-white/80`}
            aria-label={t("Settings")}
          >
            <Hero name="cog-6-tooth" className="w-5 h-5" />
          </button>

          {settingsOpen && (
            <div className="absolute bottom-full right-0 mb-2">
              {menu === null && (
                <ul className="menu menu-sm w-48 bg-neutral/95 text-neutral-content backdrop-blur-sm rounded-box shadow-xl">
                  <li>
                    <button
                      type="button"
                      onClick={() => setMenu("speed")}
                      className="justify-between"
                    >
                      <span>{t("Speed")}</span>
                      <span className="flex items-center gap-2 text-neutral-content/60">
                        <span>{speedDisplay}</span>
                        <Hero name="chevron-right" className="w-4 h-4" />
                      </span>
                    </button>
                  </li>
                  {props.levels.length > 0 && (
                    <li>
                      <button
                        type="button"
                        onClick={() => setMenu("quality")}
                        className="justify-between"
                      >
                        <span>{t("Quality")}</span>
                        <span className="flex items-center gap-2 text-neutral-content/60">
                          <span>{qualityDisplay}</span>
                          <Hero name="chevron-right" className="w-4 h-4" />
                        </span>
                      </button>
                    </li>
                  )}
                </ul>
              )}

              {menu === "speed" && (
                <ul className="menu menu-sm w-48 max-h-60 flex-nowrap overflow-y-auto bg-neutral/95 text-neutral-content backdrop-blur-sm rounded-box shadow-xl">
                  <BackRow label={t("Speed")} onBack={() => setMenu(null)} />
                  {SPEEDS.map((speed) => (
                    <li key={speed}>
                      <button
                        type="button"
                        onClick={() => {
                          props.onSpeed(speed);
                          closeSettings();
                        }}
                        className="justify-between"
                      >
                        <span>{speed === 1 ? t("Normal") : `${speed}x`}</span>
                        {Math.abs(props.playbackRate - speed) < 0.01 && (
                          <Hero name="check" className="w-4 h-4 text-primary" />
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              )}

              {menu === "quality" && (
                <ul className="menu menu-sm w-48 max-h-60 flex-nowrap overflow-y-auto bg-neutral/95 text-neutral-content backdrop-blur-sm rounded-box shadow-xl">
                  <BackRow label={t("Quality")} onBack={() => setMenu(null)} />
                  <li>
                    <button
                      type="button"
                      onClick={() => {
                        props.onQuality(-1);
                        closeSettings();
                      }}
                      className="justify-between"
                    >
                      <span>{t("Auto")}</span>
                      {props.level === -1 && <Hero name="check" className="w-4 h-4 text-primary" />}
                    </button>
                  </li>
                  {props.levels.map((height, index) => (
                    // biome-ignore lint/suspicious/noArrayIndexKey: the level index is the HLS level id passed to onQuality; heights can repeat
                    <li key={index}>
                      <button
                        type="button"
                        onClick={() => {
                          props.onQuality(index);
                          closeSettings();
                        }}
                        className="justify-between"
                      >
                        <span>{height}p</span>
                        {props.level === index && (
                          <Hero name="check" className="w-4 h-4 text-primary" />
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </div>

        <button
          type="button"
          onClick={props.onToggleFullscreen}
          className={`${GHOST_BUTTON} text-white/80`}
          aria-label={t("Toggle Fullscreen")}
        >
          {props.isFullscreen ? (
            <Hero name="arrows-pointing-in" className="w-5 h-5" />
          ) : (
            <Hero name="arrows-pointing-out" className="w-5 h-5" />
          )}
        </button>
      </div>
    </div>
  );
}

/** `settings_back_row`: the first row of a submenu, back to the main menu. */
function BackRow({ label, onBack }: { label: string; onBack: () => void }) {
  return (
    <li className="border-b border-neutral-content/10 mb-1">
      <button type="button" onClick={onBack} className="font-medium">
        <Hero name="chevron-left" className="w-4 h-4" />
        {label}
      </button>
    </li>
  );
}

const SKIP_BUTTON =
  "btn btn-sm btn-ghost text-white bg-white/20 hover:bg-white/30 backdrop-blur-sm border-white/20";

/** The Skip Intro / Skip Credits buttons. */
export function SkipButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <div className="absolute bottom-24 right-4 z-20">
      <button type="button" onClick={onClick} className={SKIP_BUTTON}>
        {label}
      </button>
    </div>
  );
}

/** The Up Next card with its autoplay countdown. */
export function UpNextCard({
  next,
  posterSrc,
  countdown,
  onPlay,
  onCancel,
}: {
  next: NextEpisode;
  posterSrc: string | null;
  /** Seconds left and the share of the 15 s still to run; null while not counting. */
  countdown: { seconds: number; percent: number } | null;
  onPlay: () => void;
  onCancel: () => void;
}) {
  const t = useT();
  return (
    <div className="absolute bottom-24 right-4 z-20">
      <div className="bg-neutral/95 backdrop-blur-sm rounded-box overflow-hidden max-w-xs shadow-2xl">
        <div className="next-episode-info p-4 flex gap-3">
          <div className="next-episode-poster flex-shrink-0 w-20 h-28 bg-white/10 rounded-lg overflow-hidden">
            {posterSrc && <img src={posterSrc} alt="" className="w-full h-full object-cover" />}
          </div>
          <div className="flex-1 min-w-0">
            <p className="text-xs text-white/50 font-medium uppercase tracking-wider mb-1">
              {t("Up Next")}
            </p>
            <h3 className="next-episode-title text-sm font-medium text-white mb-1 line-clamp-2">
              {next.title ?? ""}
            </h3>
            <p className="next-episode-number text-xs text-white/60">{`S${next.seasonNumber}E${next.episodeNumber}`}</p>
          </div>
        </div>

        <div className="px-4 pb-4 flex gap-2">
          <button
            type="button"
            onClick={onPlay}
            className="next-episode-play-btn flex-1 px-4 py-2 text-sm font-medium text-white bg-primary hover:bg-primary/90 rounded-lg transition-colors"
          >
            {t("Play Now")}
          </button>
          <button
            type="button"
            onClick={onCancel}
            className="next-episode-cancel-btn px-3 py-2 text-sm text-white/70 hover:text-white hover:bg-white/10 rounded-lg transition-colors"
          >
            {t("Cancel")}
          </button>
        </div>

        {countdown && (
          <div className="px-4 pb-3">
            <div className="flex items-center justify-between text-xs text-white/60 mb-2">
              <span>{t("Playing in")}</span>
              <span className="countdown-time text-white/80">{`${countdown.seconds}s`}</span>
            </div>
            <div className="countdown-progress-bar w-full h-0.5 bg-white/20 rounded-full overflow-hidden">
              <div
                style={{ width: `${countdown.percent}%` }}
                className="countdown-progress h-full bg-primary transition-all duration-100 ease-linear"
              />
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
