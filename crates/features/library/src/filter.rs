//! Media item predicates other slices compose without touching
//! `media_items` (spec §3.2 rule 2): `collections` translates smart
//! collection rules into an [`ItemPredicate`] and the library runs it, in
//! SQL, on both backends. The vocabulary is what Elixir's `SmartRules`
//! builds with Ecto `dynamic/2`: column comparisons, `IN`/`NOT IN`,
//! `IS NULL`, `LIKE`, values inside the `metadata` JSON (text and numeric),
//! `AND`/`OR`/`NOT`, so each rule keeps its exact SQL semantics (a `NULL`
//! column drops the row unless the predicate says otherwise).

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_db::Backend;
use mydia_db::dialect::{json_number, json_text};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::{Expr, ExprTrait as _, Func, Order, SimpleExpr};
use sea_orm::{
    ColumnTrait as _, Condition, DatabaseTransaction, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, QueryTrait as _, Select, Value,
};
use uuid::Uuid;

use crate::entities::media_items;
use crate::{Library, LibraryError, scope};

/// A value a predicate compares against.
#[derive(Debug, Clone, PartialEq)]
pub enum FilterValue {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    /// Compared with a timestamp column in its stored encoding.
    Time(DateTime<Utc>),
    /// Compared with a UUID column in its stored encoding.
    Uuid(Uuid),
}

/// What a predicate reads from a `media_items` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemField {
    Id,
    Category,
    /// `movie` or `tv_show`.
    Type,
    Year,
    Title,
    /// `LOWER(title)`.
    LowerTitle,
    Monitored,
    InsertedAt,
    /// The JSON value at this key of `metadata`, as text (an array or
    /// object as its JSON text).
    MetaText(String),
    /// The JSON value at this key of `metadata`, as a number (Postgres
    /// casts to `numeric`).
    MetaNumber(String),
}

/// A comparison operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// A boolean expression over one `media_items` row, rendered as SQL with
/// SQL's three-valued logic (a `NULL` comparison is not true).
#[derive(Debug, Clone, PartialEq)]
pub enum ItemPredicate {
    True,
    False,
    Cmp(ItemField, CmpOp, FilterValue),
    /// `field IN (values)`; an empty list matches nothing.
    In(ItemField, Vec<FilterValue>),
    /// `field NOT IN (values)`; `NULL` does not match, an empty list
    /// matches every row.
    NotIn(ItemField, Vec<FilterValue>),
    IsNull(ItemField),
    /// `field LIKE pattern` (the backend's own case rules: SQLite folds
    /// ASCII case, Postgres does not).
    Like(ItemField, String),
    /// Every predicate; an empty list is true.
    And(Vec<ItemPredicate>),
    /// Any predicate; an empty list is false.
    Or(Vec<ItemPredicate>),
    Not(Box<ItemPredicate>),
}

/// A sort column for [`ItemQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemSort {
    Title,
    Year,
    InsertedAt,
    MetaNumber(String),
}

/// Items matching a predicate, optionally sorted and cut. Without a sort
/// the order is the database's.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemQuery {
    pub predicate: ItemPredicate,
    /// The column and `true` for ascending. The backend's own `NULL`
    /// placement applies (first on SQLite, last on Postgres when
    /// ascending), as in Elixir.
    pub sort: Option<(ItemSort, bool)>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

impl ItemQuery {
    /// Every item matching `predicate`, unsorted.
    pub fn new(predicate: ItemPredicate) -> ItemQuery {
        ItemQuery {
            predicate,
            sort: None,
            limit: None,
            offset: None,
        }
    }
}

fn col(c: media_items::Column) -> SimpleExpr {
    Expr::col((media_items::Entity, c))
}

