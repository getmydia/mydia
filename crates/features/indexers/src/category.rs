//! Torznab/Newznab category mapping (`Mydia.Indexers.CategoryMapping`).

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Serialize;
use utoipa::ToSchema;

pub const MOVIES: i32 = 2000;
pub const MOVIES_FOREIGN: i32 = 2010;
pub const MOVIES_OTHER: i32 = 2020;
pub const MOVIES_SD: i32 = 2030;
pub const MOVIES_HD: i32 = 2040;
pub const MOVIES_UHD: i32 = 2045;
pub const MOVIES_BLURAY: i32 = 2050;
pub const MOVIES_3D: i32 = 2060;
pub const MOVIES_DVD: i32 = 2070;
pub const MOVIES_WEBDL: i32 = 2080;

pub const AUDIO: i32 = 3000;
pub const AUDIO_MP3: i32 = 3010;
pub const AUDIO_VIDEO: i32 = 3020;
pub const AUDIO_AUDIOBOOK: i32 = 3030;
pub const AUDIO_LOSSLESS: i32 = 3040;
pub const AUDIO_OTHER: i32 = 3050;
pub const AUDIO_FOREIGN: i32 = 3060;

pub const TV: i32 = 5000;
pub const TV_WEBDL: i32 = 5010;
pub const TV_FOREIGN: i32 = 5020;
pub const TV_SD: i32 = 5030;
pub const TV_HD: i32 = 5040;
pub const TV_UHD: i32 = 5045;
pub const TV_OTHER: i32 = 5050;
pub const TV_SPORT: i32 = 5060;
pub const TV_ANIME: i32 = 5070;
pub const TV_DOCUMENTARY: i32 = 5080;

pub const XXX: i32 = 6000;
pub const XXX_DVD: i32 = 6010;
pub const XXX_WMV: i32 = 6020;
pub const XXX_XVID: i32 = 6030;
pub const XXX_X264: i32 = 6040;
pub const XXX_UHD: i32 = 6045;
pub const XXX_PACK: i32 = 6050;
pub const XXX_IMAGESET: i32 = 6060;
pub const XXX_PACKS: i32 = 6070;
pub const XXX_SD: i32 = 6080;
pub const XXX_WEBDL: i32 = 6090;

pub const BOOKS: i32 = 7000;
pub const BOOKS_FOREIGN: i32 = 7010;
pub const BOOKS_EBOOK: i32 = 7020;
pub const BOOKS_COMICS: i32 = 7030;
pub const BOOKS_MAGAZINES: i32 = 7040;
pub const BOOKS_TECHNICAL: i32 = 7050;
pub const BOOKS_OTHER: i32 = 7060;
pub const BOOKS_AUDIOBOOK: i32 = 7070;

pub const OTHER: i32 = 8000;
pub const OTHER_MISC: i32 = 8010;
pub const OTHER_HASHED: i32 = 8020;

pub const CONSOLE_AND_PC: &[(&str, i32)] = &[
    ("Console", 1000),
    ("Console/NDS", 1010),
    ("Console/PSP", 1020),
    ("Console/Wii", 1030),
    ("Console/XBox", 1040),
    ("Console/XBox 360", 1050),
    ("Console/Wiiware", 1060),
    ("Console/XBox 360 DLC", 1070),
    ("Console/PS3", 1080),
    ("Console/Other", 1090),
    ("Console/3DS", 1110),
    ("Console/PS Vita", 1120),
    ("Console/WiiU", 1130),
    ("Console/XBox One", 1140),
    ("Console/PS4", 1180),
    ("PC", 4000),
    ("PC/0day", 4010),
    ("PC/ISO", 4020),
    ("PC/Mac", 4030),
    ("PC/Mobile-Other", 4040),
    ("PC/Games", 4050),
    ("PC/Mobile-iOS", 4060),
    ("PC/Mobile-Android", 4070),
];

static CONSOLE_AND_PC_IDS: LazyLock<HashMap<String, i32>> = LazyLock::new(|| {
    CONSOLE_AND_PC
        .iter()
        .map(|(name, id)| (name.to_lowercase(), *id))
        .collect()
});

/// `CategoryMapping.categories_for_type/1`.
pub fn categories_for_type(library_type: &str) -> Vec<i32> {
    match library_type {
        "movies" => vec![
            MOVIES,
            MOVIES_FOREIGN,
            MOVIES_OTHER,
            MOVIES_SD,
            MOVIES_HD,
            MOVIES_UHD,
            MOVIES_BLURAY,
            MOVIES_3D,
            MOVIES_DVD,
            MOVIES_WEBDL,
        ],
        "series" => vec![
            TV,
            TV_WEBDL,
            TV_FOREIGN,
            TV_SD,
            TV_HD,
            TV_UHD,
            TV_OTHER,
            TV_SPORT,
            TV_ANIME,
            TV_DOCUMENTARY,
        ],
        "mixed" => {
            let mut out = categories_for_type("movies");
            out.extend(categories_for_type("series"));
            out
        }
        _ => Vec::new(),
    }
}

