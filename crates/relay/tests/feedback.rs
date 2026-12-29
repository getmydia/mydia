//! `feedback_test.exs`, `feedback_ingest_test.exs` and the feedback cases of
//! `ingest_rejection_test.exs`, plus the mail the notifier sends.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{TimeZone as _, Utc};
use mydia_db::types::UtcSeconds;
use mydia_relay::config::{FeedbackMail, SmtpConfig};
use mydia_relay::db::entities::feedback_submissions as submissions;
use mydia_relay::feedback::notifier::{Mail, Notifier as _, SmtpNotifier, new_submission_mail};
use mydia_relay::feedback::{
    FeedbackError, NewSubmission, State, create_submission, get_submission, latest_unread,
    list_submissions, set_github_ref, set_state,
};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

const MAIL_ENV: [(&str, &str); 3] = [
    ("FEEDBACK_EMAIL_TO", "maintainer@example.com"),
    ("FEEDBACK_EMAIL_FROM", "metadata-relay@example.com"),
    ("FEEDBACK_DASHBOARD_URL", "https://relay.example.com"),
];

async fn relay() -> TestRelay {
    TestRelay::with_env(&MAIL_ENV).await
}

fn new(r#type: &str, message: &str) -> NewSubmission {
    NewSubmission {
        r#type: r#type.to_owned(),
        message: message.to_owned(),
        ..NewSubmission::default()
    }
}

async fn create(relay: &TestRelay, attrs: &NewSubmission) -> submissions::Model {
    create_submission(&relay.state.db, Utc::now(), attrs)
        .await
        .unwrap()
}

async fn count(relay: &TestRelay) -> u64 {
    submissions::Entity::find()
        .count(relay.state.db.conn())
        .await
        .unwrap()
}

// ---- feedback_test.exs ----

#[tokio::test]
async fn feedback_test__create_submission_1_stores_a_required_feedback_submission() {
    let relay = relay().await;
    let s = create(&relay, &new("bug", "Something broke")).await;
    assert_eq!(s.state, "unread");
    assert_eq!(s.r#type, "bug");
    assert_eq!(s.message, "Something broke");
    assert_eq!(s.id.len(), 36);
}

#[tokio::test]
async fn feedback_test__create_submission_1_accepts_optional_fields() {
    let relay = relay().await;
    let s = create(
        &relay,
        &NewSubmission {
            contact: Some("user@example.com".into()),
            instance_id: Some("instance-123".into()),
            mydia_version: Some("1.2.3-dev".into()),
            source_ip: Some("203.0.113.10".into()),
            ..new("idea", "Add watch party mode")
        },
    )
    .await;
    assert_eq!(s.contact.as_deref(), Some("user@example.com"));
    assert_eq!(s.instance_id.as_deref(), Some("instance-123"));
    assert_eq!(s.mydia_version.as_deref(), Some("1.2.3-dev"));
    assert_eq!(s.source_ip.as_deref(), Some("203.0.113.10"));
}

#[tokio::test]
async fn feedback_test__create_submission_1_accepts_nil_instance_id() {
    let relay = relay().await;
    let s = create(
        &relay,
        &NewSubmission {
            instance_id: None,
            ..new("question", "How?")
        },
    )
    .await;
    assert_eq!(s.instance_id, None);
}

#[tokio::test]
async fn feedback_test__create_submission_1_rejects_invalid_type() {
    let relay = relay().await;
    let error = create_submission(&relay.state.db, Utc::now(), &new("spam", "Buy now"))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        FeedbackError::Invalid(vec!["type is invalid".into()])
    );
    assert_eq!(count(&relay).await, 0);
}

#[tokio::test]
async fn feedback_test__create_submission_1_rejects_empty_message() {
    let relay = relay().await;
    let error = create_submission(&relay.state.db, Utc::now(), &new("bug", ""))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        FeedbackError::Invalid(vec!["message can't be blank".into()])
    );
}

