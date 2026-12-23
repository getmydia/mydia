import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams, useRouter } from "@tanstack/react-router";
import Hls from "hls.js";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { stillUrl } from "../../app/media";
import { NotFound } from "../../app/NotFound";
import { useT } from "../../i18n";
import { libraryKey } from "../library/ListingPage";
import { Hero } from "../system/admin/Hero";
import {
  type NextEpisode,
  PlayerControls,
  SkipButton,
  type StreamingMode,
  UpNextCard,
} from "./PlayerControls";
import {
  PROGRESS_INTERVAL_MS,
  pickCandidate,
  progressBody,
  resumePosition,
  shouldSaveProgress,
} from "./playback";
import {
  type Candidate,
  candidatesQuery,
  episodeContextQuery,
  hlsSessionQuery,
  isPlayType,
  type PlayType,
  playbackKey,
  progressQuery,
  streamPath,
} from "./queries";

const HLS_STRATEGIES = ["HLS_COPY", "TRANSCODE"];

/** A termination waits a moment so a remount (React's dev double-invoke) can keep the session. */
const TERMINATE_DELAY_MS = 2_000;
const pendingTerminations = new Map<string, ReturnType<typeof setTimeout>>();

const sessionIdOf = (hlsUrl: string) => /\/hls\/([^/]+)\//.exec(hlsUrl)?.[1] ?? null;

/** Saves progress (`saveProgress`); a failure only costs a position, so it is not reported. */
function useProgressSaver(type: PlayType, id: string) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async (v: { position: number; duration: number; keepalive?: boolean }) => {
      const init = {
        params: { path: { id } },
        body: progressBody(v.position, v.duration),
        keepalive: v.keepalive,
      };
      const { error } =
        type === "movie"
          ? await api.POST("/api/v1/playback/movie/{id}", init)
          : await api.POST("/api/v1/playback/episode/{id}", init);
      if (error) {
        throw new Error("could not save the progress", { cause: error });
      }
    },
    // Bars on the detail page and the listing follow what was just watched.
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: playbackKey });
      void queryClient.invalidateQueries({ queryKey: libraryKey });
    },
  });
}

function useHlsTermination() {
  return useMutation({
    mutationFn: async (sessionId: string) => {
      await api.DELETE("/api/v1/hls/{session_id}", { params: { path: { session_id: sessionId } } });
    },
  });
}

function mediaErrorText(t: ReturnType<typeof useT>, video: HTMLVideoElement): string {
  switch (video.error?.code) {
    case MediaError.MEDIA_ERR_ABORTED:
      return t("Video playback aborted");
    case MediaError.MEDIA_ERR_NETWORK:
      return t("Network error loading video");
    case MediaError.MEDIA_ERR_DECODE:
      return t("Video decoding error");
    case MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED:
      return t("Video format not supported");
    default:
      return t("Failed to load video");
  }
}

type Detail = components["schemas"]["LibraryMediaDetail"];

const detailQuery = (id: string) => ({
  queryKey: [...libraryKey, "item", id] as const,
  queryFn: async (): Promise<Detail | null> => {
    const { data, error, response } = await api.GET("/api/v1/library/items/{id}", {
      params: { path: { id } },
    });
    if (response.status === 404) {
      return null;
    }
    if (error || !data) {
      throw new Error("could not load the media item", { cause: error });
    }
    return data;
  },
});

/** What `PlaybackLive.Show` assigns besides the ids: the back link, titles, skip marks and next episode. */
type PlayInfo = {
  backId: string;
  title: string;
  subtitle: string;
  /** `page_title`, "Playing: …". */
  playing: string;
  next: NextEpisode | null;
  introStart: number | null;
  introEnd: number | null;
  creditsStart: number | null;
};

/** `get_subtitle("movie", …)`: the year and the runtime, "2021 • 2h 10m". */
function movieSubtitle(item: Detail): string {
  const parts: string[] = [];
  if (item.year) {
    parts.push(String(item.year));
  }
  const runtime = item.runtime ?? 0;
  if (runtime > 0) {
    const hours = Math.floor(runtime / 60);
    const minutes = runtime % 60;
    parts.push(
      hours > 0 && minutes > 0 ? `${hours}h ${minutes}m` : hours > 0 ? `${hours}h` : `${minutes}m`,
    );
  }
  return parts.join(" • ");
}

