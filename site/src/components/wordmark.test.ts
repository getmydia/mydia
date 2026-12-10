import { readFileSync } from 'node:fs';
import { experimental_AstroContainer as AstroContainer } from 'astro/container';
import { describe, expect, it } from 'vitest';
import Header from './Header.astro';
import Wordmark from './Wordmark.astro';

// The brand rules (design/brand/README.md): the wordmark is the drawn
// artwork, never "mydia" typed in a font, and the name in text is "Mydia".
describe('Wordmark', () => {
  it('draws the brand paths in the current text colour', async () => {
    const container = await AstroContainer.create();
    const html = await container.renderToString(Wordmark, { props: { class: 'h-6' } });

    expect(html).toContain('viewBox="0 0 610 230"');
    expect(html).toContain('stroke="currentColor"');
    expect(html).toContain('aria-hidden="true"');
    expect(html).toContain('h-6');
    expect(html).not.toContain('#0f172a');
  });
});

describe('Header', () => {
  it('shows the wordmark and names the home link "Mydia" for screen readers', async () => {
    const container = await AstroContainer.create();
    const html = await container.renderToString(Header);

    expect(html).toContain('viewBox="0 0 610 230"');
    expect(html).toMatch(/<span class="sr-only">Mydia<\/span>/);
    expect(html).not.toMatch(/>\s*mydia\s*</);
  });
});

describe('brand fonts', () => {
  const css = readFileSync(new URL('../styles/global.css', import.meta.url), 'utf8');

  it('self-hosts Inter and Outfit with a system fallback', () => {
    expect(css).toContain('url("/fonts/inter-latin-wght-normal.woff2")');
    expect(css).toContain('url("/fonts/outfit-latin-wght-normal.woff2")');
    expect(css).not.toContain('fonts.googleapis.com');
    expect(css).toMatch(/--font-sans:\s*"Inter",\s*ui-sans-serif/);
    expect(css).toMatch(/--font-display:\s*"Outfit",\s*"Inter",\s*ui-sans-serif/);
  });

  it('swaps every face in without blocking text', () => {
    const faces = css.match(/@font-face\s*\{[^}]*\}/g) ?? [];
    expect(faces.length).toBeGreaterThan(0);
    for (const face of faces) expect(face).toContain('font-display: swap');
  });
});