#[tokio::test]
async fn feedback_test__list_submissions_1_filters_by_state_and_orders_newest_first() {
    let relay = relay().await;
    let old = create(&relay, &new("bug", "Old")).await;
    let archived = create(&relay, &new("idea", "Archived")).await;
    let newest = create(&relay, &new("question", "New")).await;
    for (id, day) in [(&old.id, 1), (&newest.id, 2)] {
        let at = Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap();
        submissions::Entity::update_many()
            .col_expr(
                submissions::Column::InsertedAt,
                Expr::value(UtcSeconds::new(at)),
            )
            .filter(submissions::Column::Id.eq(id.as_str()))
            .exec(relay.state.db.conn())
            .await
            .unwrap();
    }
    set_state(&relay.state.db, Utc::now(), &archived.id, State::Archived)
        .await
        .unwrap();

    let listed = list_submissions(&relay.state.db, Some(State::Unread), None)
        .await
        .unwrap();
    let ids: Vec<_> = listed.iter().map(|s| s.id.clone()).collect();
    assert_eq!(ids, vec![newest.id, old.id]);
}

#[tokio::test]
async fn latest_unread_is_the_newest_unread_up_to_the_limit() {
    let relay = relay().await;
    let mut ids = Vec::new();
    for day in 1..=4 {
        let at = Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap();
        let row = create_submission(&relay.state.db, at, &new("bug", "Message"))
            .await
            .unwrap();
        ids.push(row.id);
    }
    set_state(&relay.state.db, Utc::now(), &ids[3], State::Read)
        .await
        .unwrap();

    let latest = latest_unread(&relay.state.db, 2).await.unwrap();
    let latest: Vec<_> = latest.into_iter().map(|s| s.id).collect();
    assert_eq!(latest, [ids[2].clone(), ids[1].clone()]);
}

#[tokio::test]
async fn feedback_test__list_submissions_1_filters_by_type() {
    let relay = relay().await;
    let bug = create(&relay, &new("bug", "Bug")).await;
    create(&relay, &new("idea", "Idea")).await;
    let listed = list_submissions(&relay.state.db, None, Some("bug"))
        .await
        .unwrap();
    assert_eq!(listed, vec![bug]);
}

#[tokio::test]
async fn feedback_test__update_state_2_transitions_state() {
    let relay = relay().await;
    let s = create(&relay, &new("bug", "Bug")).await;
    let updated = set_state(&relay.state.db, Utc::now(), &s.id, State::Archived)
        .await
        .unwrap();
    assert_eq!(updated.state, "archived");
    assert_eq!(
        get_submission(&relay.state.db, &s.id).await.unwrap(),
        Some(updated)
    );
}

#[tokio::test]
async fn feedback_test__set_github_ref_2_persists_the_triage_tag() {
    let relay = relay().await;
    let s = create(&relay, &new("bug", "Bug")).await;
    let updated = set_github_ref(&relay.state.db, Utc::now(), &s.id, Some("gh#123"))
        .await
        .unwrap();
    assert_eq!(updated.github_ref.as_deref(), Some("gh#123"));
    let cleared = set_github_ref(&relay.state.db, Utc::now(), &s.id, Some("  "))
        .await
        .unwrap();
    assert_eq!(cleared.github_ref, None);
}

#[tokio::test]
async fn feedback_test__update_state_2_rejects_invalid_state() {
    // An invalid state is unrepresentable: the dashboard's string is parsed.
    assert_eq!(State::parse("invalid"), None);
    assert_eq!(State::parse("read"), Some(State::Read));
}

#[tokio::test]
async fn set_state_and_set_github_ref_report_a_missing_submission() {
    let relay = relay().await;
    let id = "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f";
    assert_eq!(
        set_state(&relay.state.db, Utc::now(), id, State::Read)
            .await
            .unwrap_err(),
        FeedbackError::NotFound
    );
    assert_eq!(get_submission(&relay.state.db, "nope").await.unwrap(), None);
}

#[tokio::test]
async fn set_state_to_the_current_state_writes_nothing() {
    let relay = relay().await;
    let s = create(&relay, &new("bug", "Bug")).await;
    let later = s.inserted_at.get() + chrono::Duration::hours(1);
    let same = set_state(&relay.state.db, later, &s.id, State::Unread)
        .await
        .unwrap();
    assert_eq!(same.updated_at, s.updated_at);
    let changed = set_state(&relay.state.db, later, &s.id, State::Read)
        .await
        .unwrap();
    assert_eq!(changed.updated_at.get(), UtcSeconds::new(later).get());
}

// ---- feedback_ingest_test.exs ----