fn field_expr(backend: Backend, field: &ItemField) -> SimpleExpr {
    match field {
        ItemField::Id => col(media_items::Column::Id),
        ItemField::Category => col(media_items::Column::Category),
        ItemField::Type => col(media_items::Column::Type),
        ItemField::Year => col(media_items::Column::Year),
        ItemField::Title => col(media_items::Column::Title),
        ItemField::LowerTitle => Func::lower(col(media_items::Column::Title)).into(),
        ItemField::Monitored => col(media_items::Column::Monitored),
        ItemField::InsertedAt => col(media_items::Column::InsertedAt),
        ItemField::MetaText(key) => {
            json_text(backend, col(media_items::Column::Metadata), &[key.as_str()])
        }
        ItemField::MetaNumber(key) => {
            json_number(backend, col(media_items::Column::Metadata), &[key.as_str()])
        }
    }
}

fn value(v: &FilterValue) -> Value {
    match v {
        FilterValue::Text(s) => Value::from(s.clone()),
        FilterValue::Int(i) => Value::from(*i),
        FilterValue::Float(f) => Value::from(*f),
        FilterValue::Bool(b) => Value::from(*b),
        FilterValue::Time(t) => Value::from(UtcSeconds::new(*t)),
        FilterValue::Uuid(u) => Value::from(DbUuid(*u)),
    }
}

/// `v` as the right-hand side of a comparison. sqlx caches a Postgres prepared
/// statement by its SQL alone, with the parameter types of its first use, so
/// a float sent after an integer to the same SQL would be read as an integer.
/// The cast gives floats their own SQL.
fn operand(backend: Backend, v: &FilterValue) -> SimpleExpr {
    match (backend, v) {
        (Backend::Postgres, FilterValue::Float(_)) => {
            Expr::cust_with_values("$1::double precision", [value(v)])
        }
        _ => Expr::val(value(v)),
    }
}

fn always(truth: bool) -> SimpleExpr {
    Expr::cust(if truth { "1 = 1" } else { "1 = 0" })
}

/// `predicate` as a SQL expression over `media_items` columns.
pub fn expr(backend: Backend, predicate: &ItemPredicate) -> SimpleExpr {
    match predicate {
        ItemPredicate::True => always(true),
        ItemPredicate::False => always(false),
        ItemPredicate::Cmp(field, op, v) => {
            let lhs = field_expr(backend, field);
            let rhs = operand(backend, v);
            match op {
                CmpOp::Eq => lhs.eq(rhs),
                CmpOp::Gt => lhs.gt(rhs),
                CmpOp::Gte => lhs.gte(rhs),
                CmpOp::Lt => lhs.lt(rhs),
                CmpOp::Lte => lhs.lte(rhs),
            }
        }
        ItemPredicate::In(_, values) if values.is_empty() => always(false),
        ItemPredicate::NotIn(_, values) if values.is_empty() => always(true),
        ItemPredicate::In(field, values) => {
            field_expr(backend, field).is_in(values.iter().map(|v| operand(backend, v)))
        }
        ItemPredicate::NotIn(field, values) => {
            field_expr(backend, field).is_not_in(values.iter().map(|v| operand(backend, v)))
        }
        ItemPredicate::IsNull(field) => field_expr(backend, field).is_null(),
        ItemPredicate::Like(field, pattern) => field_expr(backend, field).like(pattern.as_str()),
        ItemPredicate::And(parts) => parts
            .iter()
            .map(|p| expr(backend, p))
            .reduce(SimpleExpr::and)
            .unwrap_or_else(|| always(true)),
        ItemPredicate::Or(parts) => parts
            .iter()
            .map(|p| expr(backend, p))
            .reduce(SimpleExpr::or)
            .unwrap_or_else(|| always(false)),
        ItemPredicate::Not(inner) => expr(backend, inner).not(),
    }
}

/// `predicate` as a [`Condition`] over `media_items` columns.
pub fn condition(backend: Backend, predicate: &ItemPredicate) -> Condition {
    Condition::all().add(expr(backend, predicate))
}

/// `media_items.id NOT IN (SELECT id FROM media_items WHERE predicate)`:
/// drops every item the predicate matches, keeping those it leaves `NULL`
/// (Elixir's `:exclude_queries`).
pub fn exclude(backend: Backend, predicate: &ItemPredicate) -> Condition {
    let matched = media_items::Entity::find()
        .select_only()
        .column(media_items::Column::Id)
        .filter(condition(backend, predicate))
        .into_query();
    Condition::all()
        .add(Expr::col((media_items::Entity, media_items::Column::Id)).not_in_subquery(matched))
}

