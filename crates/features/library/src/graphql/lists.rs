//! The `movies` and `tvShows` connections (`BrowseResolver.list_movies/3`
//! and `list_tv_shows/3`, ordered by `MediaSort`): every visible item of the
//! kind that owns a file, sorted in memory, then offset-paginated through
//! [`mydia_graphql::cursor`].

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use async_graphql::{Context, Enum, InputObject, Object, Result, SimpleObject};
use chrono::{DateTime, NaiveDate, Utc};
use mydia_graphql::{CtxExt as _, RequireAuth, cursor};
use serde_json::Value;
use uuid::Uuid;

use super::loaders::{self, library};
use super::types::{ItemRow, MediaCategory, Movie, PageInfo, TvShow, gql_err};
use crate::hooks::{ItemKey, ProgressData};
use crate::listing::sort::{fold, sort_title};

/// `first` when the client sends none.
const DEFAULT_FIRST: i32 = 20;

/// Used when a client selects `RANDOM` without a seed
/// (`@default_random_seed`).
const DEFAULT_RANDOM_SEED: i64 = 0;

/// Sort field for media lists
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortField {
    /// Sort by title
    Title,
    /// Sort by date added
    AddedAt,
    /// Sort by year
    Year,
    /// Sort by rating
    Rating,
    /// Sort by duration
    Runtime,
    /// Sort by popularity
    Popularity,
    /// Sort by content rating
    ContentRating,
    /// Sort by release date
    ReleaseDate,
    /// Shuffle, stable for a given seed
    Random,
    /// Sort by when the viewer last watched it
    LastPlayed,
    /// Sort by watched state; ascending puts unwatched first
    WatchState,
}

/// Sort direction
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SortDirection {
    /// Ascending order
    Asc,
    /// Descending order
    Desc,
}

/// Input for sorting lists
#[derive(InputObject, Clone, Debug)]
pub struct SortInput {
    #[graphql(default_with = "Some(SortField::Title)")]
    pub field: Option<SortField>,
    #[graphql(default_with = "Some(SortDirection::Asc)")]
    pub direction: Option<SortDirection>,
    /// Seed for the random sort. Send the same value across pages of one shuffle.
    pub seed: Option<i32>,
}

/// Edge for movie connection
#[derive(SimpleObject, Clone)]
pub struct MovieEdge {
    pub node: Movie,
    pub cursor: String,
}

/// Connection for paginated movies
#[derive(SimpleObject, Clone)]
pub struct MovieConnection {
    pub edges: Vec<MovieEdge>,
    pub page_info: PageInfo,
    pub total_count: i64,
}

/// Edge for TV show connection
#[derive(SimpleObject, Clone)]
pub struct TvShowEdge {
    pub node: TvShow,
    pub cursor: String,
}

/// Connection for paginated TV shows
#[derive(SimpleObject, Clone)]
pub struct TvShowConnection {
    pub edges: Vec<TvShowEdge>,
    pub page_info: PageInfo,
    pub total_count: i64,
}

/// The list root queries of `browse_queries`.
#[derive(Default)]
pub struct ListsQuery;

#[Object]
impl ListsQuery {
    /// List all movies with pagination
    #[graphql(guard = "RequireAuth")]
    async fn movies(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
        sort: Option<SortInput>,
        category: Option<MediaCategory>,
    ) -> Result<Option<MovieConnection>> {
        let page = list(ctx, "movie", first, after.as_deref(), sort, category).await?;
        Ok(Some(MovieConnection {
            edges: page
                .edges
                .into_iter()
                .map(|(cursor, row)| MovieEdge {
                    node: Movie(row),
                    cursor,
                })
                .collect(),
            page_info: page.page_info.into(),
            total_count: count(page.total_count),
        }))
    }

