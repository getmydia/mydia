//! `Mydia.Metadata.NfoWriter`: generates and writes Jellyfin-compatible `.nfo`
//! metadata files beside media files.
//!
//! The XML generation is pure: movie, TV show, season and episode documents
//! have Mydia's header, node order and escaping; `maybe_write_nfos` loads the
//! item through the library's public [`Library::nfo_target`] and writes each
//! enabled library path's files through [`Storage`] (local directories and
//! `s3://` objects alike, with Elixir's `Storage.at` + `Storage.put_binary`
//! path). Removal (`NfoWriter.delete_nfo_for_file/1`) lives in `library`'s
//! trash/delete code because it needs no XML.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use mydia_library::Library;
use mydia_library::duplicates::season_from_segment;
use mydia_library::nfo::{NfoEpisode, NfoFile, NfoLibraryPath, NfoMediaItem};
use mydia_library::storage::{Storage, join};
use serde_json::{Map, Value};
use uuid::Uuid;

/// `NfoWriter.maybe_write_nfos/1`: writes the item's `.nfo` sidecars for
/// every active file in a library path with `write_nfo` enabled
/// (`tvshow.nfo`, `season.nfo` for detected season folders, and
/// `<filename>.nfo` for each movie or episode file). Individual write
/// failures are logged; loading the item can fail.
pub async fn maybe_write_nfos(library: &Library, media_item_id: Uuid) -> Result<(), String> {
    let Some(item) = library
        .nfo_target(media_item_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Err(format!("media item {media_item_id} not found"));
    };
    do_write_nfos(library, &item).await;
    Ok(())
}

async fn do_write_nfos(library: &Library, item: &NfoMediaItem) {
    if item.metadata_json.is_none() {
        return;
    }
    let Some(metadata) = parse_metadata(item.metadata_json.as_deref()) else {
        tracing::warn!(
            media_item_id = %item.id,
            "NFO export failed: stored metadata is not a JSON object"
        );
        return;
    };
    let storage = library.storage();
    let mut seen = HashSet::new();
    let library_paths: Vec<&NfoLibraryPath> = item
        .library_paths
        .iter()
        .filter(|path| path.write_nfo && seen.insert(path.id))
        .collect();
    for library_path in library_paths {
        write_for_media_item(&storage, item, Some(&metadata), library_path).await;
    }
}

async fn write_for_media_item(
    storage: &Storage,
    item: &NfoMediaItem,
    metadata: Option<&NfoMetadata>,
    library_path: &NfoLibraryPath,
) {
    let files = active_files(item, library_path);
    if files.is_empty() {
        return;
    }
    match item.media_type.as_str() {
        "movie" => write_movie_nfos(storage, item, metadata, library_path, &files).await,
        "tv_show" => write_tv_show_nfos(storage, item, metadata, library_path, &files).await,
        _ => {}
    }
}

async fn write_movie_nfos(
    storage: &Storage,
    item: &NfoMediaItem,
    metadata: Option<&NfoMetadata>,
    library_path: &NfoLibraryPath,
    files: &[NfoFile],
) {
    let xml = match metadata {
        Some(meta) => movie_xml(item, meta),
        None => build_xml(
            "movie",
            vec![xml_element("title", Some(item.title.clone()))],
        ),
    };
    for file in files {
        let abs_path = join(&library_path.path, &file.relative_path);
        let nfo_path = format!("{}.nfo", rootname(&abs_path));
        let _ = write_nfo_file(storage, &nfo_path, &xml).await;
    }
}

async fn write_tv_show_nfos(
    storage: &Storage,
    item: &NfoMediaItem,
    metadata: Option<&NfoMetadata>,
    library_path: &NfoLibraryPath,
    files: &[NfoFile],
) {
    // Write tvshow.nfo in the show root directory.
    if let Some(show_root) = derive_show_root(files, library_path) {
        let xml = match metadata {
            Some(meta) => tvshow_xml(item, meta),
            None => build_xml(
                "tvshow",
                vec![xml_element("title", Some(item.title.clone()))],
            ),
        };
        let _ = write_nfo_file(storage, &join(&show_root, "tvshow.nfo"), &xml).await;
    }

    // Write season.nfo files for detected season folders.
    for (season_number, season_path) in detect_season_folders(files, library_path) {
        let xml = season_xml(metadata, season_number);
        let _ = write_nfo_file(storage, &join(&season_path, "season.nfo"), &xml).await;
    }

    // Write episode NFOs.
    write_episode_nfos(storage, item, library_path, files).await;
}