/// `CategoryMapping.category_name/1`.
pub fn category_name(id: i32) -> String {
    let name = match id {
        2000 => "Movies",
        2010 => "Movies/Foreign",
        2020 => "Movies/Other",
        2030 => "Movies/SD",
        2040 => "Movies/HD",
        2045 => "Movies/UHD",
        2050 => "Movies/BluRay",
        2060 => "Movies/3D",
        2070 => "Movies/DVD",
        2080 => "Movies/WEB-DL",
        3000 => "Audio",
        3010 => "Audio/MP3",
        3020 => "Audio/Video",
        3030 => "Audio/Audiobook",
        3040 => "Audio/Lossless",
        3050 => "Audio/Other",
        3060 => "Audio/Foreign",
        5000 => "TV",
        5010 => "TV/WEB-DL",
        5020 => "TV/Foreign",
        5030 => "TV/SD",
        5040 => "TV/HD",
        5045 => "TV/UHD",
        5050 => "TV/Other",
        5060 => "TV/Sport",
        5070 => "TV/Anime",
        5080 => "TV/Documentary",
        6000 => "XXX",
        6010 => "XXX/DVD",
        6020 => "XXX/WMV",
        6030 => "XXX/XviD",
        6040 => "XXX/x264",
        6045 => "XXX/UHD",
        6050 => "XXX/Pack",
        6060 => "XXX/ImageSet",
        6070 => "XXX/Packs",
        6080 => "XXX/SD",
        6090 => "XXX/WEB-DL",
        7000 => "Books",
        7010 => "Books/Foreign",
        7020 => "Books/EBook",
        7030 => "Books/Comics",
        7040 => "Books/Magazines",
        7050 => "Books/Technical",
        7060 => "Books/Other",
        7070 => "Books/Audiobook",
        8000 => "Other",
        8010 => "Other/Misc",
        8020 => "Other/Hashed",
        _ => {
            return CONSOLE_AND_PC
                .iter()
                .find(|(_, cid)| *cid == id)
                .map_or_else(|| format!("Unknown ({id})"), |(n, _)| (*n).to_owned());
        }
    };
    name.to_owned()
}

/// `CategoryMapping.type_for_category/1`.
pub fn type_for_category(category_id: i32) -> &'static str {
    if (2000..3000).contains(&category_id) {
        "movies"
    } else if (5000..6000).contains(&category_id) {
        "series"
    } else {
        "other"
    }
}

/// `CategoryMapping.category_id_from_name/1`, plus the names Prowlarr's
/// definitions use that Elixir does not know (`Movies/WEB-DL`, `Books/Mags`,
/// `XXX/Other`).
pub fn category_id_from_name(name: &str) -> Option<i32> {
    let normalized = name.to_lowercase();
    let id = match normalized.as_str() {
        "movies" => MOVIES,
        "movies/foreign" => MOVIES_FOREIGN,
        "movies/other" => MOVIES_OTHER,
        "movies/sd" => MOVIES_SD,
        "movies/hd" => MOVIES_HD,
        "movies/uhd" => MOVIES_UHD,
        "movies/bluray" | "movies/blu-ray" => MOVIES_BLURAY,
        "movies/3d" => MOVIES_3D,
        "movies/dvd" => MOVIES_DVD,
        "movies/web-dl" => MOVIES_WEBDL,
        "movies/divx/xvid" | "movies/mp4" | "movies/svcd/vcd" => MOVIES_SD,
        "movies/h.264/x264" | "movies/hevc/x265" => MOVIES_HD,
        "movies/dubs/dual audio" | "movies/bollywood" => MOVIES_FOREIGN,
        "audio" | "music" | "music/dvd" | "music/album" | "music/box set" | "music/discography"
        | "music/single" => AUDIO,
        "audio/mp3" | "music/mp3" | "music/aac" => AUDIO_MP3,
        "audio/video" | "music/video" | "music/concerts" => AUDIO_VIDEO,
        "audio/audiobook" => AUDIO_AUDIOBOOK,
        "audio/lossless" | "music/lossless" => AUDIO_LOSSLESS,
        "audio/other" | "music/radio" | "music/other" => AUDIO_OTHER,
        "audio/foreign" => AUDIO_FOREIGN,
        "tv" | "tv/dvd" => TV,
        "tv/web-dl" | "tv/webdl" => TV_WEBDL,
        "tv/foreign" => TV_FOREIGN,
        "tv/sd" | "tv/divx/xvid" | "tv/svcd/vcd" => TV_SD,
        "tv/hd" | "tv/hevc/x265" => TV_HD,
        "tv/uhd" => TV_UHD,
        "tv/other" => TV_OTHER,
        "tv/sport" => TV_SPORT,
        "tv/anime" | "tv/cartoons" => TV_ANIME,
        "tv/documentary" => TV_DOCUMENTARY,
        "xxx" | "xxx/magazine" | "xxx/hentai" | "xxx/games" => XXX,
        "xxx/dvd" | "xxx/video" => XXX_DVD,
        "xxx/wmv" => XXX_WMV,
        "xxx/xvid" => XXX_XVID,
        "xxx/x264" => XXX_X264,
        "xxx/uhd" => XXX_UHD,
        "xxx/pack" => XXX_PACK,
        "xxx/imageset" | "xxx/picture" => XXX_IMAGESET,
        "xxx/packs" | "xxx/other" => XXX_PACKS,
        "xxx/sd" => XXX_SD,
        "xxx/web-dl" => XXX_WEBDL,
        "books" | "other/tutorial" => BOOKS,
        "books/foreign" => BOOKS_FOREIGN,
        "books/ebook" | "other/e-books" => BOOKS_EBOOK,
        "books/comics" | "other/comics" => BOOKS_COMICS,
        "books/magazines" | "books/mags" => BOOKS_MAGAZINES,
        "books/technical" => BOOKS_TECHNICAL,
        "books/other" => BOOKS_OTHER,
        "books/audiobook" => BOOKS_AUDIOBOOK,
        "other"
        | "other/emulation"
        | "other/images"
        | "other/mobile phone"
        | "other/nulled script" => OTHER,
        "other/misc" | "other/other" => OTHER_MISC,
        "other/hashed" => OTHER_HASHED,
        "other/sounds" | "other/audiobook" => {
            if normalized == "other/audiobook" {
                AUDIO_AUDIOBOOK
            } else {
                AUDIO_OTHER
            }
        }
        other => {
            return CONSOLE_AND_PC_IDS.get(other).copied();
        }
    };
    Some(id)
}

