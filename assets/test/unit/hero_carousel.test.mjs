import assert from "node:assert/strict";
import test from "node:test";

import {
  acceptTrailer,
  arrowStep,
  armsTrailer,
  liveMode,
  shouldAdvance,
  trailerEmbedUrl,
  wrapIndex,
} from "../../js/hooks/hero_carousel.mjs";

test("wrapIndex cycles in both directions", () => {
  assert.equal(wrapIndex(5, 5), 0);
  assert.equal(wrapIndex(-1, 5), 4);
  assert.equal(wrapIndex(2, 5), 2);
  assert.equal(wrapIndex(3, 0), 0);
});

test("trailers embed from youtube-nocookie, muted, looping and scriptable", () => {
  const url = new URL(trailerEmbedUrl("abc_123"));
  assert.equal(url.origin, "https://www.youtube-nocookie.com");
  assert.equal(url.pathname, "/embed/abc_123");
  for (const [key, value] of [
    ["autoplay", "1"],
    ["mute", "1"],
    ["loop", "1"],
    ["playlist", "abc_123"],
    ["enablejsapi", "1"],
  ]) {
    assert.equal(url.searchParams.get(key), value);
  }
});

test("a key cannot break out of the embed path", () => {
  const url = new URL(trailerEmbedUrl("../x?y=1"));
  assert.equal(url.origin, "https://www.youtube-nocookie.com");
  assert.ok(url.pathname.startsWith("/embed/"));
  assert.equal(url.searchParams.get("y"), null);
});

test("rotation stops while paused, hovered, focused or in a background tab", () => {
  const idle = { paused: false, hovered: false, focused: false, hidden: false };
  assert.equal(shouldAdvance(idle), true);
  for (const key of ["paused", "hovered", "focused", "hidden"]) {
    assert.equal(shouldAdvance({ ...idle, [key]: true }), false, key);
  }
});

test("arrow keys step only from a slide dot, so other controls keep their keys", () => {
  assert.equal(arrowStep("ArrowRight", true), 1);
  assert.equal(arrowStep("ArrowLeft", true), -1);
  assert.equal(arrowStep("ArrowRight", false), 0);
  assert.equal(arrowStep("Enter", true), 0);
});

test("screen readers hear slide changes only when they are not automatic", () => {
  assert.equal(liveMode({ rotating: true }), "off");
  assert.equal(liveMode({ rotating: false }), "polite");
});

test("the embed names the page origin, so the player accepts the unmute command", () => {
  const url = new URL(trailerEmbedUrl("abc", "https://mydia.example:8443"));
  assert.equal(url.searchParams.get("origin"), "https://mydia.example:8443");
  assert.equal(new URL(trailerEmbedUrl("abc")).searchParams.get("origin"), null);
});

test("only a mouse or pen hover arms a trailer, not a resting finger", () => {
  assert.equal(armsTrailer("mouse"), true);
  assert.equal(armsTrailer("pen"), true);
  assert.equal(armsTrailer("touch"), false);
});

test("a trailer reply counts only for the request this hover sent", () => {
  assert.equal(acceptTrailer({ hovered: true, requested: "s1" }, "s1", "k"), true);
  // Left and came back: the new hover has not sent its request yet.
  assert.equal(acceptTrailer({ hovered: true, requested: null }, "s1", "k"), false);
  assert.equal(acceptTrailer({ hovered: false, requested: "s1" }, "s1", "k"), false);
  assert.equal(acceptTrailer({ hovered: true, requested: "s1" }, "s2", "k"), false);
  assert.equal(acceptTrailer({ hovered: true, requested: "s1" }, "s1", null), false);
});