    /// List all TV shows with pagination
    #[graphql(guard = "RequireAuth")]
    async fn tv_shows(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 20)] first: Option<i32>,
        after: Option<String>,
        sort: Option<SortInput>,
        category: Option<MediaCategory>,
    ) -> Result<Option<TvShowConnection>> {
        let page = list(ctx, "tv_show", first, after.as_deref(), sort, category).await?;
        Ok(Some(TvShowConnection {
            edges: page
                .edges
                .into_iter()
                .map(|(cursor, row)| TvShowEdge {
                    node: TvShow(row),
                    cursor,
                })
                .collect(),
            page_info: page.page_info.into(),
            total_count: count(page.total_count),
        }))
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// The shared body of `list_movies/3` and `list_tv_shows/3`.
async fn list(
    ctx: &Context<'_>,
    kind: &str,
    first: Option<i32>,
    after: Option<&str>,
    sort: Option<SortInput>,
    category: Option<MediaCategory>,
) -> Result<cursor::Page<Arc<ItemRow>>> {
    let user = ctx.user()?;
    let models = library(ctx)
        .list_with_files(user, Some(kind), category.map(MediaCategory::as_str))
        .await
        .map_err(gql_err)?;
    let rows: Vec<Arc<ItemRow>> = models.into_iter().map(ItemRow::new).collect();

    let sorted = sorted_rows(ctx, rows, &Sort::from_input(sort)).await?;

    let first = usize::try_from(first.unwrap_or(DEFAULT_FIRST)).unwrap_or(0);
    Ok(cursor::paginate(sorted, first, after))
}

/// `rows` ordered by `sort`. The watch-state fields need one batched
/// progress lookup; every other field costs nothing extra.
pub(crate) async fn sorted_rows(
    ctx: &Context<'_>,
    rows: Vec<Arc<ItemRow>>,
    sort: &Sort,
) -> Result<Vec<Arc<ItemRow>>> {
    let progress = if matches!(sort.field, SortField::LastPlayed | SortField::WatchState) {
        let keys: Vec<ItemKey> = rows.iter().map(|r| ItemKey::Movie(r.model.id.0)).collect();
        let mut by_item = HashMap::new();
        for (key, data) in loaders::progress(ctx, &keys).await? {
            if let ItemKey::Movie(id) = key {
                by_item.insert(id, data);
            }
        }
        by_item
    } else {
        HashMap::new()
    };
    Ok(sort_rows(rows, sort, &progress))
}

/// A `SortInput` with its defaults filled in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sort {
    pub field: SortField,
    pub direction: SortDirection,
    pub seed: Option<i64>,
}

impl Sort {
    /// An absent `sort` is `%{field: :title, direction: :asc}`.
    pub(crate) fn from_input(input: Option<SortInput>) -> Sort {
        Sort {
            field: input
                .as_ref()
                .and_then(|s| s.field)
                .unwrap_or(SortField::Title),
            direction: input
                .as_ref()
                .and_then(|s| s.direction)
                .unwrap_or(SortDirection::Asc),
            seed: input.and_then(|s| s.seed).map(i64::from),
        }
    }
}