/// A definition's `categorymappings` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CategoryMappingEntry {
    pub id: Option<String>,
    pub cat: Option<String>,
    pub desc: Option<String>,
}

/// `CategoryMapping.map_site_category_to_torznab/2`. A site category compares
/// without regard to case, as in Prowlarr's `MapTrackerCatToNewznab`, and an
/// entry with an unknown Torznab name is passed over, as Prowlarr never adds it.
pub fn map_site_category_to_torznab(
    site_category_id: &str,
    mappings: &[CategoryMappingEntry],
) -> Option<i32> {
    let site_id_int = site_category_id.trim().parse::<i32>().ok();
    mappings.iter().find_map(|mapping| {
        let id = mapping.id.as_deref()?;
        let matches = id.to_lowercase() == site_category_id.to_lowercase()
            || site_id_int.is_some_and(|n| id.parse::<i32>().ok() == Some(n));
        matches
            .then(|| mapping.cat.as_deref().and_then(category_id_from_name))
            .flatten()
    })
}

/// `CategoryMapping.map_site_category_desc_to_torznab/2`.
pub fn map_site_category_desc_to_torznab(
    desc: Option<&str>,
    mappings: &[CategoryMappingEntry],
) -> Option<i32> {
    let needle = desc?.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    mappings.iter().find_map(|mapping| {
        let mapping_desc = mapping.desc.as_deref()?.trim().to_lowercase();
        (mapping_desc == needle)
            .then(|| mapping.cat.as_deref().and_then(category_id_from_name))
            .flatten()
    })
}

/// One entry of `CategoryMapping.all_categories/0`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = IndexerCategory)]
pub struct CategoryInfo {
    pub id: i32,
    pub name: String,
    pub kind: String,
}

/// `CategoryMapping.all_categories/0`.
pub fn all_categories() -> Vec<CategoryInfo> {
    let mut ids = vec![
        MOVIES,
        MOVIES_FOREIGN,
        MOVIES_OTHER,
        MOVIES_SD,
        MOVIES_HD,
        MOVIES_UHD,
        MOVIES_BLURAY,
        MOVIES_3D,
        MOVIES_DVD,
        MOVIES_WEBDL,
        AUDIO,
        AUDIO_MP3,
        AUDIO_VIDEO,
        AUDIO_AUDIOBOOK,
        AUDIO_LOSSLESS,
        AUDIO_OTHER,
        AUDIO_FOREIGN,
        TV,
        TV_WEBDL,
        TV_FOREIGN,
        TV_SD,
        TV_HD,
        TV_UHD,
        TV_OTHER,
        TV_SPORT,
        TV_ANIME,
        TV_DOCUMENTARY,
        XXX,
        XXX_DVD,
        XXX_WMV,
        XXX_XVID,
        XXX_X264,
        XXX_UHD,
        XXX_PACK,
        XXX_IMAGESET,
        XXX_PACKS,
        XXX_SD,
        XXX_WEBDL,
        BOOKS,
        BOOKS_FOREIGN,
        BOOKS_EBOOK,
        BOOKS_COMICS,
        BOOKS_MAGAZINES,
        BOOKS_TECHNICAL,
        BOOKS_OTHER,
        BOOKS_AUDIOBOOK,
        OTHER,
        OTHER_MISC,
        OTHER_HASHED,
    ];
    let mut extra: Vec<i32> = CONSOLE_AND_PC.iter().map(|(_, id)| *id).collect();
    extra.sort_unstable();
    ids.extend(extra);
    ids.into_iter()
        .map(|id| CategoryInfo {
            id,
            name: category_name(id),
            kind: type_for_category(id).to_owned(),
        })
        .collect()
}
