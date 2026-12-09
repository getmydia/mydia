// Pure helpers behind components/Seo.astro.
// See design/specs/2026-12-09-site-seo-design.md.

export const SITE_ORIGIN = 'https://www.mydia.dev';

export type JsonLdNode = Record<string, unknown>;

/**
 * The canonical URL for a page path. Cloudflare Pages 308s `/player` to
 * `/player/`, so page canonicals end in a slash; a path whose last segment
 * has an extension (`/rss.xml`) is a file and keeps its exact name.
 */
export function canonicalUrl(pathname: string, site: URL): string {
  const last = pathname.split('/').pop() ?? '';
  const path = pathname.endsWith('/') || last.includes('.') ? pathname : `${pathname}/`;
  return new URL(path, site).href;
}

/** Resolves a built asset path (`/_astro/x.jpg`) against the site. */
export function absoluteUrl(src: string, site: URL): string {
  return new URL(src, site).href;
}

/**
 * A schema.org `@graph` as JSON for a `<script type="application/ld+json">`
 * body. Every `<` is escaped so page text such as `</script>` cannot close
 * the element; JSON parsers read `<` back as `<`.
 */
export function jsonLdScript(nodes: JsonLdNode[]): string {
  return JSON.stringify({ '@context': 'https://schema.org', '@graph': nodes }).replace(/</g, '\\u003c');
}

/** The Organization and WebSite nodes every page carries. */
export function siteNodes(site: URL): JsonLdNode[] {
  const url = new URL('/', site).href;
  return [
    {
      '@type': 'Organization',
      name: 'Mydia',
      url,
      logo: new URL('/img/logo.svg', site).href,
      sameAs: ['https://github.com/getmydia/mydia'],
    },
    { '@type': 'WebSite', name: 'Mydia', url },
  ];
}
