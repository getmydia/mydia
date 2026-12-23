import { expect, test } from "vitest";
import { guessCountry } from "./country";

test("country_comes_from_the_languages_region", () => {
  expect(guessCountry(["pt-BR", "en"])).toBe("BR");
  expect(guessCountry(["zh-Hant-HK"])).toBe("HK");
  expect(guessCountry(["fr", "fr-CA"])).toBe("CA");
});

test("no_guess_without_a_listed_region", () => {
  expect(guessCountry(["pt"])).toBeNull();
  expect(guessCountry(["en-AQ"])).toBeNull();
  expect(guessCountry([])).toBeNull();
});

test("a_malformed_language_is_skipped", () => {
  expect(guessCountry(["not a tag", "fr-CA"])).toBe("CA");
});
