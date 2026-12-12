---
title: "Year-End Update: A New Logo, HDR in Mydia Player, Third-Party Servers, and More"
date: 2026-12-11
summary: "A look at what has been happening across Mydia: our new Woven Play logo, native HDR playback on all major platforms, Plex, Jellyfin, and Stash support, a more polished Mydia Player, and steady stability improvements in Mydia Server."
tags: ["update", "player", "server"]
---

It has been a busy second half of the year for Mydia. Since our last post in June, most of the headline work has gone into turning **Mydia Player** into a much more capable, polished client across every screen you watch on—while **Mydia Server** has continued receiving steady improvements, fixes, and refinements underneath.

As the year wraps up, here is where things stand.

## A new logo for Mydia

Mydia has a new brand identity built around our **Woven Play** mark—two rounded triangles woven into a play button—paired with a custom drawn wordmark. One mark now ties together Mydia Server, Mydia Player, and the website.

<figure class="my-8">
  <div class="rounded-2xl border border-base-300 bg-[#0f172a] p-10 sm:p-14 flex items-center justify-center">
    <img
      src="/img/lockup-on-dark.svg"
      alt="The new Mydia Woven Play logo and wordmark"
      width="781"
      height="256"
      class="w-full max-w-lg h-auto !my-0"
    />
  </div>
  <figcaption class="text-center text-sm text-base-content/60 mt-3">
    Mydia's new Woven Play mark and wordmark.
  </figcaption>
</figure>

The new logo is already live here on `mydia.dev` and in beta builds, and it will roll out across Mydia Server and Mydia Player with the next stable release.

Alongside the new identity, the website itself has seen a round of refinements—bringing in our self-hosted brand typography, new glass-wall hero sections, an updated [downloads page](/download) with stable, beta, and dev release tracks, and cleaner server setup instructions.

## Mydia Player: HDR across all major platforms

One of the biggest milestones for Mydia Player is native **HDR playback** across **macOS, iOS, Windows, Linux, and Android** (as well as HDR-capable web browsers).

On macOS, iOS, Windows, and Linux (on Wayland compositors with color management support), Mydia Player now renders through mpv's `gpu-next` pipeline directly onto a native video surface rather than copying frames through a standard texture. That lets **HDR10, HDR10+, HLG, and Dolby Vision** reach HDR displays properly, while cleanly tonemapping to SDR via `libplacebo` when you are watching on an SDR screen.

To keep the rendering layer clean and share the work with the wider Flutter community, we extracted the native HDR surface implementation into a standalone open-source package, [`media_kit_hdr`](https://github.com/getmydia/media_kit_hdr). Inside Mydia Player, we paired it with:

- **Automatic fallback and diagnostics**: If a specific driver or system cannot start the HDR surface, the player falls back gracefully to the standard output path, with a manual escape hatch in Settings › Diagnostics.
- **Expanded playback stats**: The Stats for Nerds overlay now shows the active HDR format, color space, display headroom, and whether tonemapping is active, making it much easier to verify what your display is actually receiving.

## Support for third-party servers

Mydia Player is no longer tied exclusively to Mydia Server. You can now connect directly to **Plex**, **Jellyfin**, and **Stash** servers alongside one or more Mydia Server instances—without installing any server-side plugins.

A few highlights of multi-server support:

- **All servers view**: When you connect two or more servers, Mydia Player can merge Continue Watching, Recently Added, library grids, and search into a single unified view, automatically combining titles that appear on multiple servers.
- **No Mydia Server required**: You can sign straight into your existing Plex, Jellyfin, or Stash servers from the start on mobile, desktop, and TV.
- **First-class features across sources**: Watch progress and watched state sync back to each server, Plex Home users (including PIN-protected profiles) can switch directly inside the app, and offline downloads and Chromecast/DLNA casting work across connected servers.
- **Per-server privacy locks**: Individual servers can be locked or hidden behind biometrics or a PIN.

Setup details are in the [Connect Plex, Jellyfin or Stash guide](https://docs.mydia.dev/latest/using/how-to/connect-other-servers/).

## A much more polished player experience

Beyond HDR and third-party servers, we spent a lot of time on the day-to-day feel of the app:

- **Refined playback UI and themes**: We rebuilt the on-screen playback controls with Liquid Glass styling (also shared as [`liquid_glass_lens`](https://github.com/getmydia/liquid_glass_lens)), added a compact touch OSD, refined platform-native navigation and settings on Apple and Linux desktops, and added custom theme import.
- **Smarter, more resilient playback**: Auto quality tries Direct Play first and adapts smoothly if a connection or decoder struggles, subtitle selections carry across quality switches, and offline playback and reconnection behavior have been tightened up.
- **Sync and backup**: Encrypted cloud backup and peer-to-peer watch-state sync keep your setup and progress intact across devices.
- **Better packaging everywhere**: Native builds are available for Android and Android TV, iOS (TestFlight), signed and notarized macOS, Windows, Linux (Flatpak and AppImage), and the web—all linked from the [downloads page](/download).

## Mydia Server: steady improvements and rock-solid stability

While Mydia Player saw the most visible changes, **Mydia Server** has kept moving forward at a steady pace and has been very stable in day-to-day use. Rather than disruptive rewrites, recent releases have focused on reliability, bug fixes, and practical quality-of-life improvements:

- **Refreshed Home dashboard**: A new trending hero, wide-screen layouts, live download progress and speed, weekly library additions, and per-library storage breakdowns.
- **Upgraded peer-to-peer remote access**: Updated our shared networking stack to iroh 1.7 with post-quantum key exchange for more reliable remote streaming without port forwarding.
- **Downloads and library management**: Built-in torrent VPN split routing and namespace isolation, torrent file selection, seeding guards and tracker etiquette controls, library bulk rename, custom theme import, and clearer system health alerts.
- **Continuous fixes and translations**: Dozens of edge-case fixes across scanning, downloads, and streaming, alongside ongoing community translations through Weblate.

## Thank you, and looking ahead to the new year

None of this happens in a vacuum. Thank you to everyone who has tested beta builds, opened bug reports, shared logs, translated strings, and sent feedback on GitHub and beyond. A huge share of the HDR fixes, third-party server edge cases, and UI refinements came directly from people trying Mydia on real hardware and real libraries and telling us what broke or felt rough.

We are looking forward to the new year—continuing to polish Mydia Player and Mydia Server, expanding direct file and network-share libraries, growing the plugin ecosystem, and keeping both apps fast, reliable, and enjoyable to use every day.

As much as Mydia keeps growing and changing, one thing will never change: **Mydia is, and will always remain, free and open source.**

If you want to try the latest builds, head to the [downloads page](/download), learn more about [Mydia Player](/player) or [Mydia Server](/server), or join us [on GitHub](https://github.com/getmydia/mydia). If you run into anything or have ideas for what should come next, [open an issue](https://github.com/getmydia/mydia/issues) and let us know.
