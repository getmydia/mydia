//! Library search (Elixir `Mydia.LibrarySearch`): the movie, show and
//! episode sections, grouped and ranked. The collection section belongs to
//! `collections` and arrives through [`crate::hooks::SearchExtras`], which
//! receives the same [`Normalized`] query.
//!
//! Every whitespace token must appear in the title (movies and shows also
//! match `original_title`) as a `LIKE %token%`, so word order is free. A
//! row's score is the tier of the whole query against its title: 100 equal,
//! 75 prefix, 50 starts a word, 25 any other substring. Tokens escape `%`,
//! `_` and the escape character `!`, and every `LIKE` carries `ESCAPE '!'`. `lower()` is ASCII-only
//! in SQL, a limitation Elixir shares.

use std::collections::HashMap;

use mydia_core::auth::Principal;
use mydia_db::Backend;
use mydia_db::types::DbUuid;
use sea_orm::sea_query::{Expr, SimpleExpr};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, PaginatorTrait as _, QueryFilter as _,
    QueryOrder as _, QuerySelect as _, Select,
};
use uuid::Uuid;

use crate::detail::{Meta, effective_poster};
use crate::entities::{episodes, media_items};
use crate::{Library, LibraryError, scope};

/// Tokens kept from a query (`@max_tokens`).
const MAX_TOKENS: usize = 8;

/// Which section a hit belongs to, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchKind {
    Movie,
    TvShow,
    Episode,
    Collection,
}

impl SearchKind {
    /// Every section, in display order.
    pub const ALL: [SearchKind; 4] = [
        SearchKind::Movie,
        SearchKind::TvShow,
        SearchKind::Episode,
        SearchKind::Collection,
    ];
}

/// A query after `Tokenizer.normalize/1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Normalized {
    /// The tokens joined by one space, lower-cased (used for ranking).
    pub query: String,
    /// At most eight lower-cased terms; a row must match all of them.
    pub tokens: Vec<String>,
}

/// `Tokenizer.normalize/1`: `None` when the query has no usable token.
pub fn normalize(query: &str) -> Option<Normalized> {
    let lowered = query.to_lowercase();
    let tokens: Vec<String> = lowered
        .split(|c: char| matches!(c, ' ' | '\t'..='\r'))
        .filter(|t| !t.is_empty())
        .take(MAX_TOKENS)
        .map(str::to_owned)
        .collect();
    if tokens.is_empty() {
        return None;
    }
    Some(Normalized {
        query: tokens.join(" "),
        tokens,
    })
}

/// `Tokenizer.escape_like/1`, with `!` as the escape character: `!` first,
/// then `%` and `_`. (Elixir uses `\`; sea-query's placeholder scan treats a
/// `\` before the closing quote as an escaped quote and loses the
/// parameters after it, and the matches are the same.)
pub fn escape_like(term: &str) -> String {
    term.replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

/// `lower(col) LIKE %token% ESCAPE '!'` for one token. `col` is a quoted
/// `"table"."column"` reference.
pub fn contains_expr(backend: Backend, col: &str, token: &str) -> SimpleExpr {
    like(backend, col, format!("%{}%", escape_like(token)))
}

/// The relevance tier (`Rank.rank/4`) of `n.query` against `col`.
pub fn rank_expr(backend: Backend, col: &str, n: &Normalized) -> SimpleExpr {
    let query = escape_like(&n.query);
    let (p1, p2, p3) = (
        placeholder(backend, 1),
        placeholder(backend, 2),
        placeholder(backend, 3),
    );
    Expr::cust_with_values(
        format!(
            "CASE WHEN lower({col}) = {p1} THEN 100 \
             WHEN lower({col}) LIKE {p2} ESCAPE '!' THEN 75 \
             WHEN lower({col}) LIKE {p3} ESCAPE '!' THEN 50 \
             ELSE 25 END"
        ),
        [n.query.clone(), format!("{query}%"), format!("% {query}%")],
    )
}

fn like(backend: Backend, col: &str, pattern: String) -> SimpleExpr {
    let p = placeholder(backend, 1);
    Expr::cust_with_values(format!("lower({col}) LIKE {p} ESCAPE '!'"), [pattern])
}

/// The `n`th bind marker of a custom expression: `?` on `SQLite`, `$n` on
/// Postgres (as `mydia_db::dialect` templates).
fn placeholder(backend: Backend, n: usize) -> String {
    match backend {
        Backend::Sqlite => "?".to_owned(),
        Backend::Postgres => format!("${n}"),
    }
}

/// One hit, normalized across the section types (`LibrarySearch.Result`).
/// Image fields are raw provider paths.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub id: Uuid,
    pub kind: SearchKind,
    pub title: String,
    pub year: Option<i32>,
    pub score: f64,
    /// Episodes: the show's title. Collections: `"4 items"`.
    pub subtitle: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    /// Episodes: the owning show.
    pub parent_id: Option<Uuid>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub still_path: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
}

/// One grouped section (`LibrarySearch.Section`); `total_count` is the
/// number of matches, not of `results`.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchSection {
    pub kind: SearchKind,
    pub results: Vec<SearchResult>,
    pub total_count: u64,
}

impl Library {
    /// The movie, show and episode sections `p` may see among `kinds`, each
    /// capped at `limit` rows, without the empty ones. A
    /// [`SearchKind::Collection`] in `kinds` is ignored here.
    pub async fn search(
        &self,
        p: &Principal,
        n: &Normalized,
        kinds: &[SearchKind],
        limit: u64,
    ) -> Result<Vec<SearchSection>, LibraryError> {
        let mut sections = Vec::new();
        for kind in SearchKind::ALL {
            if !kinds.contains(&kind) {
                continue;
            }
            let section = match kind {
                SearchKind::Movie | SearchKind::TvShow => {
                    self.item_section(p, n, kind, limit).await?
                }
                SearchKind::Episode => self.episode_section(p, n, limit).await?,
                SearchKind::Collection => continue,
            };
            if section.total_count > 0 {
                sections.push(section);
            }
        }
        Ok(sections)
    }

