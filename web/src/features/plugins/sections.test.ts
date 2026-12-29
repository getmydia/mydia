import { expect, test } from "vitest";
import type { PluginConfig, PluginStoreItem } from "./api";
import { catalogKey, sortPlugins } from "./sections";

const plugin = (slug: string, needs_setup = false) => ({ slug, needs_setup }) as PluginConfig;
const item = (slug: string, state: string, source_id: string | null = null) =>
  ({ slug, state, source_id }) as PluginStoreItem;

const slugs = (entries: { plugin: PluginConfig }[]) => entries.map((entry) => entry.plugin.slug);

test("a_plugin_that_needs_setup_is_listed_once_in_server_order", () => {
  const sections = sortPlugins(
    [plugin("d", true), plugin("a"), plugin("c", true), plugin("b")],
    [],
  );
  expect(slugs(sections.ready)).toEqual(["d", "c"]);
  expect(slugs(sections.installed)).toEqual(["a", "b"]);
});

test("store_items_become_cards_or_offers", () => {
  const sections = sortPlugins(
    [plugin("one"), plugin("two", true), plugin("three"), plugin("four"), plugin("five")],
    [
      item("new", "not_installed"),
      item("one", "update"),
      item("two", "replace"),
      item("three", "other_source", "s1"),
      item("four", "installed"),
      item("five", "bundled"),
    ],
  );
  expect(sections.available.map((entry) => entry.slug)).toEqual(["new"]);
  expect(sections.ready[0]?.offers.map((offer) => offer.kind)).toEqual(["replace"]);
  expect(sections.installed.map((entry) => entry.offers.map((offer) => offer.kind))).toEqual([
    ["update"],
    ["other_source"],
    [],
    [],
  ]);
});

test("an_old_store_answer_never_offers_an_installed_plugin_as_new", () => {
  const sections = sortPlugins([plugin("new")], [item("new", "not_installed")]);
  expect(sections.available).toEqual([]);
  expect(sections.installed[0]?.offers).toEqual([]);
});

test("the_same_plugin_from_two_sources_stays_two_entries", () => {
  const { available } = sortPlugins(
    [],
    [item("new", "not_installed"), item("new", "not_installed", "s1")],
  );
  expect(available).toHaveLength(2);
  expect(new Set(available.map(catalogKey)).size).toBe(2);
});
