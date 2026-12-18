//! `parity sync`: assigning surfaces to slices and updating their ledgers.

#![allow(clippy::unwrap_used, reason = "test code")]

mod common;

use common::{fresh, inventory, map, surface};
use mydia_parity::SurfaceKind;
use mydia_parity::ledger::{Entry, Ledger, Ledgers, Status, sync};
use mydia_parity::slices::{KERNEL, SLICES};

fn entry<'a>(ledgers: &'a Ledgers, slice: &str, id: &str) -> Option<&'a Entry> {
    ledgers.get(slice)?.entries.iter().find(|e| e.id == id)
}

#[test]
fn sync_writes_one_ledger_per_slice_and_kernel() {
    let ledgers = fresh();
    assert_eq!(ledgers.len(), SLICES.len() + 1);
    assert!(ledgers.contains_key(KERNEL));
    for ledger in ledgers.values() {
        assert_eq!(ledger.tracked_mydia_commit, "abc1234");
    }
    assert!(ledgers["settings"].entries.is_empty());
}

#[test]
fn sync_adds_new_as_todo() {
    let ledgers = fresh();
    let e = entry(&ledgers, "indexers", "route:GET /api/v1/indexers").unwrap();
    assert_eq!(e.status, Status::Todo);
    assert!(e.evidence.is_empty());
    assert_eq!(e.notes, "");
    assert!(entry(&ledgers, "indexers", "table:indexer_configs").is_some());
    assert!(entry(&ledgers, "accounts", "table:users").is_some());
    assert!(entry(&ledgers, KERNEL, "table:schema_migrations").is_some());
}

#[test]
fn sync_preserves_existing_status() {
    let mut existing = fresh();
    let ledger = existing.get_mut("indexers").unwrap();
    let e = ledger
        .entries
        .iter_mut()
        .find(|e| e.id == "route:GET /api/v1/indexers")
        .unwrap();
    e.status = Status::Verified;
    e.evidence = vec!["mydia-indexers::api::lists_indexers".to_owned()];
    e.notes = "matches Elixir ordering".to_owned();

    let synced = sync(&map(), &inventory(), &existing).unwrap();
    let e = entry(&synced, "indexers", "route:GET /api/v1/indexers").unwrap();
    assert_eq!(e.status, Status::Verified);
    assert_eq!(e.evidence, ["mydia-indexers::api::lists_indexers"]);
    assert_eq!(e.notes, "matches Elixir ordering");
}

#[test]
fn sync_keeps_status_when_an_entry_moves_slice() {
    let mut existing = fresh();
    existing.get_mut("settings").unwrap().entries.push(Entry {
        id: "table:indexer_configs".to_owned(),
        status: Status::Ported,
        evidence: Vec::new(),
        notes: String::new(),
        unobservable: String::new(),
    });
    existing
        .get_mut("indexers")
        .unwrap()
        .entries
        .retain(|e| e.id != "table:indexer_configs");
    let synced = sync(&map(), &inventory(), &existing).unwrap();
    assert!(entry(&synced, "settings", "table:indexer_configs").is_none());
    let e = entry(&synced, "indexers", "table:indexer_configs").unwrap();
    assert_eq!(e.status, Status::Ported);
}

#[test]
fn sync_removes_vanished_ids() {
    let mut existing = fresh();
    existing.get_mut("accounts").unwrap().entries.push(Entry {
        id: "table:gone".to_owned(),
        status: Status::Wip,
        evidence: Vec::new(),
        notes: String::new(),
        unobservable: String::new(),
    });
    let synced = sync(&map(), &inventory(), &existing).unwrap();
    assert!(entry(&synced, "accounts", "table:gone").is_none());
    assert!(entry(&synced, "accounts", "table:users").is_some());
}

#[test]
fn sync_writes_dropped_with_reason() {
    let ledgers = fresh();
    let e = entry(&ledgers, KERNEL, "table:perf_rollups").unwrap();
    assert_eq!(e.status, Status::Dropped);
    assert_eq!(e.notes, "Developer-only diagnostics.");
}

#[test]
fn sync_fails_on_unassigned_surface() {
    let mut inv = inventory();
    inv.push(surface("table:mystery", SurfaceKind::Table, ""));
    inv.push(surface(
        "job:Mydia.Jobs.Nobody",
        SurfaceKind::Job,
        "Mydia.Jobs.Nobody",
    ));
    let err = sync(&map(), &inv, &Ledgers::new()).unwrap_err().to_string();
    assert!(err.contains("table:mystery"), "{err}");
    assert!(err.contains("job:Mydia.Jobs.Nobody"), "{err}");
}

#[test]
fn ledger_round_trips_through_toml() {
    let ledgers = fresh();
    for ledger in ledgers.values() {
        let text = ledger.render();
        assert_eq!(&Ledger::parse(&text).unwrap(), ledger);
    }
    let text = ledgers["indexers"].render();
    assert!(
        text.contains("[meta]\ntracked_mydia_commit = \"abc1234\"\n"),
        "{text}"
    );
    assert!(text.contains("[[entry]]\nid = \"route:GET /api/v1/indexers\"\nstatus = \"todo\"\n"));
}

#[test]
fn slice_map_rejects_unknown_slice() {
    let err = mydia_parity::slices::SliceMap::parse(
        "tracked_mydia_commit = \"x\"\n[contexts]\nfoo = \"nowhere\"\n",
    )
    .unwrap_err();
    assert!(format!("{err:#}").contains("nowhere"), "{err:#}");
}
