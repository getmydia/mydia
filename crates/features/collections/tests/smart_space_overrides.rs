//! `Mydia.SmartSpace.Rules` overrides (`Rules.put_override/2`,
//! `Override.changeset/2`): Elixir casts the attrs onto the existing row and
//! validates the resulting record, so a partial update keeps the stored
//! fields. Port of Elixir's `rules_test.exs` "overrides" cases on both
//! backends.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test; one port of Elixir's describe block"
)]

use crate::common;

use common::{Env, show};
use mydia_collections::CollectionsError;
use mydia_collections::smart_space::{OverrideAttrs, SmartSpace};
use mydia_db::Backend;
use mydia_db::harness::backends;
use uuid::Uuid;

fn attrs(mode: &str, unit: Option<&str>, grace_days: Option<i64>) -> OverrideAttrs {
    OverrideAttrs {
        mode: Some(mode.to_owned()),
        unit: unit.map(str::to_owned),
        grace_days,
    }
}

fn field_errors(err: CollectionsError) -> Vec<(String, String)> {
    match err {
        CollectionsError::Validation(errors) => errors,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

async fn run(backend: Backend) {
    let env = Env::new(backend).await;
    let svc = SmartSpace::from_state(&env.state);
    let dark = env.item(show("Dark")).await;
    let movie = env.item(common::movie("Arrival")).await;

    // "custom requires unit and grace_days": a new custom row has neither.
    let errors = field_errors(
        svc.put_override(dark, attrs("custom", None, None))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        errors,
        vec![
            ("unit".to_owned(), "can't be blank".to_owned()),
            ("grace_days".to_owned(), "can't be blank".to_owned()),
        ],
        "{backend:?}"
    );
    assert!(svc.get_override(dark).await.unwrap().is_none());

    let created = svc
        .put_override(dark, attrs("custom", Some("episode"), Some(1)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(created.mode, "custom");
    assert_eq!(created.unit.as_deref(), Some("episode"));
    assert_eq!(created.grace_days, Some(1));

    // A partial custom update on the already-custom row keeps the stored unit
    // and updates the grace, as `Override.changeset/2` on the existing row
    // does.
    let updated = svc
        .put_override(dark, attrs("custom", None, Some(14)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.mode, "custom", "{backend:?}");
    assert_eq!(updated.unit.as_deref(), Some("episode"), "{backend:?}");
    assert_eq!(updated.grace_days, Some(14), "{backend:?}");
    // Same row: put_override upserts.
    assert_eq!(svc.list_overrides().await.unwrap().len(), 1);

    // Only the unit sent: the grace is kept.
    let updated = svc
        .put_override(dark, attrs("custom", Some("season"), None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.mode, "custom", "{backend:?}");
    assert_eq!(updated.unit.as_deref(), Some("season"), "{backend:?}");
    assert_eq!(updated.grace_days, Some(14), "{backend:?}");

    // A blank unit casts to nil, so a custom rule still fails validation.
    let errors = field_errors(
        svc.put_override(dark, attrs("custom", Some(""), None))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        errors,
        vec![("unit".to_owned(), "can't be blank".to_owned())],
        "{backend:?}"
    );

    // "put updates the existing row and off needs no unit": switching off
    // keeps the stored unit and grace.
    let off = svc
        .put_override(dark, attrs("off", None, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(off.mode, "off", "{backend:?}");
    assert_eq!(off.unit.as_deref(), Some("season"), "{backend:?}");
    assert_eq!(off.grace_days, Some(14), "{backend:?}");
    assert_eq!(svc.list_overrides().await.unwrap().len(), 1);

    // "inherit deletes the row and is never stored".
    assert!(
        svc.put_override(dark, attrs("inherit", None, None))
            .await
            .unwrap()
            .is_none()
    );
    assert!(svc.get_override(dark).await.unwrap().is_none());
    assert!(
        svc.put_override(dark, attrs("inherit", None, None))
            .await
            .unwrap()
            .is_none()
    );

    // An unknown mode is rejected.
    let errors = field_errors(
        svc.put_override(dark, attrs("inheritish", None, None))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        errors,
        vec![("mode".to_owned(), "is invalid".to_owned())],
        "{backend:?}"
    );

    // A negative grace is rejected, and a bad unit too.
    let errors = field_errors(
        svc.put_override(dark, attrs("custom", Some("show"), Some(-1)))
            .await
            .unwrap_err(),
    );
    assert!(
        errors.contains(&("unit".to_owned(), "is invalid".to_owned())),
        "{errors:?}"
    );
    assert!(
        errors.contains(&(
            "grace_days".to_owned(),
            "must be greater than or equal to 0".to_owned()
        )),
        "{errors:?}"
    );

    // "rejects non-TV items": the TV show check runs only when the attrs are
    // otherwise valid.
    let errors = field_errors(
        svc.put_override(movie, attrs("off", None, None))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        errors,
        vec![("media_item_id".to_owned(), "must be a TV show".to_owned())],
        "{backend:?}"
    );
    assert!(svc.get_override(movie).await.unwrap().is_none());

    // Overrides are per show.
    let other = env.item(show("Other")).await;
    svc.put_override(dark, attrs("off", None, None))
        .await
        .unwrap();
    svc.put_override(other, attrs("custom", Some("season"), Some(2)))
        .await
        .unwrap();
    let overrides = svc.list_overrides().await.unwrap();
    assert_eq!(overrides.len(), 2, "{backend:?}");
    let dark_row = svc.get_override(dark).await.unwrap().unwrap();
    assert_eq!(dark_row.mode, "off");
    assert_eq!(dark_row.media_item_id, dark);
    let other_row = svc.get_override(other).await.unwrap().unwrap();
    assert_eq!(other_row.mode, "custom");
    assert_eq!(other_row.unit.as_deref(), Some("season"));
    assert_eq!(other_row.grace_days, Some(2));
    assert_eq!(other_row.media_item_id, other);
}

#[tokio::test]
async fn partial_custom_update_keeps_unit_and_updates_grace() {
    for backend in backends() {
        run(backend).await;
    }
}

/// The show page's override through the service with a show id that is not a
/// UUID of any row.
#[tokio::test]
async fn override_of_an_unknown_show_is_rejected() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let svc = SmartSpace::from_state(&env.state);
        let errors = field_errors(
            svc.put_override(Uuid::new_v4(), attrs("off", None, None))
                .await
                .unwrap_err(),
        );
        assert_eq!(
            errors,
            vec![("media_item_id".to_owned(), "must be a TV show".to_owned())],
            "{backend:?}"
        );
    }
}
