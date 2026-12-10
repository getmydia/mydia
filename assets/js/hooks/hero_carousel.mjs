// Rotates the slides of one Home hero carousel and, on a desktop pointer,
// plays a muted trailer while the pointer rests on the active slide.
//
// The server renders every slide with all but the first hidden, so the page
// shows one complete slide without JavaScript. This hook owns which slide is
// visible from then on. The active index is kept on the hook, not in the
// DOM, and both mounted() and updated() re-apply it, because a LiveView
// patch puts the server's `hidden` classes and `data-active="0"` back.
//
// Nothing is requested from YouTube until a hover asks for a trailer, and
// then only from youtube-nocookie.com. The trailer key comes from the server
// (`hero_trailer` event and reply), which looks each title up once.

export const ADVANCE_MS = 8_000;
export const TRAILER_DELAY_MS = 1_500;
const NOCOOKIE_ORIGIN = "https://www.youtube-nocookie.com";

// Heroicons "speaker-x-mark" (outline), inlined because the hook builds the
// button after the page rendered.
const SPEAKER_MUTED_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" stroke-width="1.5" stroke="currentColor" class="w-4 h-4" aria-hidden="true"><path stroke-linecap="round" stroke-linejoin="round" d="M17.25 9.75 19.5 12m0 0 2.25 2.25M19.5 12l2.25-2.25M19.5 12l-2.25 2.25m-10.5-6 4.72-4.72a.75.75 0 0 1 1.28.53v15.88a.75.75 0 0 1-1.28.53l-4.72-4.72H4.51c-.88 0-1.704-.507-1.938-1.354A9.009 9.009 0 0 1 2.25 12c0-.83.112-1.633.322-2.396C2.806 8.756 3.63 8.25 4.51 8.25H6.75Z" /></svg>';

export function wrapIndex(index, count) {
  if (count <= 0) return 0;
  return ((index % count) + count) % count;
}

// `origin` lets the IFrame API accept postMessage commands (unmute) from
// this page.
export function trailerEmbedUrl(key, origin) {
  const k = encodeURIComponent(key);
  const params = [
    "autoplay=1",
    "mute=1",
    "controls=0",
    "loop=1",
    `playlist=${k}`,
    "playsinline=1",
    "rel=0",
    "enablejsapi=1",
    ...(origin ? [`origin=${encodeURIComponent(origin)}`] : []),
  ].join("&");
  return `${NOCOOKIE_ORIGIN}/embed/${k}?${params}`;
}

// Automatic rotation waits while the person has paused it, is pointing at
// or focused inside the carousel, or the tab is in the background.
export function shouldAdvance({ paused, hovered, focused, hidden }) {
  return !(paused || hovered || focused || hidden);
}

// A finger resting on a touchscreen also fires pointerenter; only a mouse
// or pen hover should start a trailer.
export function armsTrailer(pointerType) {
  return pointerType !== "touch";
}

// A trailer reply is played only if it answers the request this hover sent:
// after leaving and coming back, an answer to the earlier hover arrives before
// the new hover has asked, and must not start playing early.
export function acceptTrailer({ hovered, requested }, slide, key) {
  return Boolean(key) && hovered && slide === requested;
}

// Arrow keys move between slides only while a slide dot has focus, so the
// action buttons and the page keep their own arrow-key behaviour.
export function arrowStep(key, onDot) {
  if (!onDot) return 0;
  if (key === "ArrowRight") return 1;
  if (key === "ArrowLeft") return -1;
  return 0;
}

// WAI carousel pattern: announce slide changes politely, except while the
// carousel is turning on its own, when announcements would interrupt.
export function liveMode({ rotating }) {
  return rotating ? "off" : "polite";
}

function matches(query) {
  return typeof window.matchMedia === "function" && window.matchMedia(query).matches;
}

