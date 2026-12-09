# Technical SEO for www.mydia.dev and docs.mydia.dev

## Goal

Make the marketing site and the docs correctly crawlable and indexable, and
give shared links a proper preview. This is a technical fix-up: no new pages,
no copy rewrites, no keyword work.

Success means both hosts serve a `robots.txt` and a sitemap, every page names
one canonical URL on the host that actually serves it, missing URLs return a
real 404, and search engines see one copy of each docs page instead of
seventeen.

## What is wrong today (audited 2026-12-09)

### www.mydia.dev (Astro 7, Cloudflare Pages project `mydia-site`)

- The apex `mydia.dev` 301s to `www.mydia.dev` at Cloudflare, but
  `site/astro.config.mjs` sets `site: 'https://mydia.dev'`.
- There is no `robots.txt`, no sitemap and no `404.html`. Cloudflare Pages
  therefore answers every unknown path, `/robots.txt` and
  `/sitemap-index.xml` included, with the homepage and status 200: every
  missing URL is a soft 404.
- `site/src/layouts/Base.astro` emits a title and description only. There is
  no `<link rel="canonical">`, no Open Graph or Twitter tags, no share image
  and no structured data.

### docs.mydia.dev (MkDocs Material + mike 2.2, GitHub Pages from `gh-pages`)

- mike has published 17 versions (`0.7.4` through `0.20.0`, plus `dev`). Each
  page's canonical names its own version, so search engines index 17
  competing copies and split ranking across stale ones.
- The root is a mike redirect page with a 1-second meta refresh to
  `/latest/` and no canonical.
- The sitemap under `/latest/` lists `/0.20.0/...` URLs, so the URL that
  ranks changes with every release.
- There is no `robots.txt` at the root.

## Decisions