type PlayLookup = { state: "loading" } | { state: "missing" } | { state: "ready"; info: PlayInfo };

/** The movie, or the episode with its show, behind `/play/:type/:id`. */
function usePlayInfo(type: PlayType, id: string): PlayLookup {
  const movie = useQuery({ ...detailQuery(id), enabled: type === "movie" });
  const context = useQuery({ ...episodeContextQuery(id), enabled: type === "episode" });
  const showId = context.data?.media_item_id;
  const show = useQuery({ ...detailQuery(showId ?? ""), enabled: type === "episode" && !!showId });

  if (type === "movie") {
    if (movie.isPending && !movie.isError) {
      return { state: "loading" };
    }
    const item = movie.data;
    if (!item) {
      return { state: "missing" };
    }
    return {
      state: "ready",
      info: {
        backId: item.id,
        title: item.title,
        subtitle: movieSubtitle(item),
        playing: item.title,
        next: null,
        introStart: null,
        introEnd: null,
        creditsStart: null,
      },
    };
  }
  if (context.data === null) {
    return { state: "missing" };
  }
  if (!context.data || !show.data) {
    return show.isError || context.isError ? { state: "missing" } : { state: "loading" };
  }
  const item = show.data;
  const episodes = item.seasons
    .flatMap((season) => season.episodes)
    .sort((a, b) => a.season_number - b.season_number || a.episode_number - b.episode_number);
  const index = episodes.findIndex((episode) => episode.id === id);
  const episode = episodes[index];
  if (!episode) {
    return { state: "missing" };
  }
  const label = `S${episode.season_number}E${episode.episode_number}`;
  const upcoming = episodes[index + 1];
  return {
    state: "ready",
    info: {
      backId: item.id,
      title: item.title,
      subtitle: episode.title ? `${episode.title} - ${label}` : label,
      playing: `${item.title} - ${label}`,
      next: upcoming
        ? {
            id: upcoming.id,
            title: upcoming.title ?? null,
            seasonNumber: upcoming.season_number,
            episodeNumber: upcoming.episode_number,
            // SIMPLIFIED(page:/play/:type/:id): the show's poster stands in for the episode's still Elixir prefers.
            posterPath: item.poster_path,
          }
        : null,
      introStart: context.data.intro_start ?? null,
      introEnd: context.data.intro_end ?? null,
      creditsStart: context.data.credits_start ?? null,
    },
  };
}

const MODE_OF_STRATEGY: Record<string, StreamingMode> = {
  DIRECT_PLAY: "direct",
  REMUX: "remux",
  HLS_COPY: "hls_copy",
  TRANSCODE: "transcode",
};

/** The autoplay countdown before the next episode starts (`autoplayCountdownSeconds`). */
const COUNTDOWN_SECONDS = 15;
const CONTROLS_HIDE_MS = 3_000;
const VOLUME_KEY = "videoPlayerVolume";
const SPEED_KEY = "videoPlayerSpeed";

