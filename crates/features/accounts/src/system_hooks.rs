//! `system` hooks implemented by `accounts`: persisting the user's
//! last-seen changelog version (`user.last_seen_changelog_version`, stored in
//! the free-form `user_preferences` map like the other account preferences).

use async_trait::async_trait;
use mydia_system::hooks::ChangelogSeen;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Accounts;

const LAST_SEEN_KEY: &str = "last_seen_changelog_version";

pub(crate) struct ChangelogSeenHook {
    accounts: Accounts,
}

impl ChangelogSeenHook {
    pub(crate) fn new(accounts: Accounts) -> Self {
        Self { accounts }
    }
}

#[async_trait]
impl ChangelogSeen for ChangelogSeenHook {
    async fn last_seen(&self, user_id: Uuid) -> Result<Option<String>, String> {
        let prefs = self
            .accounts
            .preferences(user_id)
            .await
            .map_err(|err| err.to_string())?;
        Ok(prefs
            .get(LAST_SEEN_KEY)
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    async fn mark_seen(&self, user_id: Uuid, version: &str) -> Result<(), String> {
        let mut delta = Map::new();
        delta.insert(LAST_SEEN_KEY.to_owned(), Value::String(version.to_owned()));
        self.accounts
            .update_preferences(user_id, delta)
            .await
            .map_err(|err| err.to_string())?;
        Ok(())
    }
}
