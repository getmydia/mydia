//! `MetadataRelay.PlayerLogs.ReportBudget`: a per-address daily byte budget
//! for `kind: "report"` uploads only (`PLAYER_LOGS_REPORT_BUDGET_BYTES`,
//! default 256 MiB), shared by every device behind an address.
//!
//! Kept in memory as Elixir keeps it in ETS: one `(day, bytes)` entry per
//! address, so a restart clears every count. There is no reset timer: an
//! entry dated a previous UTC day counts as zero and is overwritten by the
//! next reservation (`job:report_budget_reset` in PARITY is this lazy reset).
//! The check and the increment run under one lock, so two concurrent
//! reservations cannot both read "room left" and both land.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use chrono::{DateTime, NaiveDate, Utc};

use super::seconds_until_midnight;

/// The default budget (`@default_budget_bytes`).
pub const DEFAULT_BUDGET_BYTES: u64 = 256 * 1024 * 1024;

/// The reservation would pass the budget; retry after `retry_after` seconds
/// (the next UTC midnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the daily report budget is spent")]
pub struct BudgetExceeded {
    pub retry_after: u64,
}

impl mydia_core::error::Classify for BudgetExceeded {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        mydia_core::error::ErrorKind::Unavailable
    }
}

#[derive(Debug)]
pub struct ReportBudget {
    budget: u64,
    table: Mutex<HashMap<String, (NaiveDate, u64)>>,
}

impl ReportBudget {
    pub fn new(budget: u64) -> ReportBudget {
        ReportBudget {
            budget,
            table: Mutex::new(HashMap::new()),
        }
    }

    /// The configured budget in bytes.
    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// `ReportBudget.reserve/3`: reserves `size` bytes against `address`'s
    /// budget for `now`'s UTC day, or refuses without reserving anything.
    pub fn reserve(
        &self,
        address: IpAddr,
        size: u64,
        now: DateTime<Utc>,
    ) -> Result<(), BudgetExceeded> {
        let today = now.date_naive();
        let key = address.to_string();
        let mut table = self.lock();
        let used = match table.get(&key) {
            Some((day, bytes)) if *day == today => *bytes,
            _ => 0,
        };
        if used.saturating_add(size) > self.budget {
            return Err(BudgetExceeded {
                retry_after: seconds_until_midnight(now),
            });
        }
        table.insert(key, (today, used + size));
        Ok(())
    }

    /// `ReportBudget.release/3`: gives back `size` bytes reserved for
    /// `address`, flooring at zero; nothing when the entry is from another day.
    pub fn release(&self, address: IpAddr, size: u64, now: DateTime<Utc>) {
        let today = now.date_naive();
        let mut table = self.lock();
        if let Some((day, bytes)) = table.get_mut(&address.to_string())
            && *day == today
        {
            *bytes = bytes.saturating_sub(size);
        }
    }

    /// `ReportBudget.used/2`: the bytes reserved for `address` today.
    pub fn used(&self, address: IpAddr, now: DateTime<Utc>) -> u64 {
        match self.lock().get(&address.to_string()) {
            Some((day, bytes)) if *day == now.date_naive() => *bytes,
            _ => 0,
        }
    }

    /// The raw entry for `address` (`:ets.lookup/2`), for tests.
    pub fn entry(&self, address: IpAddr) -> Option<(NaiveDate, u64)> {
        self.lock().get(&address.to_string()).copied()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (NaiveDate, u64)>> {
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
