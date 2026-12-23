/**
 * What this browser can decode, sent as `X-Mydia-Device-Profile` (unpadded
 * base64url JSON, `Mydia.Streaming.DeviceProfile`). Probed with
 * `MediaCapabilities`, then `MediaSource.isTypeSupported`, then
 * `canPlayType`, as `video_player.js` does for a candidate. Lists are matched
 * by the server as substrings of ffprobe's display strings (`H.264 (High)`),
 * so each codec contributes every spelling it goes by.
 */

export type CodecCondition = {
  property: "VideoBitDepth";
  condition: "LessThanEqual";
  value: string;
  isRequired: boolean;
};

export type CodecProfile = { type: "video"; codec: string; conditions: CodecCondition[] };

export type DeviceProfile = {
  containers: string[];
  videoCodecs: string[];
  audioCodecs: string[];
  hdrFormats: string[];
  codecProfiles?: CodecProfile[];
};

export type Probe = (kind: "video" | "audio", contentType: string) => Promise<boolean>;

type VideoCodec = { name: string; tokens: string[]; type: string; tenBit: string };

const VIDEO: VideoCodec[] = [
  {
    name: "h264",
    tokens: ["h264", "h.264", "avc", "avc1"],
    type: 'video/mp4; codecs="avc1.640028"',
    tenBit: 'video/mp4; codecs="avc1.6e0028"',
  },
  {
    name: "hevc",
    tokens: ["hevc", "h265", "h.265", "hvc1", "hev1"],
    type: 'video/mp4; codecs="hvc1.1.6.L120.B0"',
    tenBit: 'video/mp4; codecs="hvc1.2.4.L120.B0"',
  },
  {
    name: "vp9",
    tokens: ["vp9", "vp09"],
    type: 'video/webm; codecs="vp09.00.10.08"',
    tenBit: 'video/webm; codecs="vp09.02.10.10"',
  },
  {
    name: "av1",
    tokens: ["av1", "av01"],
    type: 'video/mp4; codecs="av01.0.08M.08"',
    tenBit: 'video/mp4; codecs="av01.0.08M.10"',
  },
];

const AUDIO: { tokens: string[]; types: string[] }[] = [
  { tokens: ["aac"], types: ['audio/mp4; codecs="mp4a.40.2"'] },
  { tokens: ["mp3"], types: ["audio/mpeg", 'audio/mp4; codecs="mp3"'] },
  { tokens: ["opus"], types: ['audio/webm; codecs="opus"', 'audio/mp4; codecs="opus"'] },
  { tokens: ["vorbis"], types: ['audio/webm; codecs="vorbis"'] },
  { tokens: ["flac"], types: ['audio/mp4; codecs="flac"', "audio/flac"] },
  { tokens: ["ac3", "ac-3"], types: ['audio/mp4; codecs="ac-3"'] },
  { tokens: ["eac3", "e-ac-3", "dolby digital plus"], types: ['audio/mp4; codecs="ec-3"'] },
];

/** `MediaCapabilities`, else `MediaSource.isTypeSupported`, else `canPlayType`. */
export const browserProbe: Probe = async (kind, contentType) => {
  const capabilities = typeof navigator === "undefined" ? undefined : navigator.mediaCapabilities;
  if (capabilities) {
    try {
      const config =
        kind === "video"
          ? {
              type: "file" as const,
              video: { contentType, width: 1920, height: 1080, bitrate: 10_000_000, framerate: 30 },
            }
          : { type: "file" as const, audio: { contentType } };
      if ((await capabilities.decodingInfo(config)).supported) {
        return true;
      }
    } catch {
      // Fall through to the older checks.
    }
  }
  if (typeof MediaSource !== "undefined" && MediaSource.isTypeSupported?.(contentType)) {
    return true;
  }
  try {
    const answer = document.createElement("video").canPlayType(contentType);
    return answer === "probably" || answer === "maybe";
  } catch {
    return false;
  }
};

/** Whether the display can show HDR; the browser decodes HDR10 and HLG to it. */
function hdrFormats(): string[] {
  const query =
    typeof window === "undefined" ? undefined : window.matchMedia?.("(dynamic-range: high)");
  return query?.matches ? ["hdr10", "hlg"] : [];
}

export async function buildDeviceProfile(probe: Probe = browserProbe): Promise<DeviceProfile> {
  const videoCodecs: string[] = [];
  const codecProfiles: CodecProfile[] = [];
  const containers = new Set<string>();
  for (const codec of VIDEO) {
    if (!(await probe("video", codec.type))) {
      continue;
    }
    videoCodecs.push(...codec.tokens);
    containers.add(codec.type.startsWith("video/webm") ? "webm" : "mp4");
    if (!(await probe("video", codec.tenBit))) {
      codecProfiles.push({
        type: "video",
        codec: codec.name,
        conditions: [
          { property: "VideoBitDepth", condition: "LessThanEqual", value: "8", isRequired: false },
        ],
      });
    }
  }
  if (containers.has("mp4")) {
    containers.add("m4v");
  }
  const audioCodecs: string[] = [];
  for (const codec of AUDIO) {
    for (const type of codec.types) {
      if (await probe("audio", type)) {
        audioCodecs.push(...codec.tokens);
        break;
      }
    }
  }
  const profile: DeviceProfile = {
    containers: [...containers],
    videoCodecs,
    audioCodecs,
    hdrFormats: hdrFormats(),
  };
  // Omitted when empty, as the Dart client does.
  if (codecProfiles.length > 0) {
    profile.codecProfiles = codecProfiles;
  }
  return profile;
}

const toBinary = (bytes: Uint8Array) => Array.from(bytes, (b) => String.fromCharCode(b)).join("");

/** Unpadded base64url of the JSON. */
export function encodeHeader(profile: DeviceProfile): string {
  const bytes = new TextEncoder().encode(JSON.stringify(profile));
  return btoa(toBinary(bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function decodeHeader(header: string): DeviceProfile {
  const binary = atob(header.replace(/-/g, "+").replace(/_/g, "/"));
  return JSON.parse(new TextDecoder().decode(Uint8Array.from(binary, (c) => c.charCodeAt(0))));
}

let cached: Promise<string> | null = null;

/** The header value, probed once per page load (a profile is never stored). */
export function deviceProfileHeader(): Promise<string> {
  cached ??= buildDeviceProfile().then(encodeHeader);
  return cached;
}
