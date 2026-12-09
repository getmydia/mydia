import { describe, expect, it } from 'vitest';
import { findSeoProblems } from './check-seo.mjs';

const ORIGIN = 'https://www.mydia.dev';

function good(path, overrides = {}) {
  const tags = {
    title: '<title>T</title>',
    description: '<meta name="description" content="D">',
    canonical: `<link rel="canonical" href="${ORIGIN}/${path}">`,
    ogImage: `<meta property="og:image" content="${ORIGIN}/_astro/x.jpg">`,
    jsonLd: '<script type="application/ld+json">{"@context":"https://schema.org"}</script>',
    ...overrides,
  };
  return `<html><head>${Object.values(tags).join('')}</head><body></body></html>`;
}

function fixture() {
  const pages = new Map([
    ['index.html', good('')],
    ['player/index.html', good('player/')],
    ['404.html', '<html><head><title>Not found</title></head></html>'],
  ]);
  const files = new Set([...pages.keys(), 'robots.txt', 'sitemap-index.xml', 'sitemap-0.xml']);
  const sitemaps = [`<urlset><url><loc>${ORIGIN}/</loc></url><url><loc>${ORIGIN}/player/</loc></url></urlset>`];
  return { pages, files, sitemaps };
}

describe('findSeoProblems', () => {
  it('accepts a clean build, including a 404 page without a canonical', () => {
    const { pages, files, sitemaps } = fixture();
    expect(findSeoProblems(pages, files, sitemaps)).toEqual([]);
  });

  it('flags each missing head tag', () => {
    const { pages, files, sitemaps } = fixture();
    pages.set('a/index.html', good('a/', { title: '' }));
    pages.set('b/index.html', good('b/', { description: '' }));
    pages.set('c/index.html', good('c/', { canonical: '' }));
    pages.set('d/index.html', good('d/', { ogImage: '' }));
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems).toHaveLength(4);
    expect(problems.find((p) => p.includes('a/index.html'))).toContain('title');
    expect(problems.find((p) => p.includes('b/index.html'))).toContain('description');
    expect(problems.find((p) => p.includes('c/index.html'))).toContain('canonical');
    expect(problems.find((p) => p.includes('d/index.html'))).toContain('og:image');
  });

  it('flags a canonical on another host', () => {
    const { pages, files, sitemaps } = fixture();
    pages.set('player/index.html', good('player/', { canonical: '<link rel="canonical" href="https://mydia.dev/player/">' }));
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems.some((p) => p.includes('player/index.html') && p.includes('canonical'))).toBe(true);
  });

  it('flags a relative og:image', () => {
    const { pages, files, sitemaps } = fixture();
    pages.set('player/index.html', good('player/', { ogImage: '<meta property="og:image" content="/_astro/x.jpg">' }));
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain('og:image');
  });

  it('flags JSON-LD that does not parse', () => {
    const { pages, files, sitemaps } = fixture();
    pages.set('player/index.html', good('player/', { jsonLd: '<script type="application/ld+json">{"@context":</script>' }));
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain('JSON-LD');
  });

  it('flags missing robots.txt, sitemap-index.xml and 404.html', () => {
    const { pages, files, sitemaps } = fixture();
    pages.delete('404.html');
    for (const f of ['robots.txt', 'sitemap-index.xml', '404.html']) files.delete(f);
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems).toHaveLength(3);
    for (const f of ['robots.txt', 'sitemap-index.xml', '404.html']) {
      expect(problems.some((p) => p.includes(f))).toBe(true);
    }
  });

  it('flags sitemap URLs that are not a page canonical', () => {
    const { pages, files } = fixture();
    const sitemaps = [
      `<urlset><url><loc>${ORIGIN}/</loc></url><url><loc>${ORIGIN}/player/</loc></url>` +
        `<url><loc>${ORIGIN}/player</loc></url><url><loc>${ORIGIN}/404/</loc></url></urlset>`,
    ];
    const problems = findSeoProblems(pages, files, sitemaps);
    expect(problems).toHaveLength(2);
    expect(problems.every((p) => p.includes('sitemap'))).toBe(true);
  });

  it('flags a build with no numbered sitemap', () => {
    const { pages, files } = fixture();
    const problems = findSeoProblems(pages, files, []);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain('sitemap');
  });
});