| Question | Decision |
| --- | --- |
| Scope | Technical fix-up only |
| Canonical host for the site | `www.mydia.dev`, matching the live redirect; no Cloudflare change |
| Docs versions | Keep them browsable; every version points search engines at `/latest/` |
| Share image | One image per site, generated from an existing asset; blog posts may override |
| SEO head | Our own small component, not `astro-seo` |
| Sitemap | `@astrojs/sitemap` (Astro's official integration) |
| Per-page generated cards (satori) | Not now: two dependencies and a font pipeline for eight pages |

## Design

### 1. www.mydia.dev

**Config.** `site/astro.config.mjs` sets `site: 'https://www.mydia.dev'` and
adds the `@astrojs/sitemap` integration, excluding only the 404 page.
Pages are served with a trailing slash (`/player` 308s to `/player/`), so
canonicals and sitemap URLs end in `/`. The integration writes `sitemap-index.xml` and `sitemap-0.xml` to
`dist/`.

**robots.txt.** `site/public/robots.txt` allows everything and names
`Sitemap: https://www.mydia.dev/sitemap-index.xml`.

**404.** `site/src/pages/404.astro` renders through `Base` with a short
message and links to the home page, Download and the docs. Cloudflare Pages
serves `404.html` with status 404 for unmatched paths once the file exists,
which ends the soft 404s.

**Head component.** `site/src/components/Seo.astro`, rendered inside
`Base.astro`'s `<head>`, takes `title`, `description`, `image` and `type`
from `Base`'s props (the last two optional) and emits:

- `<link rel="canonical">`: `Astro.url.pathname` resolved against
  `Astro.site`, so always on `https://www.mydia.dev`.
- Open Graph: `og:title`, `og:description`, `og:url` (the canonical),
  `og:image` (absolute URL), `og:image:width`, `og:image:height`,
  `og:type` (`website`, or `article` on blog posts), `og:site_name` (`Mydia`).
- `twitter:card` set to `summary_large_image`. Twitter falls back to the OG
  tags for the rest.
- JSON-LD, one `<script type="application/ld+json">` holding a `@graph`:
  - every page: `Organization` (name, url, logo, `sameAs` the GitHub repo)
    and `WebSite` (name, url);
  - `/player` and `/server`: a `SoftwareApplication` with name,
    `applicationCategory: MultimediaApplication`, `operatingSystem` (the
    platform list each page already states), `offers` with price `0`, and
    the license URL;
  - blog posts: `BlogPosting` with headline, description, `datePublished`,
    image and author `Organization`.

`Base` passes a JSON-LD fragment prop through from the pages that need the
`SoftwareApplication` or `BlogPosting` node, so the page owns its facts and
`Seo.astro` only assembles the graph.

**Share image.** A 1200×630 image cropped from
`site/src/assets/screenshots/player-desktop.png` at build time with Astro's
`getImage` (`fit: 'cover'`). `Seo.astro` uses it unless the page passes its
own. The blog collection schema in `site/src/content.config.ts` gains an
optional `image` field (Astro's `image()` helper) that a post can set.

**Build check.** `site/scripts/check-seo.mjs`, run as `npm run check-seo`
after `npm run build` in `.github/workflows/deploy-site.yml`, walks `dist/`
the way `check-links.mjs` does and fails the deploy when:

- any HTML page except `404.html` lacks a non-empty `<title>`, a meta
  description, a canonical starting with `https://www.mydia.dev/`, or an
  absolute `og:image`;
- any page's JSON-LD does not parse as JSON;
- `robots.txt`, `sitemap-index.xml` or `404.html` is missing;
- the sitemap lists a URL outside `https://www.mydia.dev/`.

Its pure function gets vitest coverage in `site/scripts/check-seo.test.mjs`,
as `check-links.mjs` does.

### 2. docs.mydia.dev

**Canonical version.** `mkdocs.yml` declares the mike plugin explicitly with
`canonical_version: latest`. Every build from then on, each release and
`dev`, emits canonicals and sitemap entries under `/latest/`. mike applies it by rewriting `site_url` in `on_config`, which moves both the
canonicals and `sitemap.xml`.

**Redirect pages.** A custom `redirect_template` makes the root and alias
redirects an immediate refresh (`content="0; url=..."`) that also carries
`<link rel="canonical">` to the target under `/latest/`.

**Social tags.** `docs/overrides/main.html`'s `extrahead` block adds
`og:title`, `og:description` (from `page.meta.description`, else
`config.site_description`), `og:url` (the page's canonical), `og:image`,
`og:type`, `og:site_name` and `twitter:card`. The image is one static
1200×630 file under `docs/assets/`. Material's own `social` plugin is not
used: it needs Cairo and Pillow on every docs build.

**Already-deployed versions.** mike never rebuilds old versions, so they keep
their self-canonicals. A rerunnable script, `scripts/docs-seo-gh-pages.sh`,
operates on a checkout of `gh-pages` and:

1. writes `robots.txt` at the root: allow all,
   `Sitemap: https://docs.mydia.dev/latest/sitemap.xml`;
2. rewrites the root `index.html` from the custom redirect template, so the
   instant redirect does not wait for the next release;
3. for every version directory, the `latest` target included, and for every
   HTML page whose canonical names its own version (on `docs.mydia.dev` or
   the old `getmydia.github.io/mydia` host) or already names `/latest/`:
   - if the same relative path exists under the `latest` target, the
     canonical becomes (or stays) `https://docs.mydia.dev/latest/<path>`;
   - otherwise the canonical is replaced with
     `<meta name="robots" content="noindex">`. Versions built with
     `canonical_version: latest` already name `/latest/`, so a page removed
     in a later release is caught here too.

A page gets a canonical or a `noindex`, never both: the pair sends search
engines contradictory signals. The script is idempotent and commits nothing
itself; the operator reviews the diff and pushes. It is run once after the
docs change has been released, and can be rerun after any release. mike only
rewrites its own version directories and `versions.json`, so `robots.txt`
survives later deploys.

### 3. Rollout and verification

One PR carries both sites' changes and this spec. After it merges, the site
deploys on push; the docs pick up the mike settings at the next docs deploy
(`dev` on push, versions on release). The `gh-pages` script runs after that.

Verification after each deploy, with `curl`:

- `https://www.mydia.dev/<junk>` returns 404;
- `https://www.mydia.dev/robots.txt` is text and
  `https://www.mydia.dev/sitemap-index.xml` is XML;
- homepage, `/player` and a blog post carry the canonical, OG tags and
  JSON-LD; Google's Rich Results Test accepts the JSON-LD;
- `https://docs.mydia.dev/robots.txt` exists, `/latest/sitemap.xml` lists
  `/latest/` URLs, and a page under an old version names its `/latest/`
  counterpart as canonical.

Outside the repo, the owner adds both hosts to Google Search Console and Bing
Webmaster Tools (DNS TXT verification through Cloudflare) and submits the two
sitemaps. That is the only way to see whether indexing improves.

## Out of scope

- New pages, comparison or landing content, keyword targeting.
- Per-page descriptions for docs pages that have none (they fall back to
  `site_description`).
- Changing the apex-to-www redirect.
- Generated per-page share images.
- `web.mydia.dev`, the plugin index and the appcast host.
