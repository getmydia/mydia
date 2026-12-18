//! `parity check`: stale ledgers, evidence and dropped reasons.

#![allow(clippy::unwrap_used, reason = "test code")]

mod common;

use common::{fresh, inventory, map};
use mydia_parity::check::{Junit, Outcome, check};
use mydia_parity::ledger::{Entry, Ledgers, Status};

const JUNIT: &str = include_str!("fixtures/nextest_junit.xml");

fn set(ledgers: &mut Ledgers, slice: &str, id: &str, f: impl FnOnce(&mut Entry)) {
    let e = ledgers
        .get_mut(slice)
        .unwrap()
        .entries
        .iter_mut()
        .find(|e| e.id == id)
        .unwrap();
    f(e);
}

fn verify(ledgers: &mut Ledgers, evidence: &[&str]) {
    set(ledgers, "indexers", "route:GET /api/v1/indexers", |e| {
        e.status = Status::Verified;
        e.evidence = evidence.iter().map(|s| (*s).to_owned()).collect();
    });
}

fn problems(ledgers: &Ledgers, junit: Option<&str>) -> Vec<String> {
    let junit = junit.map(|x| Junit::parse(x).unwrap());
    check(&map(), &inventory(), ledgers, junit.as_ref())
}

fn assert_fails(problems: &[String], needle: &str) {
    assert!(
        problems.iter().any(|p| p.contains(needle)),
        "expected a problem mentioning {needle:?}, got {problems:#?}"
    );
}

#[test]
fn fresh_ledgers_pass() {
    assert_eq!(problems(&fresh(), None), Vec::<String>::new());
    assert_eq!(problems(&fresh(), Some(JUNIT)), Vec::<String>::new());
}

#[test]
fn junit_reads_nextest_shape() {
    let junit = Junit::parse(JUNIT).unwrap();
    assert_eq!(junit.len(), 5);
}

#[test]
fn verified_without_evidence_fails() {
    let mut ledgers = fresh();
    verify(&mut ledgers, &[]);
    let p = problems(&ledgers, None);
    assert_fails(&p, "route:GET /api/v1/indexers");
    assert_fails(&p, "no evidence");
}

#[test]
fn verified_with_evidence_ok_without_junit() {
    let mut ledgers = fresh();
    verify(&mut ledgers, &["mydia-indexers::api::lists_indexers"]);
    assert_eq!(problems(&ledgers, None), Vec::<String>::new());
}

#[test]
fn evidence_passed_in_junit_ok() {
    let mut ledgers = fresh();
    verify(
        &mut ledgers,
        &[
            "mydia-indexers::api::lists_indexers",
            "mydia-accounts::users::tests::lists_users",
        ],
    );
    assert_eq!(problems(&ledgers, Some(JUNIT)), Vec::<String>::new());
}

#[test]
fn evidence_missing_from_junit_fails() {
    let mut ledgers = fresh();
    verify(&mut ledgers, &["mydia-indexers::api::does_not_exist"]);
    let p = problems(&ledgers, Some(JUNIT));
    assert_fails(&p, "mydia-indexers::api::does_not_exist");
    assert_fails(&p, "not in the JUnit report");
}

#[test]
fn evidence_failed_in_junit_fails() {
    let mut ledgers = fresh();
    verify(&mut ledgers, &["mydia-indexers::api::shows_indexer"]);
    assert_fails(&problems(&ledgers, Some(JUNIT)), "failed");

    let mut ledgers = fresh();
    verify(&mut ledgers, &["mydia-indexers::api::tests_indexer"]);
    assert_fails(&problems(&ledgers, Some(JUNIT)), "errored");
}

#[test]
fn evidence_skipped_in_junit_fails() {
    let mut ledgers = fresh();
    // One good test does not excuse a skipped one.
    verify(
        &mut ledgers,
        &[
            "mydia-indexers::api::lists_indexers",
            "mydia-indexers::api::refreshes_indexers",
        ],
    );
    let p = problems(&ledgers, Some(JUNIT));
    assert_fails(&p, "mydia-indexers::api::refreshes_indexers");
    assert_fails(&p, "skipped");
}

#[test]
fn dropped_without_reason_fails() {
    let mut ledgers = fresh();
    set(&mut ledgers, "accounts", "table:users", |e| {
        e.status = Status::Dropped;
        e.notes = "  ".to_owned();
    });
    let p = problems(&ledgers, None);
    assert_fails(&p, "table:users");
    assert_fails(&p, "dropped without a reason");
}

#[test]
fn stale_ledger_fails() {
    // Missing entry.
    let mut ledgers = fresh();
    ledgers
        .get_mut("accounts")
        .unwrap()
        .entries
        .retain(|e| e.id != "table:users");
    let p = problems(&ledgers, None);
    assert_fails(&p, "accounts");
    assert_fails(&p, "parity sync");

    // Entry no longer in the inventory.
    let mut ledgers = fresh();
    ledgers.get_mut("accounts").unwrap().entries.push(Entry {
        id: "table:gone".to_owned(),
        status: Status::Todo,
        evidence: Vec::new(),
        notes: String::new(),
        unobservable: String::new(),
    });
    assert_fails(&problems(&ledgers, None), "parity sync");

    // A whole ledger missing.
    let mut ledgers = fresh();
    ledgers.remove("vpn");
    assert_fails(&problems(&ledgers, None), "vpn");
}

#[test]
fn tracked_commit_mismatch_fails() {
    let mut ledgers = fresh();
    ledgers.get_mut("indexers").unwrap().tracked_mydia_commit = "0000000".to_owned();
    let p = problems(&ledgers, None);
    assert_fails(&p, "0000000");
    assert_fails(&p, "abc1234");
}

#[test]
fn merges_cases_from_several_reports() {
    let pass =
        r#"<testsuites><testsuite><testcase name="x" classname="a"/></testsuite></testsuites>"#;
    let fail = r#"<testsuites><testsuite><testcase name="x" classname="a"><failure/></testcase><testcase name="y" classname="b"/></testsuite></testsuites>"#;
    let mut junit = Junit::parse(pass).unwrap();
    assert_eq!(junit.outcome("a::x"), Some(Outcome::Passed));
    junit.merge(Junit::parse(fail).unwrap());
    assert_eq!(junit.outcome("a::x"), Some(Outcome::Failed));
    assert_eq!(junit.outcome("b::y"), Some(Outcome::Passed));
    assert_eq!(junit.len(), 2);

    // Order does not matter.
    let mut junit = Junit::parse(fail).unwrap();
    junit.merge(Junit::parse(pass).unwrap());
    assert_eq!(junit.outcome("a::x"), Some(Outcome::Failed));
}
