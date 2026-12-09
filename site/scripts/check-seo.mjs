// Checks the built site (dist/) for what search engines and link previews
// need: a title, description, canonical on the site origin and an absolute
// og:image on every page, parseable JSON-LD, robots.txt, the sitemap and a
// 404 page, and a sitemap that lists only page canonicals.
// See design/specs/2026-12-09-site-seo-design.md.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ORIGIN = 'https://www.mydia.dev';
const REQUIRED_FILES = ['robots.txt', 'sitemap-index.xml', '404.html'];

function walk(dir) {
  return readdirSync(dir).flatMap((name) => {
    const full = join(dir, name);
    return statSync(full).isDirectory() ? walk(full) : [full];
  });
}

const attr = (html, pattern) => html.match(pattern)?.[1]?.trim() ?? '';

function headTags(html) {
  return {
    title: attr(html, /<title>([^<]*)<\/title>/),
    description: attr(html, /<meta name="description" content="([^"]*)"/),
    canonical: attr(html, /<link rel="canonical" href="([^"]*)"/),
    ogImage: attr(html, /<meta property="og:image" content="([^"]*)"/),
    jsonLd: [...html.matchAll(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/g)].map((m) => m[1]),
  };
}

// pages: Map<"player/index.html", html>; files: Set of every path in dist;
// sitemaps: the text of each numbered sitemap file. One message per problem.
export function findSeoProblems(pages, files, sitemaps, origin = ORIGIN) {
  const problems = [];
  const canonicals = new Set();

  for (const [file, html] of pages) {
    if (file === '404.html') continue;
    const tags = headTags(html);
    if (!tags.title) problems.push(`${file}: missing <title>`);
    if (!tags.description) problems.push(`${file}: missing meta description`);
    if (!tags.canonical.startsWith(`${origin}/`)) {
      problems.push(`${file}: canonical must start with ${origin}/ (got "${tags.canonical}")`);
    } else {
      canonicals.add(tags.canonical);
    }
    if (!tags.ogImage.startsWith('https://')) {
      problems.push(`${file}: og:image must be an absolute URL (got "${tags.ogImage}")`);
    }
    for (const body of tags.jsonLd) {
      try {
        JSON.parse(body);
      } catch {
        problems.push(`${file}: JSON-LD does not parse`);
      }
    }
  }

  for (const f of REQUIRED_FILES) {
    if (!files.has(f)) problems.push(`${f}: missing from the build`);
  }

  if (sitemaps.length === 0) problems.push('sitemap: no numbered sitemap (sitemap-0.xml) in the build');
  for (const xml of sitemaps) {
    for (const [, loc] of xml.matchAll(/<loc>([^<]*)<\/loc>/g)) {
      if (!canonicals.has(loc)) problems.push(`sitemap: ${loc} is not the canonical of any page`);
    }
  }
  return problems;
}

function main() {
  const dist = fileURLToPath(new URL('../dist', import.meta.url));
  const all = walk(dist).map((f) => relative(dist, f).split(sep).join('/'));
  const pages = new Map(
    all.filter((f) => f.endsWith('.html')).map((f) => [f, readFileSync(join(dist, f), 'utf8')]),
  );
  const sitemaps = all
    .filter((f) => /^sitemap-\d+\.xml$/.test(f))
    .map((f) => readFileSync(join(dist, f), 'utf8'));
  const problems = findSeoProblems(pages, new Set(all), sitemaps);
  for (const line of problems) console.error(line);
  console.log(`${pages.size} pages checked, ${problems.length} problems`);
  process.exit(problems.length ? 1 : 0);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
