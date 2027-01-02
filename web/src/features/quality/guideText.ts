import type { useT } from "../../i18n";
import type {
  Answers,
  GuidePreview,
  GuideStatus,
  LibraryMatch,
  Question,
  Suggestion,
} from "./guide";

type T = ReturnType<typeof useT>;
type Option = { value: string; title: string; text: string };

/** The question itself, and a line that helps to answer it. */
export function questionText(t: T, question: Question): { title: string; intro: string } {
  switch (question) {
    case "resolution":
      return {
        title: t("How sharp should the picture be?"),
        intro: t(
          "Think of your biggest screen. Most people cannot tell 4K from 1080p below 50 inches.",
        ),
      };
    case "size":
      return {
        title: t("How much space may a movie take?"),
        intro: t(
          "Bigger files look better, mostly in dark and fast scenes, and fill your disks sooner.",
        ),
      };
    case "codec":
      return {
        title: t("Is x265 okay?"),
        intro: t(
          "x265, also called HEVC, makes smaller files than x264. Older devices and some browsers cannot play it, and the server then has to convert it.",
        ),
      };
    case "hdr":
      return {
        title: t("Can your screens show HDR?"),
        intro: t(
          "HDR has brighter highlights and richer colors. Choose what your main TV supports.",
        ),
      };
    case "audio":
      return {
        title: t("What do you listen on?"),
        intro: t(
          "This decides which soundtracks are preferred. Nothing is skipped for its sound alone.",
        ),
      };
    case "upgrades":
      return {
        title: t("Should Mydia replace files with better ones?"),
        intro: t(
          "Mydia can keep looking for a better version of what you already have. The old file goes to the trash once the new one is in place.",
        ),
      };
  }
}

function sizeText(
  t: T,
  limits: GuideStatus["size_limits"],
  answers: Answers,
  size: string,
): string {
  const limit = limits.find((l) => l.resolution === answers.resolution && l.size === size);
  if (!limit?.movie_max_mb || !limit.episode_max_mb) {
    return t("No limit. A movie can take %{size} GB.", {
      size: answers.resolution === "1080p" ? 40 : 80,
    });
  }
  return t("At most %{movie} GB for a movie and %{episode} GB for an episode.", {
    movie: Math.round(limit.movie_max_mb / 1024),
    episode: Math.round(limit.episode_max_mb / 1024),
  });
}

/** The answers to choose from. */
export function optionsFor(
  t: T,
  question: Question,
  answers: Answers,
  limits: GuideStatus["size_limits"],
): Option[] {
  switch (question) {
    case "resolution":
      return [
        {
          value: "1080p",
          title: t("1080p"),
          text: t("Sharp on any TV, plays everywhere, and easy to find."),
        },
        {
          value: "prefer_2160p",
          title: t("4K when available"),
          text: t("Gets 1080p when there is no 4K release yet, and replaces it once there is one."),
        },
        {
          value: "2160p",
          title: t("Only 4K"),
          text: t(
            "Skips everything without a 4K release, which is a lot of older movies and shows.",
          ),
        },
        {
          value: "720p",
          title: t("720p"),
          text: t("For small screens, slow connections and little space."),
        },
      ];
    case "size":
      return [
        { value: "small", title: t("Small") },
        { value: "balanced", title: t("Balanced") },
        { value: "high", title: t("High quality") },
        // Nobody releases 720p remuxes.
        ...(answers.resolution === "720p"
          ? []
          : [{ value: "remux", title: t("Untouched from the disc") }]),
      ].map(({ value, title }) => ({ value, title, text: sizeText(t, limits, answers, value) }));
    case "codec":
      return [
        {
          value: "any",
          title: t("I don't mind"),
          text: t("Takes the best release in either."),
        },
        {
          value: "prefer_x265",
          title: t("Yes, prefer it"),
          text: t("Good for saving space when all your devices are recent."),
        },
        {
          value: "avoid_x265",
          title: t("No, avoid it"),
          text:
            answers.resolution === "prefer_2160p"
              ? t("Only below 4K. Practically every 4K release is x265.")
              : t("For older TVs, Chromecasts and browsers."),
        },
      ];
    case "hdr":
      return [
        {
          value: "sdr",
          title: t("No, or not sure"),
          text: t("HDR releases still count, because most players convert them."),
        },
        { value: "hdr10", title: t("HDR10"), text: t("Most 4K TVs.") },
        {
          value: "dolby_vision",
          title: t("Dolby Vision"),
          text: t("Only if every screen you use has it. Others can show green and purple colors."),
        },
      ];
    case "audio":
      return [
        {
          value: "any",
          title: t("TV, phone or headphones"),
          text: t("Any sound is fine, stereo included."),
        },
        {
          value: "surround",
          title: t("Soundbar or surround speakers"),
          text: t("Prefers 5.1 and 7.1 sound."),
        },
        {
          value: "lossless",
          title: t("Home theater with a receiver"),
          text: t("Prefers Dolby Atmos, TrueHD and DTS-HD, which come with bigger files."),
        },
      ];
    case "upgrades":
      return [
        {
          value: "target",
          title: t("Until they are what I asked for"),
          text: t("Replaces files that fall short of your answers, then leaves them alone."),
        },
        {
          value: "best",
          title: t("Always look for better"),
          text: t("Keeps replacing files until about the best there is. Downloads the most."),
        },
        {
          value: "never",
          title: t("No, keep what I have"),
          text: t("The first good download stays."),
        },
      ];
  }
}

