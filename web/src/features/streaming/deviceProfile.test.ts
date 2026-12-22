import { afterEach, expect, test, vi } from "vitest";
import { browserProbe, buildDeviceProfile, decodeHeader, encodeHeader } from "./deviceProfile";

afterEach(() => vi.unstubAllGlobals());

/** A `navigator.mediaCapabilities` that supports the codecs whose string contains one of `tokens`. */
function stubCapabilities(tokens: string[]) {
  const decodingInfo = vi.fn(
    async (config: { video?: { contentType: string }; audio?: { contentType: string } }) => {
      const type = config.video?.contentType ?? config.audio?.contentType ?? "";
      return { supported: tokens.some((t) => type.includes(t)) };
    },
  );
  vi.stubGlobal("navigator", { mediaCapabilities: { decodingInfo } });
  return decodingInfo;
}

test("device_profile_lists_supported_codecs", async () => {
  // H.264 (8-bit only), HEVC main10, AAC and Opus; nothing else.
  stubCapabilities(["avc1.640028", "hvc1.1.6", "hvc1.2.4", "mp4a.40.2", "opus"]);
  vi.stubGlobal("MediaSource", undefined);
  const profile = await buildDeviceProfile(browserProbe);

  expect(profile.containers).toEqual(expect.arrayContaining(["mp4", "m4v"]));
  expect(profile.videoCodecs).toEqual(
    expect.arrayContaining(["h264", "h.264", "avc1", "hevc", "h.265"]),
  );
  expect(profile.videoCodecs).not.toContain("vp9");
  expect(profile.videoCodecs).not.toContain("av1");
  expect(profile.audioCodecs).toEqual(["aac", "opus"]);
  // H.264 cannot do 10-bit here, so a condition caps it; HEVC can, so it is unconstrained.
  expect(profile.codecProfiles).toEqual([
    {
      type: "video",
      codec: "h264",
      conditions: [
        { property: "VideoBitDepth", condition: "LessThanEqual", value: "8", isRequired: false },
      ],
    },
  ]);
});

test("device_profile_header_round_trips_as_unpadded_base64url", async () => {
  const profile = {
    containers: ["mp4"],
    videoCodecs: ["h.264"],
    audioCodecs: ["aac"],
    hdrFormats: [],
  };
  const header = encodeHeader(profile);
  expect(header).toMatch(/^[A-Za-z0-9_-]+$/);
  expect(decodeHeader(header)).toEqual(profile);
});

test("device_profile_falls_back_to_can_play_type", async () => {
  vi.stubGlobal("navigator", {});
  vi.stubGlobal("MediaSource", undefined);
  const canPlayType = (type: string) =>
    type.includes("vp09.00") || type.includes("mp3") ? "probably" : "";
  vi.stubGlobal("document", { createElement: () => ({ canPlayType }) });
  const profile = await buildDeviceProfile(browserProbe);
  expect(profile.videoCodecs).toEqual(["vp9", "vp09"]);
  expect(profile.audioCodecs).toEqual(["mp3"]);
  expect(profile.containers).toContain("webm");
});
