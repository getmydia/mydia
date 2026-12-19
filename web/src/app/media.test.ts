import { expect, test } from "vitest";
import { backdropUrl, effectivePoster, posterUrl, profileUrl, stillUrl } from "./media";

test("image_urls_follow_the_tmdb_rule", () => {
  expect(posterUrl("/abc.jpg")).toBe("https://image.tmdb.org/t/p/w500/abc.jpg");
  expect(posterUrl("/abc.jpg", "w342")).toBe("https://image.tmdb.org/t/p/w342/abc.jpg");
  expect(backdropUrl("/b.jpg")).toBe("https://image.tmdb.org/t/p/w1280/b.jpg");
  expect(profileUrl("/p.jpg")).toBe("https://image.tmdb.org/t/p/w185/p.jpg");
  expect(stillUrl("/s.jpg")).toBe("https://image.tmdb.org/t/p/w300/s.jpg");
  expect(posterUrl("https://cdn.example/x.jpg")).toBe("https://cdn.example/x.jpg");
  expect(posterUrl("http://cdn.example/x.jpg")).toBe("http://cdn.example/x.jpg");
  expect(posterUrl("/generated/posters/1.png")).toBe("/generated/posters/1.png");
  expect(posterUrl(null)).toBe("/images/no-poster.svg");
  expect(posterUrl("")).toBe("/images/no-poster.svg");
  expect(backdropUrl(undefined)).toBeNull();
});

test("effective_poster_prefers_override", () => {
  expect(effectivePoster({ poster_override: "/o.jpg", metadata: { poster_path: "/m.jpg" } })).toBe(
    "/o.jpg",
  );
  expect(effectivePoster({ poster_override: null, metadata: { poster_path: "/m.jpg" } })).toBe(
    "/m.jpg",
  );
  expect(effectivePoster({})).toBeNull();
});