/// `MediaSort.sort/3`. Every comparison is total, ties keep their input
/// order in both directions, and items whose key is unknown sort last,
/// ascending and descending alike.
pub(crate) fn sort_rows(
    rows: Vec<Arc<ItemRow>>,
    sort: &Sort,
    progress: &HashMap<Uuid, ProgressData>,
) -> Vec<Arc<ItemRow>> {
    let desc = sort.direction == SortDirection::Desc;
    match sort.field {
        SortField::Random => {
            let seed = sort.seed.unwrap_or(DEFAULT_RANDOM_SEED);
            let mut keyed: Vec<(u32, Arc<ItemRow>)> = rows
                .into_iter()
                .map(|r| (phash2_id_seed(&r.model.id.0.to_string(), seed), r))
                .collect();
            keyed.sort_by_key(|(h, _)| *h);
            keyed.into_iter().map(|(_, r)| r).collect()
        }
        SortField::Title => ordered(rows, desc, |r| Some(title_key(r)), Ord::cmp),
        SortField::Year => ordered(rows, desc, |r| r.model.year, Ord::cmp),
        SortField::AddedAt => ordered(rows, desc, |r| Some(r.model.inserted_at.get()), Ord::cmp),
        SortField::Rating => ordered(rows, desc, |r| number(&r.meta.raw("vote_average")), f64_cmp),
        SortField::Runtime => ordered(rows, desc, runtime, f64_cmp),
        SortField::Popularity => {
            ordered(rows, desc, |r| number(&r.meta.raw("popularity")), f64_cmp)
        }
        SortField::ContentRating => ordered(rows, desc, |r| r.meta.str("content_rating"), Ord::cmp),
        SortField::ReleaseDate => ordered(rows, desc, release_date, Ord::cmp),
        SortField::LastPlayed => ordered(
            rows,
            desc,
            |r| -> Option<DateTime<Utc>> {
                progress.get(&r.model.id.0).and_then(|p| p.last_watched_at)
            },
            Ord::cmp,
        ),
        // An item nobody has started is unwatched, not unknown.
        SortField::WatchState => ordered(
            rows,
            desc,
            |r| Some(progress.get(&r.model.id.0).is_some_and(|p| p.watched)),
            Ord::cmp,
        ),
    }
}

/// Stable sort of the rows with a key, then the rows without one.
fn ordered<K>(
    rows: Vec<Arc<ItemRow>>,
    desc: bool,
    key: impl Fn(&ItemRow) -> Option<K>,
    cmp: impl Fn(&K, &K) -> Ordering,
) -> Vec<Arc<ItemRow>> {
    let (mut known, unknown): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .map(|r| (key(&r), r))
        .partition(|(k, _)| k.is_some());
    known.sort_by(|(a, _), (b, _)| match (a, b) {
        (Some(a), Some(b)) if desc => cmp(b, a),
        (Some(a), Some(b)) => cmp(a, b),
        _ => Ordering::Equal,
    });
    known.into_iter().chain(unknown).map(|(_, r)| r).collect()
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the comparator signature of `ordered`"
)]
fn f64_cmp(a: &f64, b: &f64) -> Ordering {
    a.total_cmp(b)
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
}

/// `{SortTitle.key(title), SortTitle.fold(title), id}`: the fold breaks ties
/// between a title and its article-led twin, the id the rest.
fn title_key(r: &ItemRow) -> (String, String, Uuid) {
    (
        sort_title(&r.model.title),
        fold(&r.model.title),
        r.model.id.0,
    )
}

/// A film's `runtime`; a show's typical episode length, the head of
/// `episode_run_time`.
fn runtime(r: &ItemRow) -> Option<f64> {
    if r.model.r#type == "tv_show" {
        match r.meta.raw("episode_run_time") {
            Value::Array(list) => list.first().and_then(Value::as_f64),
            v => v
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .map(f64::from),
        }
    } else {
        number(&r.meta.raw("runtime"))
    }
}

fn release_date(r: &ItemRow) -> Option<NaiveDate> {
    let key = if r.model.r#type == "tv_show" {
        "first_air_date"
    } else {
        "release_date"
    };
    r.meta.date(key)
}

// Erlang's `:erlang.phash2/1`, for the one term shape the random sort
// hashes: `{id :: binary, seed :: integer}`. It is Bob Jenkins' lookup2 mix
// over the term, as `make_hash2` in erts' `utils.c`. The golden values in
// the tests come from the real runtime.

/// A small integer is 28 bits signed.
const SMALL: i64 = 1 << 27;

const HCONST: u32 = 0x9e37_79b9;

/// `HCONST_n`: `HCONST * n` modulo 2^32.
const fn hconst(n: u32) -> u32 {
    HCONST.wrapping_mul(n)
}

fn mix(mut a: u32, mut b: u32, mut c: u32) -> (u32, u32, u32) {
    a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 13);
    b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 8);
    c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 13);
    a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 12);
    b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 16);
    c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 5);
    a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 3);
    b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 10);
    c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 15);
    (a, b, c)
}

