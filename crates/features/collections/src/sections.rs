//! Sidebar sections (Elixir `Mydia.Collections.Sections`): pinned smart
//! collections, owner scoped, with what exclusive ones claim away from the
//! built-in `/movies` and `/tv` pages.

use async_trait::async_trait;
use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use mydia_library::filter::ItemPredicate;
use mydia_library::hooks::{SectionClaims, SectionExclusions};
use mydia_library::listing::{ListingPage, ListingQuery};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::collections;
use crate::fields::{CATEGORIES, supported_condition};
use crate::manage::CollectionAttrs;
use crate::presets;
use crate::rules;
use crate::service::{CollectionView, Collections, CollectionsError};

/// A pinned section with its item count for the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub view: CollectionView,
    /// `Stats.count_media_items/2` over the rules (no `limit` cap).
    pub count: u64,
}

/// `section_exclusion_query/1`: the rules' predicate when every condition
/// is supported and the rules compile.
fn exclusion(
    kind: &str,
    rules: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<ItemPredicate> {
    if kind != "smart" {
        return None;
    }
    let text = rules?;
    let decoded: Value = serde_json::from_str(text).ok()?;
    let conditions = decoded.get("conditions")?.as_array()?;
    if conditions.is_empty() || !conditions.iter().all(supported_condition) {
        return None;
    }
    rules::compile(&decoded, now).ok().map(|c| c.predicate)
}

/// `section_categories/1`: a single `category in [...]` condition's known
/// categories.
fn categories(row: &collections::Model) -> Vec<String> {
    if row.r#type != "smart" {
        return Vec::new();
    }
    let Some(decoded) = row
        .smart_rules
        .as_deref()
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
    else {
        return Vec::new();
    };
    let Some([condition]) = decoded
        .get("conditions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Vec::new();
    };
    if condition.get("field").and_then(Value::as_str) != Some("category")
        || condition.get("operator").and_then(Value::as_str) != Some("in")
    {
        return Vec::new();
    }
    condition
        .get("value")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .filter(|v| CATEGORIES.iter().any(|(c, _)| c == v))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// `pinned_categories/1`: every pinned section's categories, distinct.
fn pinned_categories(rows: &[collections::Model]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in rows.iter().flat_map(categories) {
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

impl Collections {
    /// `list_pinned_sections/1`: the viewer's own pinned collections by
    /// `pinned_position`, then name.
    async fn pinned_rows(
        &self,
        p: &Principal,
    ) -> Result<Vec<collections::Model>, CollectionsError> {
        Ok(collections::Entity::find()
            .filter(collections::Column::UserId.eq(DbUuid(p.user_id)))
            .filter(collections::Column::PinnedPosition.is_not_null())
            .order_by_asc(collections::Column::PinnedPosition)
            .order_by_asc(collections::Column::Name)
            .all(self.db.conn())
            .await?)
    }

    /// `list_pinned_sections/2`: the sidebar's sections with their counts.
    pub async fn sections(&self, p: &Principal) -> Result<Vec<Section>, CollectionsError> {
        let rows = self.pinned_rows(p).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let count = self.section_count(p, &row).await?;
            out.push(Section {
                view: self.view(p, row).await?,
                count,
            });
        }
        Ok(out)
    }

    async fn section_count(
        &self,
        p: &Principal,
        row: &collections::Model,
    ) -> Result<u64, CollectionsError> {
        if row.r#type != "smart" {
            let ids = self.member_ids(row.id.0).await?;
            return Ok(self.library.visible_item_ids(p, &ids).await?.len() as u64);
        }
        match rules::compile_text(row.smart_rules.as_deref().unwrap_or("{}"), self.clock.now()) {
            Ok(c) => Ok(self
                .library
                .count_filtered(Some(p), &c.predicate, None)
                .await?),
            Err(_) => Ok(0),
        }
    }

    /// `claimed_categories/1` and `excluded_queries/1` for the viewer.
    pub async fn claims(&self, p: &Principal) -> Result<SectionClaims, CollectionsError> {
        let exclusive: Vec<collections::Model> = self
            .pinned_rows(p)
            .await?
            .into_iter()
            .filter(|r| r.exclusive)
            .collect();
        let now = self.clock.now();
        Ok(SectionClaims {
            categories: pinned_categories(&exclusive),
            predicates: exclusive
                .iter()
                .filter_map(|r| exclusion(&r.r#type, r.smart_rules.as_deref(), now))
                .collect(),
        })
    }

    /// `pinned_categories/1` over every pinned section (the anime nudge).
    pub async fn pinned_categories(&self, p: &Principal) -> Result<Vec<String>, CollectionsError> {
        Ok(pinned_categories(&self.pinned_rows(p).await?))
    }

    /// `exclusive_eligible?/1`: a smart collection whose rules make an
    /// exclusion query.
    pub fn exclusive_eligible(&self, view: &CollectionView) -> bool {
        exclusion(&view.kind, view.smart_rules.as_deref(), self.clock.now()).is_some()
    }

    /// `pin_section/3`: appends a smart collection the viewer owns to their
    /// sidebar; `exclusive` only sticks when eligible; `sidebar_icon`, when
    /// given, replaces the icon.
    pub async fn pin(
        &self,
        p: &Principal,
        id: Uuid,
        exclusive: bool,
        sidebar_icon: Option<Option<String>>,
    ) -> Result<CollectionView, CollectionsError> {
        let row = self
            .visible(p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.r#type != "smart" {
            return Err(CollectionsError::NotSmart);
        }
        let next = self
            .pinned_rows(p)
            .await?
            .iter()
            .filter_map(|r| r.pinned_position)
            .max()
            .unwrap_or(-1)
            + 1;
        let eligible =
            exclusion(&row.r#type, row.smart_rules.as_deref(), self.clock.now()).is_some();
        let row = self.owned(p, id).await?;
        let attrs = CollectionAttrs {
            pinned_position: Some(Some(next)),
            exclusive: Some(exclusive && eligible),
            sidebar_icon,
            ..CollectionAttrs::default()
        };
        self.update_row(p, row, &attrs).await
    }

    /// `unpin_section/2`: off the sidebar, no longer exclusive; the
    /// collection stays.
    pub async fn unpin(&self, p: &Principal, id: Uuid) -> Result<CollectionView, CollectionsError> {
        let row = self.owned(p, id).await?;
        let attrs = CollectionAttrs {
            pinned_position: Some(None),
            exclusive: Some(false),
            ..CollectionAttrs::default()
        };
        self.update_row(p, row, &attrs).await
    }

    /// The section settings form (`save_section`): name, icon and
    /// exclusive (only when eligible).
    pub async fn update_section(
        &self,
        p: &Principal,
        id: Uuid,
        name: String,
        sidebar_icon: Option<String>,
        exclusive: bool,
    ) -> Result<CollectionView, CollectionsError> {
        let row = self.owned(p, id).await?;
        let eligible =
            exclusion(&row.r#type, row.smart_rules.as_deref(), self.clock.now()).is_some();
        let attrs = CollectionAttrs {
            name: Some(name),
            sidebar_icon: Some(sidebar_icon),
            exclusive: Some(exclusive && eligible),
            ..CollectionAttrs::default()
        };
        self.update_row(p, row, &attrs).await
    }

    /// `SectionLive.New`'s create: the viewer's pinned section with the
    /// preset's name if there is one, else a new private smart collection
    /// pinned with the preset's icon and exclusivity.
    pub async fn add_section_preset(
        &self,
        p: &Principal,
        key: &str,
    ) -> Result<CollectionView, CollectionsError> {
        let preset = presets::section(key).ok_or(CollectionsError::UnknownPreset)?;
        if let Some(existing) = self
            .pinned_rows(p)
            .await?
            .into_iter()
            .find(|r| r.name == preset.name)
        {
            return self.view(p, existing).await;
        }
        let created = self
            .create(
                p,
                CollectionAttrs {
                    name: Some(preset.name.to_owned()),
                    kind: Some("smart".to_owned()),
                    visibility: Some("private".to_owned()),
                    smart_rules: Some(Some(preset.rules.to_string())),
                    ..CollectionAttrs::default()
                },
            )
            .await?;
        self.pin(
            p,
            created.id,
            preset.exclusive,
            Some(Some(preset.icon.to_owned())),
        )
        .await
    }

    /// A section page (`/sections/:id`): the smart collection the viewer
    /// can see, and its rules as a listing filter (`None` when the rules
    /// are unusable: the page shows an error state). A manual or unknown
    /// collection is `NotFound`.
    pub async fn section(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<(CollectionView, Option<ItemPredicate>), CollectionsError> {
        let row = self
            .visible(p, id)
            .await?
            .ok_or(CollectionsError::NotFound)?;
        if row.r#type != "smart" {
            return Err(CollectionsError::NotFound);
        }
        let predicate =
            rules::compile_text(row.smart_rules.as_deref().unwrap_or("{}"), self.clock.now())
                .ok()
                .map(|c| c.predicate);
        Ok((self.view(p, row).await?, predicate))
    }

    /// The section's listing: the library listing over its rules, both
    /// kinds, never excluding claimed items. Unusable rules list nothing.
    pub async fn section_listing(
        &self,
        p: &Principal,
        id: Uuid,
        mut query: ListingQuery,
    ) -> Result<ListingPage, CollectionsError> {
        let (_, predicate) = self.section(p, id).await?;
        let Some(predicate) = predicate else {
            return Ok(ListingPage::default());
        };
        query.kind = None;
        query.section = Some(predicate);
        Ok(self.library.listing(p, query).await?)
    }
}

/// The library's `SectionExclusions` hook.
pub(crate) struct Exclusions(pub(crate) Collections);

#[async_trait]
impl SectionExclusions for Exclusions {
    async fn claims(&self, user: &Principal) -> Result<SectionClaims, String> {
        self.0.claims(user).await.map_err(|e| e.to_string())
    }
}