async fn write_episode_nfos(
    storage: &Storage,
    item: &NfoMediaItem,
    library_path: &NfoLibraryPath,
    files: &[NfoFile],
) {
    let episodes_by_id: HashMap<Uuid, &NfoEpisode> = item
        .episodes
        .iter()
        .map(|episode| (episode.id, episode))
        .collect();
    for file in files {
        let Some(episode) = file.episode_id.and_then(|id| episodes_by_id.get(&id)) else {
            continue;
        };
        let abs_path = join(&library_path.path, &file.relative_path);
        let xml = generate_episode_xml(item, episode);
        let nfo_path = format!("{}.nfo", rootname(&abs_path));
        let _ = write_nfo_file(storage, &nfo_path, &xml).await;
    }
}

fn active_files(item: &NfoMediaItem, library_path: &NfoLibraryPath) -> Vec<NfoFile> {
    item.files
        .iter()
        .filter(|file| file.library_path_id == library_path.id)
        .cloned()
        .collect()
}

/// Parsed fields of the item's stored provider metadata (`MediaMetadata`).
/// Read leniently from the JSON text, as Elixir's `MetadataType.map_to_struct/1`
/// fills missing struct fields with defaults.
#[derive(Debug, Default)]
struct NfoMetadata {
    title: Option<String>,
    original_title: Option<String>,
    year: Option<String>,
    rating: Option<String>,
    overview: Option<String>,
    tagline: Option<String>,
    runtime: Option<String>,
    status: Option<String>,
    imdb_id: Option<String>,
    genres: Vec<String>,
    cast: Vec<NfoCast>,
    directors: Vec<String>,
    seasons: Vec<NfoSeason>,
}

#[derive(Debug)]
struct NfoCast {
    name: Option<String>,
    character: Option<String>,
}

#[derive(Debug)]
struct NfoSeason {
    season_number: Option<i64>,
    name: Option<String>,
    overview: Option<String>,
}

fn parse_metadata(raw: Option<&str>) -> Option<NfoMetadata> {
    let object = serde_json::from_str::<Value>(raw?).ok()?;
    let Value::Object(map) = object else {
        return None;
    };
    Some(metadata_from_map(&map))
}

fn metadata_from_map(map: &Map<String, Value>) -> NfoMetadata {
    let cast = array(map.get("cast"))
        .iter()
        .filter_map(Value::as_object)
        .map(|member| NfoCast {
            name: scalar_string(member.get("name")),
            character: scalar_string(member.get("character")),
        })
        .collect();
    let directors = array(map.get("crew"))
        .iter()
        .filter_map(Value::as_object)
        .filter(|member| member.get("job").and_then(Value::as_str) == Some("Director"))
        .filter_map(|member| scalar_string(member.get("name")))
        .collect();
    let seasons = array(map.get("seasons"))
        .iter()
        .filter_map(Value::as_object)
        .map(|season| NfoSeason {
            season_number: season.get("season_number").and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
            }),
            name: scalar_string(season.get("name")),
            overview: scalar_string(season.get("overview")),
        })
        .collect();
    NfoMetadata {
        title: scalar_string(map.get("title")),
        original_title: scalar_string(map.get("original_title")),
        year: scalar_string(map.get("year")),
        rating: scalar_string(map.get("vote_average")),
        overview: scalar_string(map.get("overview")),
        tagline: scalar_string(map.get("tagline")),
        runtime: scalar_string(map.get("runtime")),
        status: scalar_string(map.get("status")),
        imdb_id: scalar_string(map.get("imdb_id")),
        genres: array(map.get("genres"))
            .iter()
            .filter_map(|value| scalar_string(Some(value)))
            .collect(),
        cast,
        directors,
        seasons,
    }
}

fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn scalar_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Some(integer.to_string())
            } else if let Some(integer) = number.as_u64() {
                Some(integer.to_string())
            } else {
                number.as_f64().map(float_string)
            }
        }
        other => Some(other.to_string()),
    }
}

/// Elixir's `to_string/1` on a float always keeps a decimal point: Rust's
/// `f64::to_string` prints `8` for `8.0`, Elixir prints `8.0`.
fn float_string(value: f64) -> String {
    let rendered = value.to_string();
    if rendered.contains(['.', 'e', 'E']) {
        rendered
    } else {
        format!("{rendered}.0")
    }
}