    async fn item_section(
        &self,
        p: &Principal,
        n: &Normalized,
        kind: SearchKind,
        limit: u64,
    ) -> Result<SearchSection, LibraryError> {
        let conn = self.db.conn();
        let db_type = if kind == SearchKind::Movie {
            "movie"
        } else {
            "tv_show"
        };
        let mut base = scope::restrict(
            media_items::Entity::find().filter(media_items::Column::Type.eq(db_type)),
            p,
        );
        for t in &n.tokens {
            base = base.filter(
                Condition::any()
                    .add(contains_expr(
                        self.db.backend(),
                        r#""media_items"."title""#,
                        t,
                    ))
                    .add(contains_expr(
                        self.db.backend(),
                        r#""media_items"."original_title""#,
                        t,
                    )),
            );
        }
        let total_count = base.clone().count(conn).await?;
        let ranked: Vec<(DbUuid, i32)> = ranked(
            base,
            media_items::Column::Id,
            media_items::Column::Title,
            rank_expr(self.db.backend(), r#""media_items"."title""#, n),
            limit,
        )
        .into_tuple()
        .all(conn)
        .await?;
        let ids: Vec<DbUuid> = ranked.iter().map(|(id, _)| *id).collect();
        let mut rows: HashMap<Uuid, media_items::Model> = media_items::Entity::find()
            .filter(media_items::Column::Id.is_in(ids))
            .all(conn)
            .await?
            .into_iter()
            .map(|m| (m.id.0, m))
            .collect();
        let results = ranked
            .into_iter()
            .filter_map(|(id, rank)| {
                let item = rows.remove(&id.0)?;
                let meta = Meta::parse(item.metadata.as_deref());
                Some(SearchResult {
                    id: id.0,
                    kind,
                    title: item.title.clone(),
                    year: item.year,
                    score: f64::from(rank),
                    subtitle: None,
                    season_number: None,
                    episode_number: None,
                    parent_id: None,
                    poster_path: effective_poster(&item, &meta),
                    backdrop_path: meta.str("backdrop_path"),
                    still_path: None,
                    tmdb_id: item.tmdb_id,
                    tvdb_id: item.tvdb_id,
                    imdb_id: item.imdb_id,
                })
            })
            .collect();
        Ok(SearchSection {
            kind,
            results,
            total_count,
        })
    }

    async fn episode_section(
        &self,
        p: &Principal,
        n: &Normalized,
        limit: u64,
    ) -> Result<SearchSection, LibraryError> {
        let conn = self.db.conn();
        let mut base = scope::restrict_episodes(episodes::Entity::find(), p);
        for t in &n.tokens {
            base = base.filter(contains_expr(self.db.backend(), r#""episodes"."title""#, t));
        }
        let total_count = base.clone().count(conn).await?;
        let ranked: Vec<(DbUuid, i32)> = ranked(
            base,
            episodes::Column::Id,
            episodes::Column::Title,
            rank_expr(self.db.backend(), r#""episodes"."title""#, n),
            limit,
        )
        .into_tuple()
        .all(conn)
        .await?;
        let ids: Vec<DbUuid> = ranked.iter().map(|(id, _)| *id).collect();
        let mut rows: HashMap<Uuid, episodes::Model> = episodes::Entity::find()
            .filter(episodes::Column::Id.is_in(ids))
            .all(conn)
            .await?
            .into_iter()
            .map(|e| (e.id.0, e))
            .collect();
        let shows: HashMap<Uuid, media_items::Model> = media_items::Entity::find()
            .filter(media_items::Column::Id.is_in(rows.values().map(|e| e.media_item_id)))
            .all(conn)
            .await?
            .into_iter()
            .map(|m| (m.id.0, m))
            .collect();
        let results = ranked
            .into_iter()
            .filter_map(|(id, rank)| {
                let episode = rows.remove(&id.0)?;
                let show = shows.get(&episode.media_item_id.0)?;
                let show_meta = Meta::parse(show.metadata.as_deref());
                let meta = Meta::parse(episode.metadata.as_deref());
                Some(SearchResult {
                    id: id.0,
                    kind: SearchKind::Episode,
                    title: episode.title.unwrap_or_default(),
                    year: None,
                    score: f64::from(rank),
                    subtitle: Some(show.title.clone()),
                    season_number: Some(episode.season_number),
                    episode_number: Some(episode.episode_number),
                    parent_id: Some(show.id.0),
                    poster_path: effective_poster(show, &show_meta),
                    backdrop_path: show_meta.str("backdrop_path"),
                    still_path: meta.str("still_path"),
                    tmdb_id: None,
                    tvdb_id: None,
                    imdb_id: None,
                })
            })
            .collect();
        Ok(SearchSection {
            kind: SearchKind::Episode,
            results,
            total_count,
        })
    }
}

/// `base` as `(id, rank)` rows, best rank first, then by title.
fn ranked<E: sea_orm::EntityTrait>(
    base: Select<E>,
    id: impl sea_orm::ColumnTrait,
    title: impl sea_orm::ColumnTrait,
    rank: SimpleExpr,
    limit: u64,
) -> Select<E> {
    base.select_only()
        .column(id)
        .column_as(rank, "rank")
        .order_by_desc(Expr::cust("rank"))
        .order_by_asc(title)
        .limit(limit)
}
