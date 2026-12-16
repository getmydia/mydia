import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useParams, useRouter } from "@tanstack/react-router";
import Hls from "hls.js";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import { NotFound } from "../../app/NotFound";
import { useT } from "../../i18n";
import { libraryKey } from "../library/ListingPage";
import {
  PROGRESS_INTERVAL_MS,
  pickCandidate,
  progressBody,
  resumePosition,
  shouldSaveProgress,
} from "./playback";
import {
  type Candidate,
  type PlayType,
  candidatesQuery,
  hlsSessionQuery,
  isPlayType,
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
      const init = { params: { path: { id } }, body: progressBody(v.position, v.duration), keepalive: v.keepalive };
      const { error } =
        type === "movie"
          ? await api.POST("/api/v1/playback/movie/{id}", init)
          : await api.POST("/api/v1/playback/episode/{id}", init);
      if (error) throw new Error("could not save the progress", { cause: error });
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

function Player({ type, id }: { type: PlayType; id: string }) {
  const t = useT();
  const router = useRouter();
  const videoRef = useRef<HTMLVideoElement>(null);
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
    if (!list) return;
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
  const knownDuration = candidates.data?.metadata.duration ?? session.data?.duration ?? null;

  const state = useRef({ lastSaved: 0, resumed: false, timer: null as ReturnType<typeof setInterval> | null });
  const durationOf = (video: HTMLVideoElement) =>
    Number.isFinite(video.duration) && video.duration > 0 ? video.duration : (knownDuration ?? 0);
  const saveNow = (video: HTMLVideoElement, keepalive = false) => {
    const duration = durationOf(video);
    if (duration <= 0 || video.currentTime <= 0 || !state.current.resumed) return;
    state.current.lastSaved = video.currentTime;
    save.mutate({ position: video.currentTime, duration, keepalive });
  };
  // The handlers below are re-created each render; the effects read the latest.
  const saveRef = useRef(saveNow);
  saveRef.current = saveNow;

  // Attach the source: hls.js for HLS strategies, else the element itself.
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !source || savedPosition === undefined) return;
    state.current.resumed = false;
    state.current.lastSaved = 0;
    startPosition.current = savedPosition;
    let player: Hls | null = null;
    const sessionId = hls ? sessionIdOf(source) : null;
    if (sessionId) {
      const pending = pendingTerminations.get(sessionId);
      if (pending) clearTimeout(pending);
      pendingTerminations.delete(sessionId);
    }
    if (hls && Hls.isSupported()) {
      player = new Hls({ enableWorker: true, lowLatencyMode: false });
      player.loadSource(source);
      player.attachMedia(video);
      player.on(Hls.Events.ERROR, (_event, data) => {
        if (!data.fatal) return;
        if (data.type === Hls.ErrorTypes.NETWORK_ERROR) player?.startLoad();
        else if (data.type === Hls.ErrorTypes.MEDIA_ERROR) player?.recoverMediaError();
        else {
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
  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    const stop = () => {
      if (state.current.timer) clearInterval(state.current.timer);
      state.current.timer = null;
    };
    const onPlay = () => {
      stop();
      state.current.timer = setInterval(() => {
        if (!video.paused && shouldSaveProgress(video.currentTime, state.current.lastSaved)) saveRef.current(video);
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

  // Seek to the saved position once, when the video can play (`canplay`).
  const onCanPlay = (video: HTMLVideoElement) => {
    if (state.current.resumed) return;
    const duration = durationOf(video);
    if (duration <= 0) return;
    state.current.resumed = true;
    const position = resumePosition(startPosition.current, duration);
    if (position > 0) video.currentTime = position;
    setReady(true);
    void video.play().catch(() => undefined);
  };

  const error =
    failure ??
    (candidates.isError || session.isError ? t("Failed to load video. Please try again.") : null) ??
    (candidate === null ? t("This video format is not supported by your browser.") : null);
  const loading = !error && !ready;

  return (
    <div className="mx-auto max-w-6xl space-y-3">
      <div className="flex items-center gap-3">
        <button type="button" className="btn btn-sm btn-ghost" onClick={() => router.history.back()}>
          {t("Back")}
        </button>
        {candidate && <ModeBadge strategy={candidate.strategy} />}
      </div>
      <div className="relative aspect-video overflow-hidden rounded-box bg-black">
        <video
          ref={videoRef}
          id="video-player"
          className="h-full w-full"
          controls
          autoPlay
          playsInline
          onCanPlay={(e) => onCanPlay(e.currentTarget)}
          onError={(e) => setFailure(mediaErrorText(t, e.currentTarget))}
        />
        {loading && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
            <span className="loading loading-spinner loading-lg text-white" role="status" aria-label={t("Loading...")} />
          </div>
        )}
        {error && (
          <div className="absolute inset-0 flex items-center justify-center p-4">
            <div role="alert" className="alert alert-error">
              <span>{error}</span>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function ModeBadge({ strategy }: { strategy: Candidate["strategy"] }) {
  const t = useT();
  const label =
    strategy === "DIRECT_PLAY"
      ? t.pt("playback mode", "Direct Play")
      : strategy === "REMUX"
        ? t.pt("playback mode", "Remux")
        : strategy === "TRANSCODE"
          ? t.pt("playback mode", "Transcode")
          : null;
  return label ? <span className="badge badge-ghost">{label}</span> : null;
}

/** `/play/:type/:id`, `playback_live/show.ex`: the browser player for a movie or an episode. */
export function PlayPage() {
  const { type, id } = useParams({ strict: false }) as { type?: string; id?: string };
  if (!isPlayType(type) || !id) return <NotFound />;
  return <Player key={`${type}:${id}`} type={type} id={id} />;
}
