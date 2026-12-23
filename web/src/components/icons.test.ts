import { expect, test } from "vitest";

// An icon component renders nothing for a name its glyph set lacks, so a
// missing glyph goes unnoticed; this reads the sources for the names used.
const sources = import.meta.glob<string>(["../**/*.ts", "../**/*.tsx", "!../**/*.test.*"], {
  query: "?raw",
  import: "default",
  eager: true,
});

/** Icon component module → the module holding its glyphs. */
const SETS: Record<string, string> = {
  "/components/HeroIcon": "/components/heroicons.generated.ts",
  "/features/accounts/kit": "/features/accounts/heroIcons.generated.ts",
  "/features/collections/heroIcons": "/features/collections/heroIcons.tsx",
  "/features/downloads/heroIcons": "/features/downloads/heroIcons.tsx",
  "/features/indexers/heroicon": "/features/indexers/heroicons.generated.ts",
  "/features/library/HeroIcon": "/features/library/heroIcons.generated.ts",
  "/features/plugins/HeroIcon": "/features/plugins/heroicons.generated.ts",
};

const pathOf = (from: string, spec = ".") =>
  new URL(spec, `file:///src/components/${from}`).pathname;
const files = new Map(
  Object.entries(sources).map(([path, text]) => [pathOf(path, "").replace("/src", ""), text]),
);

const glyphs = (set: string) =>
  new Set(
    [...(files.get(set) ?? "").matchAll(/^\s+"?([a-z0-9][a-z0-9-]*)"?:\s/gm)].map((m) => m[1]),
  );

const USES = [
  /<HeroIcon\b[^>]*?\bname="(?:hero-)?([a-z0-9-]+)"/g,
  /\bicon(?:=|: )"hero-([a-z0-9-]+)"/g,
  // Either side of a choice: `name={done ? "hero-a" : "hero-b"}`.
  /[?:] "hero-([a-z0-9-]+)"/g,
];

test("every_hero_icon_used_has_its_glyph", () => {
  const missing: string[] = [];
  let checked = 0;
  for (const [file, text] of files) {
    const imported = [...text.matchAll(/import \{([^}]*)\} from "(\.[^"]+)"/g)].find((m) =>
      /\bHeroIcon\b/.test(m[1] ?? ""),
    );
    // The admin hub list has no component of its own; the shared page chrome renders it.
    const module = imported
      ? new URL(imported[2] ?? "", `file://${file}`).pathname
      : file === "/app/adminNav.ts"
        ? "/components/HeroIcon"
        : undefined;
    const set = module && SETS[module];
    if (!set) {
      continue;
    }
    const known = glyphs(set);
    expect(known.size, set).toBeGreaterThan(0);
    for (const use of USES) {
      for (const [, name = ""] of text.matchAll(use)) {
        checked += 1;
        if (!known.has(name)) {
          missing.push(`${file}: ${name}`);
        }
      }
    }
  }
  expect(checked).toBeGreaterThan(100);
  expect(missing).toEqual([]);
});
