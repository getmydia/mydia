import type { components } from "../../api/schema";

/** What `assets/js/hooks/video_player.js` does around the `<video>`, minus the DOM. */

export type Candidate = components["schemas"]["Candidate"];

/** The hook saves every 10 s while playing (`startProgressTracking`). */
export const PROGRESS_INTERVAL_MS = 10_000;

/** Whether the browser can play `mime`: MediaCapabilities, then MSE, then `canPlayType` (`checkBrowserSupport`). */
export async function browserSupports(mime: string): Promise<boolean> {
  const capabilities = typeof navigator === "undefined" ? undefined : navigator.mediaCapabilities;
  if (capabilities) {
    try {
      const info = await capabilities.decodingInfo({
        type: "media-source",
        video: { contentType: mime, width: 1920, height: 1080, bitrate: 10_000_000, framerate: 30 },
      });
      if (info.supported) {
        return true;
      }
    } catch {
      // Not every browser accepts a combined codec string here; try the others.
    }
  }
  if (typeof MediaSource !== "undefined" && MediaSource.isTypeSupported?.(mime)) {
    return true;
  }
  try {
    const answer = document.createElement("video").canPlayType(mime);
    return answer === "probably" || answer === "maybe";
  } catch {
    return false;
  }
}

/**
 * The first candidate the browser can play, in the server's order
 * (`selectBestCandidate`). `TRANSCODE` is taken without probing: H.264 and AAC
 * play everywhere.
 */
export async function pickCandidate(
  candidates: Candidate[],
  supported: (mime: string) => Promise<boolean> = browserSupports,
): Promise<Candidate | null> {
  for (const candidate of candidates) {
    if (candidate.strategy === "TRANSCODE" || (await supported(candidate.mime))) {
      return candidate;
    }
  }
  return null;
}

/** Where to start: the saved position, unless there is none or it is past the end (`canplay`). */
export function resumePosition(saved: number | null | undefined, duration: number): number {
  if (!saved || !Number.isFinite(duration)) {
    return 0;
  }
  return saved > 0 && saved < duration ? saved : 0;
}

/** The periodic save only fires when the position moved by a second (`startProgressTracking`). */
export function shouldSaveProgress(position: number, lastSaved: number): boolean {
  return Math.abs(position - lastSaved) >= 1;
}

export function progressBody(position: number, duration: number) {
  return { position_seconds: Math.floor(position), duration_seconds: Math.floor(duration) };
}
