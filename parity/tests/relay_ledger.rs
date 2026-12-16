//! The relay ledger (`crates/relay/PARITY.toml`): route coverage, the pinned
//! commit and the evidence rule shared with the slice ledgers.

#![allow(clippy::unwrap_used, reason = "test code")]

mod common;

use common::{fresh, inventory, map};
use mydia_parity::check::{Junit, check, check_relay};
use mydia_parity::ledger::{Ledger, RELAY, Status};

const JUNIT: &str = include_str!("fixtures/nextest_junit.xml");
const PIN: &str = "870a9ecb0cb0cb7f12e7ce36cb91b835d1080051\n";
const ROUTES: &str = "GET /health\nPOST /feedback\n";
const RUST_ONLY: &str = "";

fn ledger(commit: &str) -> Ledger {
    Ledger::parse(&format!(
        r#"
[meta]
tracked_mydia_commit = "{commit}"

[[entry]]
id = "route:GET /health"
status = "todo"

[[entry]]
id = "route:POST /feedback"
status = "todo"

[[entry]]
id = "job:cache_cleanup"
status = "todo"
"#
    ))
    .unwrap()
}

fn pinned() -> Ledger {
    ledger(PIN.trim())
}

#[test]
fn relay_ledger_covering_every_route_passes() {
    assert_eq!(
        check_relay(&pinned(), ROUTES, RUST_ONLY, PIN),
        Vec::<String>::new()
    );
}

#[test]
fn relay_ledger_must_cover_every_route() {
    let problems = check_relay(
        &pinned(),
        "GET /health\nPOST /feedback\nGET /tmdb/tv/popular\n",
        RUST_ONLY,
        PIN,
    );
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].contains("GET /tmdb/tv/popular"),
        "{problems:#?}"
    );
}

#[test]
fn relay_ledger_rejects_a_route_not_in_routes_txt() {
    let problems = check_relay(&pinned(), "GET /health\n", RUST_ONLY, PIN);
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(problems[0].contains("POST /feedback"), "{problems:#?}");
}

#[test]
fn relay_ledger_covers_the_rust_only_routes_too() {
    // A route only the Rust relay has needs an entry like any other ...
    let problems = check_relay(
        &pinned(),
        "GET /health\n",
        "POST /feedback\nPOST /errors/:id/mute\n",
        PIN,
    );
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].contains("POST /errors/:id/mute"),
        "{problems:#?}"
    );
    // ... and an entry for one of them is not a stray route.
    let mut ledger = pinned();
    ledger.entries.truncate(2);
    assert_eq!(
        check_relay(&ledger, "GET /health\n", "POST /feedback\n", PIN),
        Vec::<String>::new()
    );
}

#[test]
fn relay_ledger_commit_must_match_pin() {
    let problems = check_relay(&ledger("abc1234"), ROUTES, RUST_ONLY, PIN);
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(problems[0].contains("abc1234"), "{problems:#?}");
    assert!(problems[0].contains("COMMIT"), "{problems:#?}");
}

#[test]
fn relay_verified_entries_need_passing_evidence() {
    let junit = Junit::parse(JUNIT).unwrap();
    let mut ledgers = fresh();
    let mut relay = pinned();
    relay.entries[0].status = Status::Verified;
    ledgers.insert(RELAY.to_owned(), relay);

    // The relay ledger is not an "unknown slice", and a verified entry with no
    // evidence fails.
    let p = check(&map(), &inventory(), &ledgers, Some(&junit));
    assert_eq!(p.len(), 1, "{p:#?}");
    assert!(p[0].contains("route:GET /health") && p[0].contains("no evidence"));

    // Evidence missing from the report fails.
    ledgers.get_mut(RELAY).unwrap().entries[0].evidence = vec!["mydia-relay::ops::nope".into()];
    let p = check(&map(), &inventory(), &ledgers, Some(&junit));
    assert_eq!(p.len(), 1, "{p:#?}");
    assert!(p[0].contains("mydia-relay::ops::nope") && p[0].contains("not in the JUnit"));

    // A relay entry sharing an id with an inventory surface never leaks into a
    // slice ledger.
    ledgers.get_mut(RELAY).unwrap().entries[0].id = "route:GET /api/v1/indexers".into();
    ledgers.get_mut(RELAY).unwrap().entries[0].evidence = vec!["x::y".into()];
    let p = check(&map(), &inventory(), &ledgers, None);
    assert_eq!(p, Vec::<String>::new());
}
