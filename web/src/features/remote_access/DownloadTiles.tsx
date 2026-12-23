import { useT } from "../../i18n";
import { Hero, type HeroName } from "../small_admin/Hero";

type T = ReturnType<typeof useT>;

const DOWNLOADS: {
  id: "android" | "ios" | "macos" | "windows" | "flatpak" | "linux";
  icon: HeroName;
}[] = [
  { id: "android", icon: "device-phone-mobile" },
  { id: "ios", icon: "device-phone-mobile" },
  { id: "macos", icon: "computer-desktop" },
  { id: "windows", icon: "computer-desktop" },
  { id: "flatpak", icon: "computer-desktop" },
  { id: "linux", icon: "archive-box" },
];
const downloadName = (t: T, id: (typeof DOWNLOADS)[number]["id"]) =>
  ({
    android: "Android",
    ios: "iOS",
    macos: "macOS",
    windows: "Windows",
    flatpak: "Linux",
    linux: t("Linux tarball"),
  })[id];
const downloadLabel = (t: T, id: (typeof DOWNLOADS)[number]["id"]) =>
  ({
    android: t("Download APK"),
    ios: t("Join the TestFlight beta"),
    macos: t("Download .dmg"),
    windows: t("Download installer"),
    flatpak: t("Get the Flatpak repo"),
    linux: t("Download .tar.gz"),
  })[id];

const TILE =
  "flex items-center gap-3 p-4 rounded-box border border-base-300 hover:border-primary/40 hover:shadow-md transition-all";

/** The player for each platform, and the web player; `onWeb` replaces following its link. */
export function DownloadTiles({ onWeb }: { onWeb?: () => void }) {
  const t = useT();
  return (
    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
      {DOWNLOADS.map(({ id, icon }) => (
        <a
          key={id}
          id={`download-${id}`}
          href={`https://mydia.dev/download/${id}`}
          target="_blank"
          rel="noopener"
          className={TILE}
        >
          <div className="w-10 h-10 rounded-lg bg-base-200 flex items-center justify-center shrink-0">
            <Hero name={icon} className="w-5 h-5" />
          </div>
          <div className="flex-1 min-w-0">
            <div className="font-semibold truncate">{downloadName(t, id)}</div>
            <div className="text-xs text-base-content/50 truncate">{downloadLabel(t, id)}</div>
          </div>
          <Hero
            name="arrow-top-right-on-square"
            className="w-4 h-4 text-base-content/30 shrink-0"
          />
        </a>
      ))}

      <a
        id="download-web"
        href="/player"
        className={TILE}
        onClick={
          onWeb &&
          ((e) => {
            // A click meant for a new tab or window stays the browser's.
            if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) {
              return;
            }
            e.preventDefault();
            onWeb();
          })
        }
      >
        <div className="w-10 h-10 rounded-lg bg-base-200 flex items-center justify-center shrink-0">
          <Hero name="globe-alt" className="w-5 h-5" />
        </div>
        <div className="flex-1 min-w-0">
          <div className="font-semibold truncate">{t("Web")}</div>
          <div className="text-xs text-base-content/50 truncate">{t("Play in this browser")}</div>
        </div>
        <Hero name="chevron-right" className="w-4 h-4 text-base-content/30 shrink-0" />
      </a>
    </div>
  );
}
