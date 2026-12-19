/**
 * Media image URLs (Global Constraints, "Media images"): TMDB paths become
 * `https://image.tmdb.org/t/p/{size}{path}`; values starting with `http` or
 * `/generated/` are already URLs and pass through.
 */
const TMDB = "https://image.tmdb.org/t/p/";

export const NO_POSTER = "/images/no-poster.svg";

type Path = string | null | undefined;

function imageUrl(path: Path, size: string): string | null {
  if (!path) {
    return null;
  }
  if (path.startsWith("http") || path.startsWith("/generated/")) {
    return path;
  }
  return `${TMDB}${size}${path}`;
}

/** Poster, `w500` by default (`w342` on home cards); the placeholder when missing. */
export const posterUrl = (path: Path, size = "w500"): string => imageUrl(path, size) ?? NO_POSTER;
export const backdropUrl = (path: Path, size = "w1280") => imageUrl(path, size);
export const stillUrl = (path: Path, size = "w300") => imageUrl(path, size);
export const profileUrl = (path: Path, size = "w185") => imageUrl(path, size);

/** The poster shown for an item: its override, else the metadata poster. */
export function effectivePoster(item: {
  poster_override?: string | null;
  metadata?: { poster_path?: string | null } | null;
}): string | null {
  return item.poster_override || item.metadata?.poster_path || null;
}