/// `category IS NULL OR category NOT IN (names)` (Elixir's
/// `:exclude_categories`: an unclassified item stays). `None` for no names.
pub fn exclude_categories(names: &[String]) -> Option<Condition> {
    if names.is_empty() {
        return None;
    }
    Some(
        Condition::any()
            .add(Expr::col((media_items::Entity, media_items::Column::Category)).is_null())
            .add(
                Expr::col((media_items::Entity, media_items::Column::Category))
                    .is_not_in(names.iter().cloned()),
            ),
    )
}

fn base(
    backend: Backend,
    p: Option<&Principal>,
    predicate: &ItemPredicate,
) -> Select<media_items::Entity> {
    let select = media_items::Entity::find().filter(condition(backend, predicate));
    match p {
        Some(p) => scope::restrict(select, p),
        None => select,
    }
}

impl Library {
    /// The ids of items matching `q`, restricted to what `p` may see
    /// (`None`: everything), in `q`'s order.
    pub async fn filter_item_ids(
        &self,
        p: Option<&Principal>,
        q: &ItemQuery,
    ) -> Result<Vec<Uuid>, LibraryError> {
        self.filter_item_ids_on(self.db.conn(), p, q).await
    }

    /// [`Library::filter_item_ids`] inside the caller's transaction.
    pub async fn filter_item_ids_in(
        &self,
        txn: &DatabaseTransaction,
        p: Option<&Principal>,
        q: &ItemQuery,
    ) -> Result<Vec<Uuid>, LibraryError> {
        self.filter_item_ids_on(txn, p, q).await
    }

    async fn filter_item_ids_on<C: sea_orm::ConnectionTrait>(
        &self,
        conn: &C,
        p: Option<&Principal>,
        q: &ItemQuery,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let backend = self.db.backend();
        let mut select = base(backend, p, &q.predicate)
            .select_only()
            .column(media_items::Column::Id);
        if let Some((field, asc)) = &q.sort {
            let order = if *asc { Order::Asc } else { Order::Desc };
            let key = match field {
                ItemSort::Title => col(media_items::Column::Title),
                ItemSort::Year => col(media_items::Column::Year),
                ItemSort::InsertedAt => col(media_items::Column::InsertedAt),
                ItemSort::MetaNumber(key) => {
                    field_expr(backend, &ItemField::MetaNumber(key.clone()))
                }
            };
            select = select.order_by(key, order);
        }
        // SQLite has no `OFFSET` without `LIMIT`: an offset alone takes
        // every remaining row.
        if let Some(limit) = q.limit.or(q.offset.map(|_| i64::MAX.unsigned_abs())) {
            select = select.limit(limit);
        }
        if let Some(offset) = q.offset {
            select = select.offset(offset);
        }
        let ids: Vec<DbUuid> = select.into_tuple().all(conn).await?;
        Ok(ids.into_iter().map(|id| id.0).collect())
    }

    /// How many items match `predicate` for `p`, counting at most `limit`
    /// (Elixir's `Repo.aggregate(:count)` over a limited query).
    pub async fn count_filtered(
        &self,
        p: Option<&Principal>,
        predicate: &ItemPredicate,
        limit: Option<u64>,
    ) -> Result<u64, LibraryError> {
        let backend = self.db.backend();
        // `count` drops a limit, so cap the total instead.
        let total = base(backend, p, predicate).count(self.db.conn()).await?;
        Ok(limit.map_or(total, |l| Ord::min(total, l)))
    }

    /// The value at `key` of every item's `metadata` that has one (not
    /// `null`), parsed in memory, for rule editors' value lists (Elixir's
    /// `SmartRulesFields` providers).
    pub async fn metadata_values(&self, key: &str) -> Result<Vec<serde_json::Value>, LibraryError> {
        let texts: Vec<Option<String>> = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Metadata)
            .filter(media_items::Column::Metadata.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(texts
            .into_iter()
            .flatten()
            .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .filter_map(|mut v| v.get_mut(key).map(serde_json::Value::take))
            .filter(|v| !v.is_null())
            .collect())
    }
}