/// Generates movie NFO XML content (`NfoWriter.generate_movie_xml/1`).
pub fn generate_movie_xml(item: &NfoMediaItem) -> String {
    match parse_metadata(item.metadata_json.as_deref()) {
        Some(meta) => movie_xml(item, &meta),
        None => build_xml(
            "movie",
            vec![xml_element("title", Some(item.title.clone()))],
        ),
    }
}

fn movie_xml(item: &NfoMediaItem, meta: &NfoMetadata) -> String {
    let title = meta.title.clone().or_else(|| Some(item.title.clone()));
    let mut children = vec![
        xml_element("title", title.clone()),
        xml_element("originaltitle", meta.original_title.clone()),
        xml_element("sorttitle", title),
        xml_element("year", meta.year.clone()),
        xml_element("rating", meta.rating.clone()),
        xml_element("plot", meta.overview.clone()),
        xml_element("tagline", meta.tagline.clone()),
        xml_element("runtime", meta.runtime.clone()),
    ];
    children.extend(xml_repeated("genre", &meta.genres));
    children.extend(xml_uniqueids(item, meta));
    children.extend(xml_cast(&meta.cast));
    children.extend(xml_repeated("director", &meta.directors));
    build_xml("movie", children)
}

/// Generates TV show NFO XML content (`NfoWriter.generate_tvshow_xml/1`).
pub fn generate_tvshow_xml(item: &NfoMediaItem) -> String {
    match parse_metadata(item.metadata_json.as_deref()) {
        Some(meta) => tvshow_xml(item, &meta),
        None => build_xml(
            "tvshow",
            vec![xml_element("title", Some(item.title.clone()))],
        ),
    }
}

fn tvshow_xml(item: &NfoMediaItem, meta: &NfoMetadata) -> String {
    let title = meta.title.clone().or_else(|| Some(item.title.clone()));
    let mut children = vec![
        xml_element("title", title),
        xml_element("originaltitle", meta.original_title.clone()),
        xml_element("year", meta.year.clone()),
        xml_element("rating", meta.rating.clone()),
        xml_element("plot", meta.overview.clone()),
    ];
    children.extend(xml_repeated("genre", &meta.genres));
    children.push(xml_element("status", meta.status.clone()));
    children.extend(xml_uniqueids(item, meta));
    children.extend(xml_cast(&meta.cast));
    build_xml("tvshow", children)
}

/// Generates season NFO XML content (`NfoWriter.generate_season_xml/2`).
pub fn generate_season_xml(item: &NfoMediaItem, season_number: i32) -> String {
    let metadata = parse_metadata(item.metadata_json.as_deref());
    season_xml(metadata.as_ref(), season_number)
}

fn season_xml(metadata: Option<&NfoMetadata>, season_number: i32) -> String {
    let season = metadata.and_then(|meta| {
        meta.seasons
            .iter()
            .find(|season| season.season_number == Some(i64::from(season_number)))
    });
    let title = match season.and_then(|season| season.name.as_deref()) {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => format!("Season {season_number}"),
    };
    let overview = season.and_then(|season| season.overview.clone());
    build_xml(
        "season",
        vec![
            xml_element("title", Some(title)),
            xml_element("seasonnumber", Some(season_number.to_string())),
            xml_element("plot", overview),
        ],
    )
}

/// Generates episode NFO XML content (`NfoWriter.generate_episode_xml/2`).
pub fn generate_episode_xml(item: &NfoMediaItem, episode: &NfoEpisode) -> String {
    let empty = Map::new();
    let metadata = episode
        .metadata_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        });
    let map = metadata.as_ref().unwrap_or(&empty);
    let ep_title = scalar_string(map.get("name"));
    let ep_overview = scalar_string(map.get("overview"));
    let ep_runtime = scalar_string(map.get("runtime"));
    let ep_aired = parse_iso_date(scalar_string(map.get("air_date")));

    let title = ep_title.or_else(|| episode.title.clone());
    let aired = ep_aired.or_else(|| {
        episode
            .air_date
            .map(|date| date.format("%Y-%m-%d").to_string())
    });
    build_xml(
        "episodedetails",
        vec![
            xml_element("title", title),
            xml_element("showtitle", Some(item.title.clone())),
            xml_element("season", Some(episode.season_number.to_string())),
            xml_element("episode", Some(episode.episode_number.to_string())),
            xml_element("aired", aired),
            xml_element("plot", ep_overview),
            xml_element("runtime", ep_runtime),
            xml_uniqueid("tmdb", item.tmdb_id.map(|id| id.to_string())),
        ],
    )
}

