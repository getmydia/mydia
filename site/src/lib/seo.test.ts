import { describe, expect, it } from 'vitest';
import { absoluteUrl, canonicalUrl, jsonLdScript, siteNodes } from './seo';

const site = new URL('https://www.mydia.dev');

describe('canonicalUrl', () => {
  it('keeps the home page at the origin with a slash', () => {
    expect(canonicalUrl('/', site)).toBe('https://www.mydia.dev/');
  });

  it('adds the trailing slash Cloudflare Pages redirects to', () => {
    expect(canonicalUrl('/player', site)).toBe('https://www.mydia.dev/player/');
  });

  it('leaves a path that already ends in a slash alone', () => {
    expect(canonicalUrl('/blog/mydia-player/', site)).toBe('https://www.mydia.dev/blog/mydia-player/');
  });

  it('does not add a slash to a file', () => {
    expect(canonicalUrl('/rss.xml', site)).toBe('https://www.mydia.dev/rss.xml');
  });
});

describe('absoluteUrl', () => {
  it('resolves a built asset path against the site', () => {
    expect(absoluteUrl('/_astro/a.jpg', site)).toBe('https://www.mydia.dev/_astro/a.jpg');
  });

  it('leaves an absolute URL unchanged', () => {
    expect(absoluteUrl('https://cdn.example/a.jpg', site)).toBe('https://cdn.example/a.jpg');
  });
});

describe('jsonLdScript', () => {
  it('cannot close its own script element, and still round-trips', () => {
    const headline = '</script><b>"x"';
    const out = jsonLdScript([{ '@type': 'BlogPosting', headline }]);
    expect(out).not.toContain('<');
    const parsed = JSON.parse(out);
    expect(parsed['@context']).toBe('https://schema.org');
    expect(parsed['@graph'][0].headline).toBe(headline);
  });
});

describe('siteNodes', () => {
  it('describes the organization and the website', () => {
    const nodes = siteNodes(site);
    const org = nodes.find((n) => n['@type'] === 'Organization');
    const web = nodes.find((n) => n['@type'] === 'WebSite');
    expect(org?.url).toBe('https://www.mydia.dev/');
    expect(org?.logo).toBe('https://www.mydia.dev/img/logo.svg');
    expect(org?.sameAs).toEqual(['https://github.com/getmydia/mydia']);
    expect(web?.url).toBe('https://www.mydia.dev/');
    expect(web?.name).toBe('Mydia');
  });
});
