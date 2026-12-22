import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { SERVER_THEME_COUNT, playerThemes, serverThemes, serverThemesHeading } from './themes';

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

describe('themes', () => {
  // The built-in themes of the web UI, id to base colour, from its LIGHT and
  // DARK maps.
  const serverBases = () => {
    const src = read('../../../web/src/app/theme.ts');
    const bases = new Map<string, string>();
    for (const map of src.matchAll(/^const (?:LIGHT|DARK)\b[^{]*\{([^}]*)\}/gm)) {
      for (const m of map[1].matchAll(/"?([\w-]+)"?: "(#[0-9a-fA-F]{6})"/g)) {
        bases.set(m[1], m[2].toLowerCase());
      }
    }
    return bases;
  };

  it('every server theme id exists in the web UI', () => {
    const bases = serverBases();
    expect(serverThemes).toHaveLength(6);
    for (const t of serverThemes) {
      expect(bases.has(t.id), t.id).toBe(true);
      expect(t.swatch.toLowerCase()).toBe(bases.get(t.id));
    }
  });

  it('the /server heading count matches the web UI', () => {
    const count = serverBases().size;
    expect(SERVER_THEME_COUNT).toBe(count);
    expect(serverThemesHeading.startsWith(`${count} themes`)).toBe(true);
  });

  it('every player preset exists in ThemePreset', () => {
    const src = read('../../../player/lib/core/theme/theme_preset.dart');
    const body = src.slice(src.indexOf('enum ThemePreset {') + 'enum ThemePreset {'.length);
    const names = body
      .slice(0, body.indexOf(';'))
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    expect(playerThemes).toHaveLength(3);
    for (const t of playerThemes) {
      expect(names).toContain(t.id);
      expect(t.id).not.toBe('macos');
    }
  });
});