const HeroCarousel = {
  mounted() {
    this.reducedMotion = matches("(prefers-reduced-motion: reduce)");
    this.trailersAllowed =
      !this.reducedMotion && matches("(hover: hover) and (pointer: fine)");
    this.hovered = false;
    this.focused = false;
    this.paused = false;
    this.requestedSlideId = null;
    this.trailerPointer = false;
    this.trailerTimer = null;
    this.advanceTimer = null;
    this.listeners = [];
    this.index = 0;

    this.listen(this.el, "pointerenter", (event) => {
      this.hovered = true;
      this.trailerPointer = armsTrailer(event.pointerType);
      this.armTrailer();
      this.applyLive();
    });
    this.listen(this.el, "pointerleave", () => {
      this.hovered = false;
      this.clearTrailer();
      this.applyLive();
    });
    this.listen(this.el, "focusin", () => {
      this.focused = true;
      this.applyLive();
    });
    this.listen(this.el, "focusout", (event) => {
      this.focused = this.el.contains(event.relatedTarget);
      this.applyLive();
    });
    this.listen(this.el, "click", (event) => {
      if (event.target.closest("[data-hero-pause]")) {
        this.paused = !this.paused;
        this.apply();
        return;
      }
      const dot = event.target.closest("[data-hero-dot]");
      if (dot && this.el.contains(dot)) this.go(Number(dot.dataset.heroDot));
    });
    this.listen(this.el, "keydown", (event) => {
      const step = arrowStep(event.key, Boolean(event.target.closest("[data-hero-dot]")));
      if (step === 0) return;
      event.preventDefault();
      this.go(this.active() + step);
      // Focus follows the active dot, so repeated presses keep working.
      this.el.querySelector(`[data-hero-dot="${this.active()}"]`)?.focus();
    });

    this.handleEvent("hero_trailer", ({ slide, key }) => {
      const state = { hovered: this.hovered, requested: this.requestedSlideId };
      if (!acceptTrailer(state, slide, key)) return;
      this.showTrailer(slide, key);
    });

    if (!this.reducedMotion) {
      this.advanceTimer = window.setInterval(() => {
        const state = { paused: this.paused, hovered: this.hovered, focused: this.focused };
        if (!shouldAdvance({ ...state, hidden: document.hidden })) return;
        this.go(this.active() + 1);
      }, ADVANCE_MS);
    }

    this.apply();
  },

  updated() {
    this.apply();
  },

  destroyed() {
    window.clearInterval(this.advanceTimer);
    window.clearTimeout(this.trailerTimer);
    for (const [target, type, handler] of this.listeners) {
      target.removeEventListener(type, handler);
    }
    this.listeners = [];
  },

  listen(target, type, handler) {
    target.addEventListener(type, handler);
    this.listeners.push([target, type, handler]);
  },

  slides() {
    return Array.from(this.el.querySelectorAll("[data-hero-slide]"));
  },

  active() {
    return wrapIndex(this.index, this.slides().length);
  },

  go(index) {
    const next = wrapIndex(index, this.slides().length);
    if (next === this.active()) return;
    this.clearTrailer();
    this.index = next;
    this.apply();
    if (this.hovered) this.armTrailer();
  },

  apply() {
    const active = this.active();
    this.el.dataset.active = String(active);
    this.slides().forEach((slide, index) => {
      slide.classList.toggle("hidden", index !== active);
      slide.setAttribute("aria-hidden", index === active ? "false" : "true");
    });
    this.el.querySelectorAll("[data-hero-dot]").forEach((dot) => {
      const current = Number(dot.dataset.heroDot) === active;
      dot.setAttribute("aria-current", current ? "true" : "false");
      dot.classList.toggle("w-6", current);
      dot.classList.toggle("bg-primary", current);
      dot.classList.toggle("w-2", !current);
      dot.classList.toggle("bg-base-content/40", !current);
    });
    this.applyPause();
    this.applyLive();
  },

  applyPause() {
    const button = this.el.querySelector("[data-hero-pause]");
    if (!button) return;
    // With reduced motion nothing rotates, so there is nothing to pause.
    button.classList.toggle("hidden", this.reducedMotion);
    // A toggle button keeps one label; aria-pressed carries the state.
    button.setAttribute("aria-pressed", this.paused ? "true" : "false");
    button.querySelector('[data-icon="pause"]')?.classList.toggle("hidden", this.paused);
    button.querySelector('[data-icon="play"]')?.classList.toggle("hidden", !this.paused);
  },

  applyLive() {
    const rotating =
      !this.reducedMotion &&
      this.slides().length > 1 &&
      shouldAdvance({ paused: this.paused, hovered: this.hovered, focused: this.focused });
    this.el.setAttribute("aria-live", liveMode({ rotating }));
  },

  armTrailer() {
    window.clearTimeout(this.trailerTimer);
    this.requestedSlideId = null;
    if (!this.trailersAllowed || !this.trailerPointer) return;
    const slide = this.slides()[this.active()];
    if (!slide) return;
    this.trailerTimer = window.setTimeout(() => {
      this.requestedSlideId = slide.id;
      this.pushEvent("hero_trailer", {
        id: slide.dataset.id,
        type: slide.dataset.type,
        slide: slide.id,
      });
    }, TRAILER_DELAY_MS);
  },

  showTrailer(slideId, key) {
    const slide = document.getElementById(slideId);
    const holder = slide && slide.querySelector("[data-hero-trailer]");
    if (!holder || holder.querySelector("iframe")) return;

    const iframe = document.createElement("iframe");
    iframe.src = trailerEmbedUrl(key, window.location.origin);
    iframe.title = slide.getAttribute("aria-label") || "";
    iframe.allow = "autoplay; encrypted-media";
    iframe.tabIndex = -1;
    iframe.className =
      "absolute inset-0 h-full w-full scale-[1.35] pointer-events-none opacity-0 transition-opacity duration-700";

    const unmute = document.createElement("button");
    unmute.type = "button";
    unmute.className =
      // Below sm the carousel controls hold the top-left corner, so the
      // button sits under them there instead of covering pause.
      "btn btn-xs btn-circle btn-ghost bg-base-100/40 backdrop-blur absolute top-12 left-3 sm:top-3 z-10";
    unmute.setAttribute("aria-label", this.el.dataset.unmuteLabel || "Unmute");
    unmute.innerHTML = SPEAKER_MUTED_SVG;
    unmute.addEventListener("click", () => {
      iframe.contentWindow?.postMessage(
        JSON.stringify({ event: "command", func: "unMute", args: [] }),
        NOCOOKIE_ORIGIN,
      );
      unmute.remove();
      // Firefox sends no focusout when the focused element is removed, so
      // re-read focus or rotation would stay stopped after the pointer leaves.
      this.focused = this.el.contains(document.activeElement);
      this.applyLive();
    });

    // The button appears only once the player has loaded, so a click cannot
    // send the command to a player that is not listening yet.
    iframe.addEventListener("load", () => {
      iframe.classList.replace("opacity-0", "opacity-100");
      if (iframe.isConnected) holder.append(unmute);
    });

    holder.append(iframe);
  },

  clearTrailer() {
    window.clearTimeout(this.trailerTimer);
    this.trailerTimer = null;
    this.requestedSlideId = null;
    this.el.querySelectorAll("[data-hero-trailer]").forEach((holder) => {
      holder.replaceChildren();
    });
  },
};

export default HeroCarousel;