/// `EpisodeDataType`'s `parse_date/1`: an ISO date or `nil`.
fn parse_iso_date(value: Option<String>) -> Option<String> {
    let raw = value?;
    let date = NaiveDate::parse_from_str(&raw, "%Y-%m-%d").ok()?;
    Some(date.format("%Y-%m-%d").to_string())
}

/// Writes content to an NFO file at a local path or an `s3://` URI
/// (`NfoWriter.write_nfo_file/2`). A local write goes to a temporary file and
/// is renamed; an S3 path is an object PUT. Returns the error on failure after
/// logging a warning, as Elixir does.
pub async fn write_nfo_file(storage: &Storage, path: &str, content: &str) -> Result<(), String> {
    let result = async {
        let target = storage.at(path).await.map_err(|error| error.to_string())?;
        target
            .put_binary(content.as_bytes().to_vec(), false, false)
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = &result {
        tracing::warn!(path = %path, %error, "Failed to write NFO file");
    }
    result
}

/// Derives the show root directory from media files in a library path
/// (`NfoWriter.derive_show_root/2`). Walks each relative path to find the
/// segments before a season folder (or before the filename when there is
/// none); the first path with a show directory wins.
pub fn derive_show_root(media_files: &[NfoFile], library_path: &NfoLibraryPath) -> Option<String> {
    media_files.iter().find_map(|file| {
        let parts = split_path(&file.relative_path);
        let show_parts = find_show_root_parts(&parts);
        if show_parts.is_empty() {
            None
        } else {
            Some(join_parts(&library_path.path, &show_parts))
        }
    })
}

/// Detects season folders from media file paths (`NfoWriter.detect_season_folders/2`),
/// returning `(season_number, absolute season folder path)` for each unique
/// season folder, first occurrence per season number.
pub fn detect_season_folders(
    media_files: &[NfoFile],
    library_path: &NfoLibraryPath,
) -> Vec<(i32, String)> {
    let mut folders = Vec::new();
    for file in media_files {
        let parts = split_path(&file.relative_path);
        folders.extend(find_season_folder_info(&parts, &library_path.path));
    }
    let mut seen = HashSet::new();
    folders.retain(|(season_number, _)| seen.insert(*season_number));
    folders
}

/// Counts the number of NFO files that would be written for a media item in
/// a library path (`NfoWriter.count_nfo_files/2`).
pub fn count_nfo_files(item: &NfoMediaItem, library_path: &NfoLibraryPath) -> usize {
    let files = active_files(item, library_path);
    match item.media_type.as_str() {
        "movie" => files.len(),
        "tv_show" => 1 + files.len() + detect_season_folders(&files, library_path).len(),
        _ => 0,
    }
}

fn find_show_root_parts(parts: &[String]) -> Vec<String> {
    if parts.len() < 2 {
        return Vec::new();
    }
    let mut show_parts = Vec::new();
    let mut found_season = false;
    for part in &parts[..parts.len() - 1] {
        if found_season {
            break;
        }
        if season_from_segment(part).is_some() {
            found_season = true;
        } else {
            show_parts.push(part.clone());
        }
    }
    show_parts
}

fn find_season_folder_info(parts: &[String], library_base_path: &str) -> Vec<(i32, String)> {
    if parts.len() < 2 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (index, part) in parts[..parts.len() - 1].iter().enumerate() {
        if let Some(season_number) = season_from_segment(part) {
            let season_path = join_parts(library_base_path, &parts[..=index]);
            out.push((season_number, season_path));
        }
    }
    out
}

/// `Path.split/1` on a relative media path: a leading `/` becomes a `"/"`
/// part, payload segments are non-empty, trailing slashes ignored.
fn split_path(path: &str) -> Vec<String> {
    if path.is_empty() {
        return Vec::new();
    }
    let trimmed = path.trim_end_matches('/');
    let mut parts = Vec::new();
    let rest = if let Some(rest) = trimmed.strip_prefix('/') {
        parts.push("/".to_owned());
        rest
    } else {
        trimmed
    };
    for segment in rest.split('/') {
        if !segment.is_empty() {
            parts.push(segment.to_owned());
        }
    }
    parts
}

fn join_parts(base: &str, parts: &[String]) -> String {
    let mut out = base.to_owned();
    for part in parts {
        out = join(&out, part);
    }
    out
}

/// `Path.rootname/1`: the path without the last segment's extension; a dot
/// at the start of the basename (a dotfile) is not an extension.
fn rootname(path: &str) -> &str {
    let base_start = path.rfind('/').map_or(0, |index| index + 1);
    match path[base_start..].rfind('.') {
        Some(0) | None => path,
        Some(index) => &path[..base_start + index],
    }
}

// XML building helpers (`NfoWriter`'s private XML functions).

fn build_xml(root_element: &str, children: Vec<Option<String>>) -> String {
    let content = children
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n<!-- Generated by Mydia -->\n<{root_element}>\n{content}\n</{root_element}>\n"
    )
}

