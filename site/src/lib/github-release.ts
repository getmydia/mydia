import { hasServer, newestServerRelease, type GitHubRelease } from './release-assets';
import { FEED_URL, parseFeed, type ReleaseFeed } from './release-feed';

const RELEASE_API = 'https://api.github.com/repos/getmydia/mydia/releases/latest';

const RELEASES_API = 'https://api.github.com/repos/getmydia/mydia/releases?per_page=50';
const TTL_SECONDS = 600;

/**
 * The newest non-prerelease. /releases/latest skips prereleases, so this tracks
 * the stable channel exactly the way Docker :latest and the Flatpak stable
 * remote already do, with no extra configuration.
 *
 * Returns null on every failure. Callers redirect to FALLBACK_URL rather than
 * surfacing an error: a button that occasionally lands on the releases page is
 * a nuisance, one that returns 502 is a broken page.
 */
export function fetchLatestRelease(): Promise<GitHubRelease | null> {
  return fetchCached(RELEASE_API, TTL_SECONDS, parseRelease);
}

/**
 * The release the server downloads come from: the latest stable one, or the
 * newest beta while no stable release carries the server (0.21 and earlier are
 * Docker only). Null on every failure.
 */
export async function fetchServerRelease(): Promise<GitHubRelease | null> {
  const latest = await fetchLatestRelease();
  // A failed lookup is not "no stable server": do not hand out a beta for it.
  if (!latest || hasServer(latest)) return latest;
  return fetchCached(RELEASES_API, TTL_SECONDS, (body) => {
    const releases = parseJson(body);
    return Array.isArray(releases) ? newestServerRelease(releases) : null;
  });
}

/**
 * updates.mydia.dev/releases.json, the feed behind the player's Release track
 * setting. Cached for a minute only: dev builds land several times a day, and
 * the feed itself is a static file on the same CDN.
 *
 * Returns null on every failure, like fetchLatestRelease.
 */
export function fetchReleaseFeed(): Promise<ReleaseFeed | null> {
  return fetchCached(FEED_URL, 60, parseFeed);
}

function parseRelease(body: string): GitHubRelease | null {
  const parsed = parseJson(body) as GitHubRelease | null;
  // Without an assets array there is nothing to resolve against.
  return Array.isArray(parsed?.assets) ? parsed : null;
}

function parseJson(body: string): unknown {
  try {
    return JSON.parse(body);
  } catch {
    return null;
  }
}

/**
 * One cache entry per URL, shared by every route that reads it, so a colo makes
 * at most one upstream call per TTL regardless of which buttons get clicked.
 * Only a body [parse] accepts is cached.
 */
async function fetchCached<T>(
  url: string,
  ttlSeconds: number,
  parse: (body: string) => T | null,
): Promise<T | null> {
  // caches.default is a Workers global with no DOM equivalent, so it needs a
  // cast to survive the DOM-typed Astro project this file lives in.
  const cache = (caches as unknown as { default: Cache }).default;

  const cached = await cache.match(url);
  if (cached) return parse(await readBody(cached));

  let response: Response;
  try {
    response = await fetch(url, {
      headers: {
        // GitHub rejects API requests that arrive without a User-Agent.
        'User-Agent': 'mydia.dev-download-resolver',
        Accept: 'application/json',
      },
    });
  } catch {
    return null;
  }
  if (!response.ok) return null;

  const body = await readBody(response);
  const parsed = parse(body);
  if (parsed === null) return null;

  await cache.put(
    url,
    new Response(body, {
      headers: {
        'Content-Type': 'application/json',
        'Cache-Control': `public, max-age=${ttlSeconds}`,
      },
    }),
  );
  return parsed;
}

/**
 * A body that cannot be read (a dropped connection, bad encoding) parses as
 * nothing, so callers fall back instead of the route throwing.
 */
async function readBody(response: Response): Promise<string> {
  try {
    return await response.text();
  } catch {
    return '';
  }
}
