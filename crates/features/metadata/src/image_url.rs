//! `Mydia.Metadata.ImageUrl`: TMDB relative paths to CDN URLs; full URLs
//! (TVDB artwork) and `/generated/` paths pass through.

const TMDB_BASE: &str = "https://image.tmdb.org/t/p";

/// `image_url/2` with an explicit TMDB size (`w500`, `original`, ...).
pub fn image_url(path: Option<&str>, size: &str) -> Option<String> {
    let path = path.filter(|p| !p.is_empty())?;
    if path.starts_with("http") || path.starts_with("/generated/") {
        return Some(path.to_owned());
    }
    let sep = if path.starts_with('/') { "" } else { "/" };
    Some(format!("{TMDB_BASE}/{size}{sep}{path}"))
}

/// A poster at `w500`.
pub fn poster_url(path: Option<&str>) -> Option<String> {
    image_url(path, "w500")
}

/// A backdrop at `w1280` (TMDB originals are needlessly large).
pub fn backdrop_url(path: Option<&str>) -> Option<String> {
    image_url(path, "w1280")
}

/// A cast or crew photo at `w185`.
pub fn profile_url(path: Option<&str>) -> Option<String> {
    image_url(path, "w185")
}

/// An episode still at `w300`.
pub fn still_url(path: Option<&str>) -> Option<String> {
    image_url(path, "w300")
}