async fn post_feedback(
    relay: &TestRelay,
    body: &Value,
    forwarded_for: Option<&str>,
) -> TestResponse {
    let mut req = Request::post("/feedback").header("content-type", "application/json");
    if let Some(ip) = forwarded_for {
        req = req.header("x-forwarded-for", ip);
    }
    relay
        .request(req.body(Body::from(body.to_string())).unwrap())
        .await
}

async fn await_mail(relay: &TestRelay, subject: &str) -> Mail {
    for _ in 0..100 {
        if let Some(mail) = relay
            .sent_mails()
            .into_iter()
            .find(|m| m.subject == subject)
        {
            return mail;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "expected matching feedback notification email, sent: {:?}",
        relay.sent_mails()
    );
}

fn errors_of(resp: &TestResponse) -> Vec<String> {
    let body = resp.json();
    assert_eq!(body["error"], "Validation failed");
    body["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_stores_valid_feedback() {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Playback froze", "contact": "user@example.com",
                "instance_id": "instance-1", "mydia_version": "1.2.3"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let body = resp.json();
    assert_eq!(body["status"], "created");
    let id = body["id"].as_str().unwrap();
    assert_eq!(
        resp.text(),
        format!(r#"{{"id":"{id}","status":"created"}}"#)
    );

    let s = get_submission(&relay.state.db, id).await.unwrap().unwrap();
    assert_eq!(s.r#type, "bug");
    assert_eq!(s.message, "Playback froze");
    assert_eq!(s.contact.as_deref(), Some("user@example.com"));
    assert_eq!(s.instance_id.as_deref(), Some("instance-1"));
    assert_eq!(s.mydia_version.as_deref(), Some("1.2.3"));
    assert_eq!(s.source_ip.as_deref(), Some("127.0.0.1"));

    let mail = await_mail(&relay, "[Mydia feedback] bug: Playback froze").await;
    assert_eq!(mail.to, "maintainer@example.com");
    assert_eq!(mail.from, "metadata-relay@example.com");
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_includes_submission_details_in_the_notification_email()
{
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "idea", "message": "Add watch party mode", "contact": "user@example.com",
                "instance_id": "instance-1", "mydia_version": "1.2.3"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let mail = await_mail(&relay, "[Mydia feedback] idea: Add watch party mode").await;
    for expected in [
        "Type: idea",
        "Contact: user@example.com",
        "Instance: instance-1",
        "Mydia version: 1.2.3",
        "Message:\nAdd watch party mode",
        "Dashboard: https://relay.example.com/feedback#feedback-",
    ] {
        assert!(mail.text_body.contains(expected), "{}", mail.text_body);
    }
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_sets_reply_to_to_the_contact_when_it_is_an_email_address()
 {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Subtitles are offset", "contact": "  Reporter@Example.COM  "}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let mail = await_mail(&relay, "[Mydia feedback] bug: Subtitles are offset").await;
    assert_eq!(mail.reply_to.as_deref(), Some("Reporter@Example.COM"));
    assert_eq!(mail.from, "metadata-relay@example.com");
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_omits_reply_to_when_the_contact_is_not_an_email_address()
 {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "idea", "message": "Add a dark theme", "contact": "@some-github-handle"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let mail = await_mail(&relay, "[Mydia feedback] idea: Add a dark theme").await;
    assert_eq!(mail.reply_to, None);
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_omits_reply_to_when_no_contact_was_given() {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "question", "message": "Where are logs stored?"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let mail = await_mail(&relay, "[Mydia feedback] question: Where are logs stored?").await;
    assert_eq!(mail.reply_to, None);
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_returns_400_when_type_is_missing() {
    let relay = relay().await;
    let resp = post_feedback(&relay, &json!({"message": "Playback froze"}), None).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert!(errors_of(&resp).contains(&"Missing required field: type".to_owned()));
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_returns_400_when_message_is_missing() {
    let relay = relay().await;
    let resp = post_feedback(&relay, &json!({"type": "bug"}), None).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert!(errors_of(&resp).contains(&"Missing required field: message".to_owned()));
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_returns_400_when_type_is_invalid() {
    let relay = relay().await;
    let resp = post_feedback(&relay, &json!({"type": "spam", "message": "Buy now"}), None).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert!(errors_of(&resp).contains(&"Invalid type: spam".to_owned()));
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_returns_400_when_an_optional_field_has_the_wrong_type()
{
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Playback froze", "contact": {"x": 1}}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert!(errors_of(&resp).contains(&"Invalid field: contact".to_owned()));
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_lists_every_error_in_field_order() {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": 5, "contact": 1, "mydia_version": []}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"Validation failed","errors":["Missing required field: type","Missing required field: message","Invalid field: contact","Invalid field: mydia_version"]}"#
    );
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_returns_400_with_a_distinct_body_when_message_is_too_long()
 {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "a".repeat(4097)}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"Message too long","limit_bytes":4096}"#
    );
    // 4096 bytes is still fine; the cap is in bytes, not characters.
    let ok = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "a".repeat(4096)}),
        None,
    )
    .await;
    assert_eq!(ok.status, StatusCode::CREATED);
    let multibyte = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "é".repeat(2049)}),
        None,
    )
    .await;
    assert_eq!(multibyte.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn feedback_ingest_test__post_feedback_accepts_omitted_optional_fields_and_ignores_unknown_fields()
 {
    let relay = relay().await;
    let resp = post_feedback(
        &relay,
        &json!({"type": "question", "message": "How does this work?", "extra_field": "ignored"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let id = resp.json()["id"].as_str().unwrap().to_owned();
    let s = get_submission(&relay.state.db, &id).await.unwrap().unwrap();
    assert_eq!(s.contact, None);
    assert_eq!(s.instance_id, None);
    assert_eq!(s.mydia_version, None);
}

#[tokio::test]
async fn feedback_ingest_test__omitting_instance_id_does_not_create_a_shared_bucket_across_different_callers()
 {
    let relay = relay().await;
    for i in 1..=5 {
        let resp = post_feedback(
            &relay,
            &json!({"type": "bug", "message": format!("Message {i}"), "instance_id": null}),
            Some(&format!("203.0.113.{i}")),
        )
        .await;
        assert_eq!(resp.status, StatusCode::CREATED);
    }
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Message 6", "instance_id": null}),
        Some("203.0.113.6"),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(count(&relay).await, 6);
}

#[tokio::test]
async fn feedback_ingest_test__still_rate_limits_the_sixth_request_from_one_ip_when_instance_id_is_omitted()
 {
    let relay = relay().await;
    for i in 1..=5 {
        let resp = post_feedback(
            &relay,
            &json!({"type": "bug", "message": format!("Message {i}"), "instance_id": null}),
            None,
        )
        .await;
        assert_eq!(resp.status, StatusCode::CREATED);
    }
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Message 6", "instance_id": null}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.headers["retry-after"], "3600");
    assert_eq!(count(&relay).await, 5);
}

#[tokio::test]
async fn feedback_ingest_test__rate_limits_the_sixth_request_from_one_ip() {
    let relay = relay().await;
    for i in 1..=5 {
        let resp = post_feedback(
            &relay,
            &json!({"type": "bug", "message": format!("Message {i}"), "instance_id": format!("instance-{i}")}),
            None,
        )
        .await;
        assert_eq!(resp.status, StatusCode::CREATED);
    }
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Message 6", "instance_id": "instance-6"}),
        None,
    )
    .await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        resp.text(),
        r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#
    );
    assert_eq!(resp.headers["retry-after"], "3600");
    assert_eq!(count(&relay).await, 5);
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_rate_limited_total 1")
    );
}

#[tokio::test]
async fn feedback_ingest_test__rate_limits_the_sixth_request_for_one_instance_from_different_ips() {
    let relay = relay().await;
    for i in 1..=5 {
        let resp = post_feedback(
            &relay,
            &json!({"type": "idea", "message": format!("Message {i}"), "instance_id": "same"}),
            Some(&format!("198.51.100.{i}")),
        )
        .await;
        assert_eq!(resp.status, StatusCode::CREATED);
    }
    let resp = post_feedback(
        &relay,
        &json!({"type": "idea", "message": "Message 6", "instance_id": "same"}),
        Some("198.51.100.6"),
    )
    .await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(count(&relay).await, 5);
}

#[tokio::test]
async fn feedback_ingest_test__a_caller_supplied_instance_id_cannot_collide_with_another_callers_fallback_bucket()
 {
    let relay = relay().await;
    let victim_ip = "203.0.113.77";
    for i in 1..=5 {
        let resp = post_feedback(
            &relay,
            &json!({"type": "bug", "message": format!("Attacker {i}"), "instance_id": format!("ip:{victim_ip}")}),
            Some(&format!("198.51.100.{i}")),
        )
        .await;
        assert_eq!(resp.status, StatusCode::CREATED);
    }
    let resp = post_feedback(
        &relay,
        &json!({"type": "bug", "message": "Victim", "instance_id": null}),
        Some(victim_ip),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
}

// ---- ingest_rejection_test.exs: POST /feedback ----

async fn capture_logs<F: Future>(f: F) -> (F::Output, String) {
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let writer = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let out = f.await;
    drop(guard);
    let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    (out, text)
}

async fn post_raw(relay: &TestRelay, body: impl Into<Vec<u8>>) -> TestResponse {
    let body = body.into();
    relay
        .request(
            Request::post("/feedback")
                .header("content-type", "application/json")
                .header("user-agent", "probe/1.0")
                .header("cf-connecting-ip", "2001:db8::1")
                .header("content-length", body.len().to_string())
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn rejected(relay: &TestRelay, reason: &str) -> u64 {
    let prefix = format!(
        "metadata_relay_ingest_rejected_total{{endpoint=\"feedback\",reason=\"{reason}\"}} "
    );
    relay
        .state
        .metrics
        .render()
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(|n| n.parse().unwrap()))
        .unwrap_or(0)
}

#[tokio::test]
async fn ingest_rejection_test__post_feedback_a_body_missing_required_fields_is_logged_and_counted()
{
    let relay = relay().await;
    let (resp, log) = capture_logs(post_raw(&relay, r#"{"type":"bug"}"#)).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected(&relay, "validation"), 1);
    assert!(log.contains("endpoint=feedback"), "{log}");
    assert!(log.contains("Missing required field: message"), "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__post_feedback_an_over_long_message_is_counted_as_message_too_long_without_logging_the_message()
 {
    let relay = relay().await;
    let body = json!({"type": "bug", "message": "SECRET".repeat(700)}).to_string();
    let (resp, log) = capture_logs(post_raw(&relay, body)).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected(&relay, "message_too_long"), 1);
    assert!(!log.contains("SECRETSECRET"), "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__post_feedback_a_rate_limited_request_is_counted_and_not_logged() {
    let relay = relay().await;
    for _ in 0..5 {
        assert_eq!(
            post_raw(&relay, r#"{"type":"bug","message":"hi"}"#)
                .await
                .status,
            StatusCode::CREATED
        );
    }
    let (resp, log) = capture_logs(post_raw(&relay, r#"{"type":"bug","message":"hi"}"#)).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(rejected(&relay, "rate_limited"), 1);
    assert!(!log.contains("[Ingest] rejected"), "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__post_feedback_a_malformed_body_is_not_json() {
    let relay = relay().await;
    let resp = post_raw(&relay, "{oops").await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json()["error"], "Invalid JSON");
    assert_eq!(rejected(&relay, "not_json"), 1);
}

// ---- the notifier ----

#[tokio::test]
async fn mail_failure_does_not_fail_request() {
    let relay = relay().await;
    relay.notifier.fail(true);
    let (resp, log) = capture_logs(async {
        let resp = post_feedback(
            &relay,
            &json!({"type": "bug", "message": "Mail is down"}),
            None,
        )
        .await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        resp
    })
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(count(&relay).await, 1);
    assert!(relay.sent_mails().is_empty());
    assert!(
        log.contains("Failed to send feedback notification email"),
        "{log}"
    );
}

#[tokio::test]
async fn no_mail_is_sent_without_a_recipient() {
    let relay = TestRelay::new().await;
    let resp = post_feedback(&relay, &json!({"type": "bug", "message": "Hello"}), None).await;
    assert_eq!(resp.status, StatusCode::CREATED);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(relay.sent_mails().is_empty());
}

fn model(message: &str, contact: Option<&str>) -> submissions::Model {
    let at = UtcSeconds::new(Utc.with_ymd_and_hms(2026, 5, 16, 9, 30, 5).unwrap());
    submissions::Model {
        id: "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f".into(),
        r#type: "bug".into(),
        message: message.into(),
        contact: contact.map(Into::into),
        instance_id: None,
        mydia_version: Some("1.2.3".into()),
        source_ip: Some("203.0.113.10".into()),
        state: "unread".into(),
        github_ref: None,
        inserted_at: at,
        updated_at: at,
    }
}

fn config(dashboard_url: Option<&str>) -> FeedbackMail {
    FeedbackMail {
        recipient: "maintainer@example.com".into(),
        from: "metadata-relay@example.com".into(),
        dashboard_url: dashboard_url.map(Into::into),
        smtp: None,
    }
}

#[test]
fn email_subject_and_body_match_notifier() {
    let s = model(
        "Playback froze\n  on   the second episode",
        Some(" user@example.com "),
    );
    let mail = new_submission_mail(&config(Some("https://relay.example.com//")), &s);
    assert_eq!(
        mail.subject,
        "[Mydia feedback] bug: Playback froze on the second episode"
    );
    assert_eq!(mail.to, "maintainer@example.com");
    assert_eq!(mail.from, "metadata-relay@example.com");
    assert_eq!(mail.reply_to.as_deref(), Some("user@example.com"));
    assert_eq!(
        mail.text_body,
        "New Mydia feedback received.\n\
         \n\
         Type: bug\n\
         Contact: user@example.com\n\
         Instance: -\n\
         Mydia version: 1.2.3\n\
         Source IP: 203.0.113.10\n\
         Submitted at: 2026-05-16T09:30:05Z\n\
         \n\
         Message:\n\
         Playback froze\n  on   the second episode\n\
         \n\
         \n\
         Dashboard: https://relay.example.com/feedback#feedback-6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f"
    );
}

#[test]
fn email_body_without_a_dashboard_url_ends_with_the_message() {
    let s = model("Hello\n\n", None);
    let mail = new_submission_mail(&config(None), &s);
    assert!(
        mail.text_body.ends_with("Message:\nHello"),
        "{:?}",
        mail.text_body
    );
    assert!(mail.text_body.contains("Contact: -\n"));
    assert_eq!(mail.reply_to, None);
    let blank = new_submission_mail(&config(Some("   ")), &s);
    assert_eq!(blank.text_body, mail.text_body);
}

#[test]
fn email_subject_is_the_first_80_graphemes_of_the_collapsed_message() {
    let s = model(&format!("  {}\t{}  ", "a".repeat(50), "é".repeat(60)), None);
    let mail = new_submission_mail(&config(None), &s);
    assert_eq!(
        mail.subject,
        format!(
            "[Mydia feedback] bug: {} {}",
            "a".repeat(50),
            "é".repeat(29)
        )
    );
}

#[test]
fn reply_to_needs_a_strict_address() {
    for (contact, expected) in [
        ("a@b.co", Some("a@b.co")),
        ("a@b", None),
        ("a b@c.de", None),
        ("a@b.c,d@e.fg", None),
        ("<a@b.cd>", None),
        ("a@b.cd\nBcc: x@y.zz", None),
        ("\"a\"@b.cd", None),
        ("", None),
    ] {
        let mail = new_submission_mail(&config(None), &model("m", Some(contact)));
        assert_eq!(mail.reply_to.as_deref(), expected, "{contact:?}");
    }
}

#[test]
fn a_mail_builds_into_a_message_with_its_reply_to() {
    let s = model("Hello", Some("user@example.com"));
    let mail = new_submission_mail(&config(None), &s);
    let formatted = String::from_utf8(mail.to_message().unwrap().formatted()).unwrap();
    assert!(
        formatted.contains("Reply-To: user@example.com"),
        "{formatted}"
    );
    assert!(
        formatted.contains("Subject: [Mydia feedback] bug: Hello"),
        "{formatted}"
    );
    let bad = Mail {
        to: "not an address".into(),
        ..mail
    };
    assert!(bad.to_message().is_err());
}

#[tokio::test]
async fn smtp_notifier_reports_a_connection_failure_after_its_retries() {
    let notifier = SmtpNotifier::new(SmtpConfig {
        host: "127.0.0.1".into(),
        port: 1,
        username: Some("user".into()),
        password: None,
    })
    .with_retry_delay(Duration::ZERO);
    let mail = new_submission_mail(&config(None), &model("Hello", None));
    assert!(notifier.deliver(mail).await.is_err());
}