function Player({ type, id, info }: { type: PlayType; id: string; info: PlayInfo | null }) {
  const t = useT();
  const router = useRouter();
  const videoRef = useRef<HTMLVideoElement>(null);
  const frameRef = useRef<HTMLDivElement>(null);
  const hlsRef = useRef<Hls | null>(null);
  // Fresh on every visit: resuming from a position cached before the last watch would rewind it.
  const fresh = { gcTime: 0, staleTime: 0 } as const;
  const progress = useQuery({ ...progressQuery(type, id), ...fresh });
  const candidates = useQuery({ ...candidatesQuery(type, id), ...fresh, staleTime: Infinity });
  const save = useProgressSaver(type, id);
  const terminate = useHlsTermination();

  const [candidate, setCandidate] = useState<Candidate | null | undefined>(undefined);
  const [failure, setFailure] = useState<string | null>(null);
  const [ready, setReady] = useState(false);

  // The first candidate this browser can play, once the server's list is in.
  const list = candidates.data?.candidates;
  useEffect(() => {
    if (!list) {
      return;
    }
    let cancelled = false;
    void pickCandidate(list).then((picked) => !cancelled && setCandidate(picked));
    return () => {
      cancelled = true;
    };
  }, [list]);

  const hls = HLS_STRATEGIES.includes(candidate?.strategy ?? "");
  const session = useQuery({
    ...hlsSessionQuery(type, id, candidate?.strategy ?? ""),
    ...fresh,
    staleTime: Infinity,
    enabled: hls,
  });

  const source = !candidate
    ? null
    : hls
      ? (session.data?.hls_url ?? null)
      : streamPath(type, id, candidate.strategy);
  // Resume needs the saved position before anything plays. Taken once, from a
  // fetch that finished on this visit: a cached value predates the last watch,
  // and the saves made while playing refetch the query.
  const [savedPosition, setSavedPosition] = useState<number | undefined>(undefined);
  useEffect(() => {
    if (savedPosition === undefined && progress.data && !progress.isFetching) {
      setSavedPosition(progress.data.position_seconds);
    }
  }, [savedPosition, progress.data, progress.isFetching]);
  const startPosition = useRef(0);
  // SIMPLIFIED(page:/play/:type/:id): the known duration is the candidates' metadata, not the first media file's ffprobe duration.
  const knownDuration = candidates.data?.metadata.duration ?? session.data?.duration ?? null;

  // The control bar's state, `videoPlayer()` in Elixir's Alpine component.
  const [playing, setPlaying] = useState(false);
  const [buffering, setBuffering] = useState(false);
  const [hasMetadata, setHasMetadata] = useState(false);
  const [browserDuration, setBrowserDuration] = useState<number | null>(null);
  const [currentTime, setCurrentTime] = useState(0);
  const [muted, setMuted] = useState(false);
  const [volume, setVolume] = useState(100);
  const [playbackRate, setPlaybackRate] = useState(1);
  const [controlsVisible, setControlsVisible] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [levels, setLevels] = useState<number[]>([]);
  const [level, setLevel] = useState(-1);
  // The unmute-on-first-interaction rule: until then the element's own muted autoplay state is not shown.
  const interacted = useRef(false);

  // A known duration keeps the browser's progressive one from replacing it (unless within 1%).
  const duration =
    knownDuration && knownDuration > 0
      ? browserDuration && Math.abs(browserDuration - knownDuration) / knownDuration < 0.01
        ? browserDuration
        : knownDuration
      : (browserDuration ?? 0);

  const state = useRef({
    lastSaved: 0,
    resumed: false,
    timer: null as ReturnType<typeof setInterval> | null,
  });
  const durationOf = (video: HTMLVideoElement) =>
    Number.isFinite(video.duration) && video.duration > 0 ? video.duration : (knownDuration ?? 0);
  const saveNow = (video: HTMLVideoElement, keepalive = false) => {
    const duration = durationOf(video);
    if (duration <= 0 || video.currentTime <= 0 || !state.current.resumed) {
      return;
    }
    state.current.lastSaved = video.currentTime;
    save.mutate({ position: video.currentTime, duration, keepalive });
  };
  // The handlers below are re-created each render; the effects read the latest.
  const saveRef = useRef(saveNow);
  saveRef.current = saveNow;

  // Attach the source: hls.js for HLS strategies, else the element itself.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new source (or the saved position arriving) restarts playback
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !source || savedPosition === undefined) {
      return;
    }
    state.current.resumed = false;
    state.current.lastSaved = 0;
    startPosition.current = savedPosition;
    let player: Hls | null = null;
    const sessionId = hls ? sessionIdOf(source) : null;
    if (sessionId) {
      const pending = pendingTerminations.get(sessionId);
      if (pending) {
        clearTimeout(pending);
      }
      pendingTerminations.delete(sessionId);
    }
    if (hls && Hls.isSupported()) {
      player = new Hls({ enableWorker: true, lowLatencyMode: false });
      hlsRef.current = player;
      player.loadSource(source);
      player.attachMedia(video);
      player.on(Hls.Events.MANIFEST_PARSED, () => {
        setLevels((player?.levels ?? []).map((l) => l.height));
        setLevel(-1);
      });
      player.on(Hls.Events.ERROR, (_event, data) => {
        if (!data.fatal) {
          return;
        }
        if (data.type === Hls.ErrorTypes.NETWORK_ERROR) {
          player?.startLoad();
        } else if (data.type === Hls.ErrorTypes.MEDIA_ERROR) {
          player?.recoverMediaError();
        } else {
          setFailure(t("Fatal error playing video"));
          player?.destroy();
        }
      });
    } else if (hls && !video.canPlayType("application/vnd.apple.mpegurl")) {
      setFailure(t("HLS playback not supported in this browser"));
    } else {
      video.src = source;
    }
    return () => {
      player?.destroy();
      hlsRef.current = null;
      video.removeAttribute("src");
      if (sessionId) {
        pendingTerminations.set(
          sessionId,
          setTimeout(() => {
            pendingTerminations.delete(sessionId);
            terminate.mutate(sessionId);
          }, TERMINATE_DELAY_MS),
        );
      }
    };
    // Only a new source (or the saved position arriving) restarts playback.
  }, [source, hls, savedPosition === undefined]);

  // Progress: every 10 s while playing, on pause and end, and when leaving the page.
  // biome-ignore lint/correctness/useExhaustiveDependencies: listeners attach once per source; the handlers read live state through refs
  useEffect(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    const stop = () => {
      if (state.current.timer) {
        clearInterval(state.current.timer);
      }
      state.current.timer = null;
    };
    const onPlay = () => {
      stop();
      state.current.timer = setInterval(() => {
        if (!video.paused && shouldSaveProgress(video.currentTime, state.current.lastSaved)) {
          saveRef.current(video);
        }
      }, PROGRESS_INTERVAL_MS);
    };
    const onPause = () => {
      stop();
      saveRef.current(video);
    };
    const onEnded = () => {
      stop();
      const duration = durationOf(video);
      if (duration > 0 && state.current.resumed) {
        state.current.lastSaved = duration;
        save.mutate({ position: duration, duration });
      }
    };
    const onUnload = () => saveRef.current(video, true);
    video.addEventListener("play", onPlay);
    video.addEventListener("pause", onPause);
    video.addEventListener("ended", onEnded);
    window.addEventListener("beforeunload", onUnload);
    return () => {
      video.removeEventListener("play", onPlay);
      video.removeEventListener("pause", onPause);
      video.removeEventListener("ended", onEnded);
      window.removeEventListener("beforeunload", onUnload);
      stop();
      saveRef.current(video, true);
    };
    // The handlers read the latest values through refs.
  }, []);

  // Autoplay starts muted (as browsers require); the saved volume and speed come back from localStorage.
  useEffect(() => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    const savedVolume = Number(localStorage.getItem(VOLUME_KEY));
    if (localStorage.getItem(VOLUME_KEY) !== null && Number.isFinite(savedVolume)) {
      video.volume = Math.min(1, Math.max(0, savedVolume / 100));
      setVolume(savedVolume);
    }
    const savedSpeed = Number(localStorage.getItem(SPEED_KEY));
    if (localStorage.getItem(SPEED_KEY) !== null && savedSpeed > 0) {
      video.playbackRate = savedSpeed;
      setPlaybackRate(savedSpeed);
    }
  }, []);

  // Seek to the saved position once, when the video can play (`canplay`).
  const onCanPlay = (video: HTMLVideoElement) => {
    if (state.current.resumed) {
      return;
    }
    const duration = durationOf(video);
    if (duration <= 0) {
      return;
    }
    state.current.resumed = true;
    const position = resumePosition(startPosition.current, duration);
    if (position > 0) {
      video.currentTime = position;
    }
    setReady(true);
    void video.play().catch(() => undefined);
  };

  // === Control bar actions ===
  const withVideo = (action: (video: HTMLVideoElement) => void) => () => {
    const video = videoRef.current;
    if (video) {
      action(video);
    }
  };
  const togglePlay = () => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    interacted.current = true;
    // Unmute on the first interaction when the autoplay started muted.
    if (video.muted && !video.paused) {
      video.muted = false;
      setMuted(false);
    }
    if (video.paused) {
      void video.play().catch(() => undefined);
    } else {
      video.pause();
    }
  };
  const skip = (seconds: number) => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    if (seconds > 0) {
      if (hasMetadata) {
        video.currentTime = Math.min(video.currentTime + seconds, duration);
      }
    } else {
      video.currentTime = Math.max(video.currentTime + seconds, 0);
    }
  };
  const toggleMute = withVideo((video) => {
    interacted.current = true;
    video.muted = !video.muted;
    setMuted(video.muted);
  });
  const changeVolume = (value: number) => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    interacted.current = true;
    setVolume(value);
    video.volume = value / 100;
    video.muted = value === 0;
    setMuted(value === 0);
    localStorage.setItem(VOLUME_KEY, String(value));
  };
  const seekPercent = (value: number) => {
    const video = videoRef.current;
    if (video && hasMetadata && duration) {
      video.currentTime = (value / 100) * duration;
    }
  };
  const changeSpeed = (speed: number) => {
    const video = videoRef.current;
    if (!video) {
      return;
    }
    video.playbackRate = speed;
    setPlaybackRate(speed);
    localStorage.setItem(SPEED_KEY, String(speed));
  };
  const changeQuality = (next: number) => {
    if (hlsRef.current) {
      hlsRef.current.currentLevel = next;
    }
    setLevel(next);
  };
  const toggleFullscreen = () => {
    if (!document.fullscreenElement) {
      void frameRef.current?.requestFullscreen?.().catch(() => undefined);
    } else {
      void document.exitFullscreen();
    }
  };
  useEffect(() => {
    const onChange = () => setIsFullscreen(!!document.fullscreenElement);
    document.addEventListener("fullscreenchange", onChange);
    return () => document.removeEventListener("fullscreenchange", onChange);
  }, []);

  // Controls hide after three seconds of playing without the pointer moving.
  const hideTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const clearHide = () => {
    if (hideTimer.current) {
      clearTimeout(hideTimer.current);
    }
    hideTimer.current = null;
  };
  const resetHide = (isPlaying: boolean) => {
    clearHide();
    if (isPlaying) {
      hideTimer.current = setTimeout(() => setControlsVisible(false), CONTROLS_HIDE_MS);
    }
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: clear the hide timer on unmount only
  useEffect(() => clearHide, []);

  // === TV show features ===
  const next = info?.next ?? null;
  const [introVisible, setIntroVisible] = useState(false);
  const [creditsVisible, setCreditsVisible] = useState(false);
  const [nextVisible, setNextVisible] = useState(false);
  const shownNext = useRef(false);
  const [countdownStart, setCountdownStart] = useState<number | null>(null);
  const [countdownLeft, setCountdownLeft] = useState(COUNTDOWN_SECONDS);

  const playNext = () => {
    if (!next) {
      return;
    }
    const video = videoRef.current;
    if (video) {
      saveRef.current(video);
    }
    void router.navigate({ to: "/play/$type/$id", params: { type: "episode", id: next.id } });
  };
  const cancelNext = () => {
    setCountdownStart(null);
    setNextVisible(false);
  };

  const checkShowFeatures = (video: HTMLVideoElement) => {
    if (type !== "episode" || !info || !video.duration) {
      return;
    }
    const time = video.currentTime;
    if (info.introStart !== null && info.introEnd !== null) {
      setIntroVisible(time >= info.introStart && time < info.introEnd);
    }
    if (info.creditsStart !== null) {
      setCreditsVisible(time >= info.creditsStart);
    }
    if (next && !shownNext.current) {
      const pastCredits = info.creditsStart !== null && time >= info.creditsStart;
      if ((time / video.duration) * 100 > 90 || pastCredits) {
        shownNext.current = true;
        setNextVisible(true);
      }
    }
  };
  const skipIntro = () => {
    const video = videoRef.current;
    if (video && info?.introEnd != null) {
      video.currentTime = info.introEnd;
      setIntroVisible(false);
    }
  };
  const skipCredits = () => {
    const video = videoRef.current;
    if (next) {
      playNext();
    } else if (video) {
      video.currentTime = video.duration;
    }
    setCreditsVisible(false);
  };
  // The countdown to the next episode starts when the video ends.
  // biome-ignore lint/correctness/useExhaustiveDependencies: the countdown restarts only when it starts again
  useEffect(() => {
    if (countdownStart === null) {
      return;
    }
    const tick = setInterval(() => {
      const left = Math.max(0, COUNTDOWN_SECONDS * 1000 - (Date.now() - countdownStart));
      setCountdownLeft(Math.ceil(left / 1000));
      if (left <= 0) {
        clearInterval(tick);
        setCountdownStart(null);
        playNext();
      }
    }, 100);
    return () => clearInterval(tick);
  }, [countdownStart]);

  // Keyboard shortcuts.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) {
        return;
      }
      const video = videoRef.current;
      if (!video || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }
      switch (event.key) {
        case " ":
        case "k":
          event.preventDefault();
          togglePlay();
          break;
        case "ArrowLeft":
          skip(-10);
          break;
        case "ArrowRight":
          skip(10);
          break;
        case "ArrowUp":
          event.preventDefault();
          changeVolume(Math.min(100, Math.round(video.volume * 100) + 10));
          break;
        case "ArrowDown":
          event.preventDefault();
          changeVolume(Math.max(0, Math.round(video.volume * 100) - 10));
          break;
        case "m":
          toggleMute();
          break;
        case "f":
          toggleFullscreen();
          break;
        default:
          return;
      }
      setControlsVisible(true);
      resetHide(!video.paused);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const error =
    failure ??
    (candidates.isError || session.isError ? t("Failed to load video. Please try again.") : null) ??
    (candidate === null ? t("This video format is not supported by your browser.") : null);
  const loading = !error && (!ready || buffering);
  const countdown =
    countdownStart === null
      ? null
      : {
          seconds: countdownLeft,
          percent: Math.min(100, (countdownLeft / COUNTDOWN_SECONDS) * 100),
        };

  return (
    <div className="flex-1 flex items-center justify-center">
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div
        ref={frameRef}
        id={`video-player-${type}-${id}`}
        className={`relative bg-black rounded-lg overflow-hidden flex items-center justify-center w-full h-full ${controlsVisible ? "" : "cursor-none"}`}
        onMouseMove={() => {
          setControlsVisible(true);
          resetHide(!!videoRef.current && !videoRef.current.paused);
        }}
      >
        <video
          ref={videoRef}
          id={`video-${type}-${id}`}
          className="w-full h-auto max-h-[80vh] bg-black object-contain"
          autoPlay
          muted
          preload="metadata"
          playsInline
          onClick={togglePlay}
          onCanPlay={(e) => onCanPlay(e.currentTarget)}
          onError={(e) => setFailure(mediaErrorText(t, e.currentTarget))}
          onPlay={() => {
            setPlaying(true);
            setBuffering(false);
            resetHide(true);
          }}
          onPause={() => {
            setPlaying(false);
            setControlsVisible(true);
            clearHide();
          }}
          onTimeUpdate={(e) => {
            setCurrentTime(e.currentTarget.currentTime);
            checkShowFeatures(e.currentTarget);
          }}
          onLoadedMetadata={(e) => {
            setHasMetadata(true);
            const d = e.currentTarget.duration;
            if (Number.isFinite(d) && d > 0) {
              setBrowserDuration(d);
            }
          }}
          onDurationChange={(e) => {
            const d = e.currentTarget.duration;
            if (Number.isFinite(d) && d > 0) {
              setBrowserDuration(d);
            }
          }}
          onVolumeChange={(e) => {
            if (!interacted.current) {
              return;
            }
            setMuted(e.currentTarget.muted);
            setVolume(e.currentTarget.volume * 100);
          }}
          onWaiting={() => setBuffering(true)}
          onPlaying={() => setBuffering(false)}
          onRateChange={(e) => setPlaybackRate(e.currentTarget.playbackRate)}
          onEnded={() => {
            if (next) {
              setCountdownStart(Date.now());
            }
          }}
        >
          {t("Your browser does not support video playback.")}
        </video>

        <PlayerControls
          visible={controlsVisible}
          playing={playing}
          muted={muted}
          volume={volume}
          currentTime={currentTime}
          duration={duration}
          playbackRate={playbackRate}
          isFullscreen={isFullscreen}
          streamingMode={candidate ? (MODE_OF_STRATEGY[candidate.strategy] ?? null) : null}
          levels={levels}
          level={level}
          onTogglePlay={togglePlay}
          onSkip={skip}
          onToggleMute={toggleMute}
          onVolume={changeVolume}
          onSeekPercent={seekPercent}
          onSpeed={changeSpeed}
          onQuality={changeQuality}
          onToggleFullscreen={toggleFullscreen}
        />

        {loading && (
          <div className="absolute inset-0 flex items-center justify-center bg-black/80 pointer-events-none z-10">
            <div className="flex flex-col items-center gap-3">
              <span
                className="loading loading-ring loading-lg text-white"
                role="status"
                aria-label={t("Loading...")}
              />
              <p className="text-white/80 text-sm">
                {buffering ? t("Buffering...") : t("Loading...")}
              </p>
            </div>
          </div>
        )}

        {error && (
          <div className="absolute inset-0 flex items-center justify-center bg-black/90 z-10">
            <div className="flex flex-col items-center gap-4 text-center px-6">
              <Hero name="exclamation-triangle" className="w-12 h-12 text-error/80" />
              <p role="alert" className="text-white/90 text-sm max-w-xs">
                {error}
              </p>
              <button type="button" className="btn btn-sm" onClick={() => window.location.reload()}>
                {t("Try Again")}
              </button>
            </div>
          </div>
        )}

        {introVisible && <SkipButton label={t("Skip Intro")} onClick={skipIntro} />}
        {creditsVisible && !nextVisible && (
          <SkipButton label={t("Skip Credits")} onClick={skipCredits} />
        )}
        {nextVisible && next && (
          <UpNextCard
            next={next}
            posterSrc={stillUrl(next.posterPath)}
            countdown={countdown}
            onPlay={playNext}
            onCancel={cancelNext}
          />
        )}
      </div>
    </div>
  );
}

