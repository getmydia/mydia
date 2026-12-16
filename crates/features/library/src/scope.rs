//! A principal's content restrictions as query conditions: a port of
//! Elixir's `Mydia.Media.Restrictions`.
//!
//! - `category IN allowed`. SQL `IN` never matches NULL, so an
//!   unclassified item is hidden under a category limit.
//! - `content_rating_age IS NOT NULL AND content_rating_age <= max`: an
//!   unrated item is hidden under an age limit.
//!
//! Both are combined with AND. Admins and unrestricted principals get no
//! condition. Episodes carry neither column; they are restricted through a
//! join on their show.

use mydia_core::auth::Principal;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, IntoIden};
use sea_orm::{
    Condition, EntityTrait as _, JoinType, QueryFilter, QuerySelect as _, RelationDef, Select,
};

use crate::entities::{episodes, media_items};

/// The alias of the show joined by [`restrict_episodes`], so a caller's own
/// join on `media_items` cannot collide with it.
pub const RESTRICTED_SHOW: &str = "restricted_show";

/// The restriction on `media_items` rows for `p`, or `None` when `p` sees
/// everything.
pub fn condition(p: &Principal) -> Option<Condition> {
    condition_on(p, &media_items::Entity)
}

/// [`condition`] against `media_items` columns of `table` (a table name or
/// a join alias).
pub fn condition_on<T: IntoIden + Clone>(p: &Principal, table: &T) -> Option<Condition> {
    let r = &p.restrictions;
    if p.is_admin() || r.is_unrestricted() {
        return None;
    }
    let mut cond = Condition::all();
    if let Some(categories) = r.allowed_categories.as_ref().filter(|c| !c.is_empty()) {
        cond = cond.add(
            Expr::col((table.clone(), media_items::Column::Category))
                .is_in(categories.iter().cloned()),
        );
    }
    if let Some(max) = r.max_content_age {
        let age = || Expr::col((table.clone(), media_items::Column::ContentRatingAge));
        cond = cond.add(age().is_not_null()).add(age().lte(max));
    }
    Some(cond)
}

/// Applies `p`'s restrictions to a query rooted at (or joining)
/// `media_items`.
pub fn restrict<Q: QueryFilter>(select: Q, p: &Principal) -> Q {
    match condition(p) {
        Some(cond) => select.filter(cond),
        None => select,
    }
}

/// Applies `p`'s restrictions to a query rooted at `episodes`, through an
/// inner join on the show aliased [`RESTRICTED_SHOW`]. An episode is visible
/// exactly when its show is.
pub fn restrict_episodes(
    select: Select<episodes::Entity>,
    p: &Principal,
) -> Select<episodes::Entity> {
    let Some(cond) = condition_on(p, &Alias::new(RESTRICTED_SHOW)) else {
        return select;
    };
    let show: RelationDef = episodes::Entity::belongs_to(media_items::Entity)
        .from(episodes::Column::MediaItemId)
        .to(media_items::Column::Id)
        .into();
    select
        .join_as(JoinType::InnerJoin, show, Alias::new(RESTRICTED_SHOW))
        .filter(cond)
}
