import assert from "node:assert/strict";
import test from "node:test";

import { trailerEmbedUrl, wrapIndex } from "../../js/hooks/hero_carousel.mjs";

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
