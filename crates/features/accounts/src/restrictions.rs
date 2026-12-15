//! Per-user access restrictions (`Mydia.Accounts.AccessRestriction`): which
//! media categories and content ages a non-admin may see.

use mydia_core::auth::{Restrictions, Role};
use mydia_db::types::{DbUuid, TextArray};
use mydia_events::{Audience, Event};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _,
};
use serde::Serialize;
use uuid::Uuid;

use crate::entities::{user_access_restrictions, users};
use crate::users::role_of;
use crate::{Accounts, AccountsError};

/// `ContentRating.thresholds/0` ages.
pub const CONTENT_AGES: &[i32] = &[0, 7, 12, 14, 16, 18];

/// `MediaCategory.all/0`.
pub const CATEGORIES: &[&str] = &[
    "movie",
    "anime_movie",
    "cartoon_movie",
    "tv_show",
    "anime_series",
    "cartoon_series",
];

/// A user's restrictions were set or cleared. Seen by that user and admins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestrictionsChanged {
    pub user_id: Uuid,
}

impl Event for RestrictionsChanged {
    const TOPIC: &'static str = "accounts.restrictions_changed";

    fn audience(&self) -> Audience {
        Audience::UserOrMinRole(self.user_id, Role::Admin)
    }
}

fn to_restrictions(row: user_access_restrictions::Model) -> Restrictions {
    Restrictions::new(
        row.allowed_categories.map(TextArray::into_items),
        row.max_content_age,
    )
}

/// `AccessRestriction.changeset/2` validations, in Elixir's order.
fn validate(categories: &[String], max_content_age: Option<i32>) -> Result<(), AccountsError> {
    let unknown: Vec<&str> = categories
        .iter()
        .map(String::as_str)
        .filter(|c| !CATEGORIES.contains(c))
        .collect();
    if !unknown.is_empty() {
        return Err(AccountsError::invalid(
            "allowed_categories",
            format!("contains unknown categories: {}", unknown.join(", ")),
        ));
    }
    if let Some(age) = max_content_age
        && !CONTENT_AGES.contains(&age)
    {
        return Err(AccountsError::invalid(
            "max_content_age",
            "must be one of the offered age limits",
        ));
    }
    Ok(())
}

impl Accounts {
    /// The user's stored restrictions; none stored means unrestricted. The
    /// row is returned as stored, whatever the user's role (admins are
    /// unrestricted at `Principal::new`).
    pub async fn restrictions(&self, user_id: Uuid) -> Result<Restrictions, AccountsError> {
        Ok(user_access_restrictions::Entity::find()
            .filter(user_access_restrictions::Column::UserId.eq(DbUuid(user_id)))
            .one(self.db.conn())
            .await?
            .map(to_restrictions)
            .unwrap_or_default())
    }

    /// Creates or replaces the user's restrictions. Admins are refused (they
    /// always have full access) before any validation, as in Elixir. An empty category list means no category
    /// limit; `None` age means no age limit. Publishes
    /// [`RestrictionsChanged`].
    pub async fn set_restrictions(
        &self,
        user_id: Uuid,
        allowed_categories: Vec<String>,
        max_content_age: Option<i32>,
    ) -> Result<Restrictions, AccountsError> {
        let now = self.now();
        let restrictions = self
            .txn(move |txn| {
                Box::pin(async move {
                    let Some(user) = users::Entity::find_by_id(DbUuid(user_id)).one(txn).await?
                    else {
                        return Ok(Err(AccountsError::NotFound));
                    };
                    if role_of(&user) == Role::Admin {
                        return Ok(Err(AccountsError::invalid(
                            "role",
                            "Admins always have full access",
                        )));
                    }
                    if let Err(err) = validate(&allowed_categories, max_content_age) {
                        return Ok(Err(err));
                    }
                    let existing = user_access_restrictions::Entity::find()
                        .filter(user_access_restrictions::Column::UserId.eq(DbUuid(user_id)))
                        .one(txn)
                        .await?;
                    let categories = Some(TextArray::new(allowed_categories));
                    // Through ActiveModel: `before_save` re-encodes the array
                    // column for the backend.
                    let saved = match existing {
                        Some(row) => {
                            let mut active = row.into_active_model();
                            active.allowed_categories = Set(categories);
                            active.max_content_age = Set(max_content_age);
                            active.updated_at = Set(now);
                            active.update(txn).await?
                        }
                        None => {
                            user_access_restrictions::ActiveModel {
                                id: Set(DbUuid(Uuid::new_v4())),
                                user_id: Set(DbUuid(user_id)),
                                allowed_categories: Set(categories),
                                max_content_age: Set(max_content_age),
                                inserted_at: Set(now),
                                updated_at: Set(now),
                            }
                            .insert(txn)
                            .await?
                        }
                    };
                    Ok(Ok(to_restrictions(saved)))
                })
            })
            .await?;
        self.events.publish(RestrictionsChanged { user_id });
        Ok(restrictions)
    }

    /// Removes the user's restrictions. Publishes [`RestrictionsChanged`]
    /// when there were any.
    pub async fn clear_restrictions(&self, user_id: Uuid) -> Result<(), AccountsError> {
        let deleted = user_access_restrictions::Entity::delete_many()
            .filter(user_access_restrictions::Column::UserId.eq(DbUuid(user_id)))
            .exec(self.db.conn())
            .await?;
        if deleted.rows_affected > 0 {
            self.events.publish(RestrictionsChanged { user_id });
        }
        Ok(())
    }
}
