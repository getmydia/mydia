//! `plugins`' implementation of accounts' [`mydia_accounts::hooks::PluginUserData`]:
//! reset a user's plugin shelves when their access restrictions change and
//! sweep the reserved store prefixes of their plugin account links when the
//! user is deleted (`Mydia.Accounts` calls into `Mydia.Plugins`).

use async_trait::async_trait;
use mydia_accounts::hooks::{PluginUserData, UserPluginCleanup};
use mydia_db::Db;
use mydia_events::EventBus;
use uuid::Uuid;

/// Accounts' plugin user-data hook over this slice's tables.
pub struct AccountsHooks {
    db: Db,
    events: EventBus,
}

impl AccountsHooks {
    pub fn new(db: Db, events: EventBus) -> Self {
        Self { db, events }
    }
}

#[async_trait]
impl PluginUserData for AccountsHooks {
    async fn reset_shelves(&self, user_id: Uuid) {
        if let Err(error) = crate::shelves::reset_for_user(&self.db, &self.events, user_id).await {
            tracing::warn!(%user_id, %error, "Could not reset plugin shelves after a restriction change");
        }
    }

    async fn prepare_user_deletion(&self, user_id: Uuid) -> UserPluginCleanup {
        match crate::account_links::list_for_user(&self.db, user_id).await {
            Ok(links) => UserPluginCleanup {
                links: links
                    .into_iter()
                    .map(|link| (link.instance_id, link.id))
                    .collect(),
            },
            Err(error) => {
                tracing::warn!(%user_id, %error, "Could not list plugin links before deleting a user");
                UserPluginCleanup::default()
            }
        }
    }

    async fn sweep_user_cleanup(&self, cleanup: UserPluginCleanup) {
        for (instance_id, link_id) in cleanup.links {
            if let Err(error) = crate::kv::delete_link_prefix(&self.db, instance_id, link_id).await
            {
                tracing::warn!(%instance_id, %link_id, %error, "Could not sweep plugin store after deleting a user");
            }
        }
    }
}