/// `UINT32_HASH_2`: continue `hash` with two words.
fn uint32_hash(hash: u32, e1: u32, e2: u32, konst: u32) -> u32 {
    mix(konst.wrapping_add(e1), konst.wrapping_add(e2), hash).2
}

/// Little-endian word of up to four bytes.
fn word(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .rev()
        .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
}

/// `block_hash`: lookup2 over bytes, seeded with `init`.
fn block_hash(bytes: &[u8], init: u32) -> u32 {
    let (mut a, mut b, mut c) = (HCONST, HCONST, init);
    let mut chunks = bytes.chunks_exact(12);
    for k in &mut chunks {
        a = a.wrapping_add(word(&k[0..4]));
        b = b.wrapping_add(word(&k[4..8]));
        c = c.wrapping_add(word(&k[8..12]));
        (a, b, c) = mix(a, b, c);
    }
    let rest = chunks.remainder();
    c = c.wrapping_add(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
    // The first byte of `c` is reserved for the length.
    a = a.wrapping_add(word(&rest[..rest.len().min(4)]));
    if rest.len() > 4 {
        b = b.wrapping_add(word(&rest[4..rest.len().min(8)]));
    }
    if rest.len() > 8 {
        c = c.wrapping_add(word(&rest[8..]) << 8);
    }
    mix(a, b, c).2
}

/// `:erlang.phash2({id, seed})` with `id` a non-empty binary: the range is
/// 2^27.
pub(crate) fn phash2_id_seed(id: &str, seed: i64) -> u32 {
    // The tuple's arity first, then each element continuing the hash.
    let mut hash = uint32_hash(0, 2, 0, hconst(9));
    hash = block_hash(id.as_bytes(), hconst(13).wrapping_add(hash));
    // A small integer is 28 bits signed; anything else hashes as a bignum
    // over its magnitude's two 32-bit halves.
    if (-SMALL..SMALL).contains(&seed) {
        let magnitude = u32::try_from(seed.unsigned_abs()).unwrap_or(u32::MAX);
        hash = uint32_hash(hash, magnitude, 0, HCONST);
        if seed < 0 {
            // A negative small integer is hashed a second time as the
            // unsigned 32-bit word.
            hash = uint32_hash(hash, magnitude.wrapping_neg(), 0, HCONST);
        }
    } else {
        let m = seed.unsigned_abs();
        let konst = if seed < 0 { hconst(10) } else { hconst(11) };
        hash = uint32_hash(hash, (m & 0xffff_ffff) as u32, (m >> 32) as u32, konst);
    }
    hash & 0x07ff_ffff
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `elixir -e ':erlang.phash2({id, seed})'` (see `parity/elixir/gen-sort-fixtures.exs`).
    const GOLDEN: &[(&str, i64, u32)] = &[
        ("11111111-1111-4111-8111-111111111111", 0, 111_608_465),
        ("11111111-1111-4111-8111-111111111111", 1, 122_900_010),
        ("11111111-1111-4111-8111-111111111111", 42, 1_966_989),
        (
            "11111111-1111-4111-8111-111111111111",
            2_147_483_647,
            91_733_651,
        ),
        ("11111111-1111-4111-8111-111111111111", -1, 24_943_423),
        ("11111111-1111-4111-8111-111111111111", -7, 120_147_952),
        ("a", 0, 44_224_071),
        ("a", 42, 119_496_948),
        ("a", -1, 71_159_059),
        ("a", -7, 65_589_114),
        ("abcdefghijkl", 1, 38_922_183),
        ("abcdefghijklm", -7, 34_349_413),
        (
            "x1234567890123456789012345678901234567",
            2_147_483_647,
            2_654_268,
        ),
        ("x1234567890123456789012345678901234567", -1, 126_126_464),
    ];

    #[test]
    fn phash2_matches_the_erlang_runtime() {
        for (id, seed, want) in GOLDEN {
            assert_eq!(phash2_id_seed(id, *seed), *want, "{id} {seed}");
        }
    }
}