fn xml_element(tag: &str, value: Option<String>) -> Option<String> {
    let value = value?;
    if value.is_empty() {
        return None;
    }
    Some(format!("  <{tag}>{}</{tag}>", xml_escape(&value)))
}

fn xml_repeated(tag: &str, values: &[String]) -> Vec<Option<String>> {
    values
        .iter()
        .map(|value| xml_element(tag, Some(value.clone())))
        .collect()
}

fn xml_uniqueids(item: &NfoMediaItem, meta: &NfoMetadata) -> Vec<Option<String>> {
    vec![
        xml_uniqueid("tmdb", item.tmdb_id.map(|id| id.to_string())),
        xml_uniqueid("tvdb", item.tvdb_id.map(|id| id.to_string())),
        xml_uniqueid("imdb", meta.imdb_id.clone()),
    ]
}

fn xml_uniqueid(kind: &str, value: Option<String>) -> Option<String> {
    let value = value?;
    Some(format!(
        "  <uniqueid type=\"{kind}\">{}</uniqueid>",
        xml_escape(&value)
    ))
}

fn xml_cast(cast_members: &[NfoCast]) -> Vec<Option<String>> {
    cast_members
        .iter()
        .map(|member| {
            let role_element = match member.character.as_deref() {
                Some(character) => {
                    format!("\n    <role>{}</role>", xml_escape(character))
                }
                None => String::new(),
            };
            Some(format!(
                "  <actor>\n    <name>{}</name>{role_element}\n  </actor>",
                xml_escape(member.name.as_deref().unwrap_or(""))
            ))
        })
        .collect()
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie(metadata_json: Option<&str>) -> NfoMediaItem {
        NfoMediaItem {
            id: Uuid::nil(),
            media_type: "movie".to_owned(),
            title: "The Matrix".to_owned(),
            tmdb_id: Some(603),
            tvdb_id: None,
            metadata_json: metadata_json.map(str::to_owned),
            episodes: Vec::new(),
            files: Vec::new(),
            library_paths: Vec::new(),
        }
    }

    fn show(metadata_json: Option<&str>) -> NfoMediaItem {
        NfoMediaItem {
            id: Uuid::nil(),
            media_type: "tv_show".to_owned(),
            title: "Breaking Bad".to_owned(),
            tmdb_id: Some(1396),
            tvdb_id: Some(81189),
            metadata_json: metadata_json.map(str::to_owned),
            episodes: Vec::new(),
            files: Vec::new(),
            library_paths: Vec::new(),
        }
    }

    fn metadata(movie_or_show: &str) -> String {
        serde_json::json!({
            "provider_id": "603",
            "provider": "tmdb",
            "media_type": movie_or_show,
            "title": "The Matrix",
            "original_title": "The Matrix",
            "year": 1999,
            "vote_average": 8.0,
            "overview": "Neo & <Trinity> \"wake up\" 'for real'",
            "tagline": "Welcome to the Real World",
            "runtime": 136,
            "status": "Ended",
            "imdb_id": "tt0133093",
            "genres": ["Action", "Sci-Fi"],
            "cast": [
                {"name": "Keanu Reeves", "character": "Neo"},
                {"name": "Laurence Fishburne", "character": null}
            ],
            "crew": [
                {"name": "Lana Wachowski", "job": "Director"},
                {"name": "Joel Silver", "job": "Producer"}
            ],
            "seasons": [
                {"season_number": 1, "name": "", "overview": "First season"},
                {"season_number": 2, "name": "The Heisenberg Chronicles", "overview": null}
            ]
        })
        .to_string()
    }

    #[test]
    fn movie_xml_matches_elixir_shape_escaping_and_float_formatting() {
        let xml = generate_movie_xml(&movie(Some(&metadata("movie"))));
        assert_eq!(
            xml,
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n",
                "<!-- Generated by Mydia -->\n",
                "<movie>\n",
                "  <title>The Matrix</title>\n",
                "  <originaltitle>The Matrix</originaltitle>\n",
                "  <sorttitle>The Matrix</sorttitle>\n",
                "  <year>1999</year>\n",
                "  <rating>8.0</rating>\n",
                "  <plot>Neo &amp; &lt;Trinity&gt; &quot;wake up&quot; &apos;for real&apos;</plot>\n",
                "  <tagline>Welcome to the Real World</tagline>\n",
                "  <runtime>136</runtime>\n",
                "  <genre>Action</genre>\n",
                "  <genre>Sci-Fi</genre>\n",
                "  <uniqueid type=\"tmdb\">603</uniqueid>\n",
                "  <uniqueid type=\"imdb\">tt0133093</uniqueid>\n",
                "  <actor>\n    <name>Keanu Reeves</name>\n    <role>Neo</role>\n  </actor>\n",
                "  <actor>\n    <name>Laurence Fishburne</name>\n  </actor>\n",
                "  <director>Lana Wachowski</director>\n",
                "</movie>\n"
            )
        );
    }

    #[test]
    fn movie_xml_without_metadata_is_title_only() {
        assert_eq!(
            generate_movie_xml(&movie(None)),
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n",
                "<!-- Generated by Mydia -->\n",
                "<movie>\n",
                "  <title>The Matrix</title>\n",
                "</movie>\n"
            )
        );
    }

    #[test]
    fn tvshow_xml_includes_status_and_both_provider_ids() {
        let xml = generate_tvshow_xml(&show(Some(&metadata("tv_show"))));
        assert!(xml.contains("<tvshow>\n"));
        assert!(xml.contains("  <status>Ended</status>\n"));
        assert!(xml.contains("  <uniqueid type=\"tmdb\">1396</uniqueid>\n"));
        assert!(xml.contains("  <uniqueid type=\"tvdb\">81189</uniqueid>\n"));
        assert!(xml.ends_with("</tvshow>\n"));
    }

    #[test]
    fn season_xml_uses_the_stored_name_else_the_number() {
        let item = show(Some(&metadata("tv_show")));
        let season_one = generate_season_xml(&item, 1);
        assert!(season_one.contains("  <title>Season 1</title>\n"));
        assert!(season_one.contains("  <seasonnumber>1</seasonnumber>\n"));
        assert!(season_one.contains("  <plot>First season</plot>\n"));
        let season_two = generate_season_xml(&item, 2);
        assert!(season_two.contains("  <title>The Heisenberg Chronicles</title>\n"));
        assert!(!season_two.contains("<plot>"));
        let season_three = generate_season_xml(&item, 3);
        assert!(season_three.contains("  <title>Season 3</title>\n"));
    }

    #[test]
    fn episode_xml_reads_episode_metadata_and_formats_the_air_date() {
        let item = show(Some(&metadata("tv_show")));
        let episode = NfoEpisode {
            id: Uuid::nil(),
            season_number: 1,
            episode_number: 8,
            title: Some("Old Title".to_owned()),
            air_date: NaiveDate::from_ymd_opt(2026, 12, 1),
            metadata_json: Some(
                serde_json::json!({
                    "name": "Harbor Lights",
                    "overview": "A plot",
                    "runtime": 47,
                    "air_date": "2026-12-02"
                })
                .to_string(),
            ),
        };
        let xml = generate_episode_xml(&item, &episode);
        assert_eq!(
            xml,
            concat!(
                "<?xml version=\"1.0\" encoding=\"utf-8\" standalone=\"yes\"?>\n",
                "<!-- Generated by Mydia -->\n",
                "<episodedetails>\n",
                "  <title>Harbor Lights</title>\n",
                "  <showtitle>Breaking Bad</showtitle>\n",
                "  <season>1</season>\n",
                "  <episode>8</episode>\n",
                "  <aired>2026-12-02</aired>\n",
                "  <plot>A plot</plot>\n",
                "  <runtime>47</runtime>\n",
                "  <uniqueid type=\"tmdb\">1396</uniqueid>\n",
                "</episodedetails>\n"
            )
        );
    }

    #[test]
    fn episode_xml_falls_back_to_row_fields_without_metadata() {
        let item = show(None);
        let episode = NfoEpisode {
            id: Uuid::nil(),
            season_number: 1,
            episode_number: 1,
            title: Some("Pilot".to_owned()),
            air_date: NaiveDate::from_ymd_opt(2008, 1, 20),
            metadata_json: Some("{\"overview\":\"TBD\"}".to_owned()),
        };
        let xml = generate_episode_xml(&item, &episode);
        assert!(xml.contains("  <title>Pilot</title>\n"));
        assert!(xml.contains("  <aired>2008-01-20</aired>\n"));
        assert!(xml.contains("  <plot>TBD</plot>\n"));
        assert!(!xml.contains("<runtime>"));
    }

    #[test]
    fn show_root_and_season_folders_follow_the_relative_path() {
        let path = NfoLibraryPath {
            id: Uuid::from_u128(1),
            path: "/tv".to_owned(),
            write_nfo: true,
        };
        let files = vec![
            NfoFile {
                library_path_id: path.id,
                episode_id: Some(Uuid::from_u128(2)),
                relative_path: "Breaking Bad/Season 01/e01.mkv".to_owned(),
            },
            NfoFile {
                library_path_id: path.id,
                episode_id: Some(Uuid::from_u128(3)),
                relative_path: "Breaking Bad/Season 02/e02.mkv".to_owned(),
            },
            NfoFile {
                library_path_id: path.id,
                episode_id: Some(Uuid::from_u128(4)),
                relative_path: "Breaking Bad/Season 02/e03.mkv".to_owned(),
            },
        ];
        assert_eq!(
            derive_show_root(&files, &path),
            Some("/tv/Breaking Bad".to_owned())
        );
        assert_eq!(
            detect_season_folders(&files, &path),
            vec![
                (1, "/tv/Breaking Bad/Season 01".to_owned()),
                (2, "/tv/Breaking Bad/Season 02".to_owned()),
            ]
        );

        let s3_path = NfoLibraryPath {
            id: Uuid::from_u128(1),
            path: "s3://media/tv".to_owned(),
            write_nfo: true,
        };
        assert_eq!(
            derive_show_root(&files, &s3_path),
            Some("s3://media/tv/Breaking Bad".to_owned())
        );
        assert_eq!(
            detect_season_folders(&files, &s3_path)[0],
            (1, "s3://media/tv/Breaking Bad/Season 01".to_owned())
        );

        let item = NfoMediaItem {
            media_type: "tv_show".to_owned(),
            files: files.clone(),
            ..show(None)
        };
        assert_eq!(count_nfo_files(&item, &path), 1 + 3 + 2);
    }

    #[test]
    fn a_file_without_a_show_folder_has_no_show_root() {
        let path = NfoLibraryPath {
            id: Uuid::from_u128(1),
            path: "/tv".to_owned(),
            write_nfo: true,
        };
        let files = vec![NfoFile {
            library_path_id: path.id,
            episode_id: None,
            relative_path: "loose.mkv".to_owned(),
        }];
        assert_eq!(derive_show_root(&files, &path), None);
        assert!(derive_show_root(&[], &path).is_none());
        assert!(detect_season_folders(&files, &path).is_empty());
    }

    #[test]
    fn path_helpers_match_elixir_path_semantics() {
        assert_eq!(
            split_path("Show/Season 01/e.mkv"),
            vec!["Show", "Season 01", "e.mkv"]
        );
        assert_eq!(split_path("/Show/Season 01/e.mkv")[0], "/");
        assert_eq!(rootname("/m/a.b/Film.mkv"), "/m/a.b/Film");
        assert_eq!(rootname("/m/.hidden"), "/m/.hidden");
        assert_eq!(
            join(&join("/tv", "Show"), "tvshow.nfo"),
            "/tv/Show/tvshow.nfo"
        );
        assert_eq!(float_string(8.0), "8.0");
        assert_eq!(float_string(7.542), "7.542");
    }
}