/** A question's short name, in the summary. */
export function questionLabel(t: T, question: Question): string {
  switch (question) {
    case "resolution":
      return t("Picture");
    case "size":
      return t("File size");
    case "codec":
      return t("x265");
    case "hdr":
      return t("HDR");
    case "audio":
      return t("Sound");
    case "upgrades":
      return t("Upgrades");
  }
}

/** The title of the answer given to `question`. */
export function answerLabel(t: T, question: Question, answers: Answers): string {
  const value = answers[question];
  return optionsFor(t, question, answers, []).find((o) => o.value === value)?.title ?? value;
}

export function noteText(t: T, note: GuidePreview["rules"]["notes"][number]): string {
  switch (note) {
    case "uhd_only_skips_titles":
      return t("A title without a 4K release will never be downloaded.");
    case "lossless_needs_larger_files":
      return t(
        "Lossless sound mostly comes with files bigger than you allow. Choose high quality or untouched files to get it often.",
      );
    case "uhd_is_always_x265":
      return t("4K releases are x265 even though you avoid it below 4K.");
    case "dolby_vision_only_refused":
      return t("Releases that only work on Dolby Vision screens are left out.");
  }
}

export function issueText(
  t: T,
  issue: LibraryMatch["issues"][number]["issue"],
  answers: Answers,
): string {
  switch (issue) {
    case "bad_source":
      return t("Recorded in a cinema or leaked early");
    case "lower_resolution":
      return answers.resolution === "prefer_2160p" ? t("Not in 4K yet") : t("Resolution too low");
    case "higher_resolution":
      return t("Sharper than asked for");
    case "too_large":
      return t("Bigger than asked for");
    case "too_small":
      return t("So small that it likely looks bad");
    case "codec":
      return t("Different video format");
    case "audio":
      return t("Lesser sound");
    case "hdr":
      return t("Different HDR");
  }
}

export function reasonText(t: T, reason: Suggestion["reasons"][number]): string {
  switch (reason.kind) {
    case "uhd":
      return t("%{percent}% of your titles are in 4K", { percent: reason.percent });
    case "full_hd":
      return t("%{percent}% of your titles are in 1080p", { percent: reason.percent });
    case "hd":
      return t("%{percent}% of your titles are in 720p or less", { percent: reason.percent });
    case "remux":
      return t("%{percent}% are untouched copies of a disc", { percent: reason.percent });
    case "size":
      return {
        small: t("Your files are usually small"),
        balanced: t("Most of your files are of medium size or smaller"),
        high: t("Many of your files are large"),
        remux: t("Your files are usually large"),
      }[reason.size];
    case "x265":
      return t("%{percent}% of what is not 4K is x265 or AV1", { percent: reason.percent });
    case "dolby_vision":
      return t("%{percent}% of your 4K titles have Dolby Vision", { percent: reason.percent });
    case "hdr":
      return t("%{percent}% of your 4K titles have HDR", { percent: reason.percent });
    case "lossless":
      return t("%{percent}% have lossless sound", { percent: reason.percent });
    case "surround":
      return t("%{percent}% have surround sound", { percent: reason.percent });
  }
}

/** A value of the library analysis, such as `h265` or `hdr10+`. */
export function valueLabel(t: T, value: string): string {
  switch (value) {
    case "unknown":
      return t("Unknown");
    case "2160p":
      return t("4K");
    case "h264":
      return "x264";
    case "h265":
      return "x265";
    case "av1":
      return "AV1";
    case "dolby_vision":
      return "Dolby Vision";
    case "hdr10+":
      return "HDR10+";
    case "hdr10":
      return "HDR10";
    case "hlg":
      return "HLG";
    case "sdr":
      return t("No HDR");
    case "lossless":
      return t("Lossless");
    case "surround":
      return t("Surround");
    case "stereo":
      return t("Stereo");
    default:
      return value;
  }
}