/** `/play/:type/:id`, `playback_live/show.ex`: the immersive browser player for a movie or an episode. */
export function PlayPage() {
  const { type, id } = useParams({ strict: false }) as { type?: string; id?: string };
  if (!isPlayType(type) || !id) {
    return <NotFound />;
  }
  return <PlayScreen key={`${type}:${id}`} type={type} id={id} />;
}

function PlayScreen({ type, id }: { type: PlayType; id: string }) {
  const lookup = usePlayInfo(type, id);
  const info = lookup.state === "ready" ? lookup.info : null;
  useEffect(() => {
    // Elixir's `page_title` is not translated: "Playing: <title>".
    document.title = `Playing: ${info?.playing ?? ""} · Mydia`;
  }, [info?.playing]);
  if (lookup.state === "missing") {
    return <NotFound />;
  }
  return (
    <div className="fixed inset-0 bg-black flex flex-col">
      <div className="absolute top-0 left-0 right-0 z-10 bg-gradient-to-b from-black/80 to-transparent p-4 flex items-center gap-4">
        {info ? (
          <Link
            to="/media/$id"
            params={{ id: info.backId }}
            className="btn btn-ghost btn-circle text-white hover:bg-white/20"
          >
            <Hero name="arrow-left" className="w-6 h-6" />
          </Link>
        ) : (
          <span className="btn btn-ghost btn-circle text-white">
            <Hero name="arrow-left" className="w-6 h-6" />
          </span>
        )}
        <div className="flex-1 min-w-0">
          <h1 className="text-white text-lg font-semibold truncate">{info?.title}</h1>
          <p className="text-white/70 text-sm truncate">{info?.subtitle}</p>
        </div>
      </div>
      <Player type={type} id={id} info={info} />
    </div>
  );
}
