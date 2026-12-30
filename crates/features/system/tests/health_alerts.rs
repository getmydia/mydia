//! Fatal health alerts: the evaluator's grace/clear windows and the watcher's
//! observations through the slice hooks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeDelta, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_events::vpn::VpnStatusChanged;
use mydia_events::{Audience, EventBus};
use mydia_http::services::ServicesBuilder;
use mydia_system::HealthAlerts;
use mydia_system::HealthAlertsChanged;
use mydia_system::health::Observation;
use mydia_system::hooks::{
    BuiltInHealthSource, BuiltInObservations, CertificateHealthSource, DownloadClientHealthSource,
    IndexerHealthSource, LibraryRootHealthSource, LibraryRootObservation, LibraryRootState,
    VpnHealthSource, VpnObservation, VpnObservations,
};

#[derive(Default)]
struct FakeSources {
    clients: Mutex<Vec<String>>,
    indexers: Mutex<Vec<String>>,
    roots: Mutex<Vec<LibraryRootObservation>>,
    fail_clients: Mutex<bool>,
    vpn: Mutex<VpnObservations>,
    built_in: Mutex<BuiltInObservations>,
    certificate: Mutex<Option<Observation>>,
}

#[async_trait]
impl CertificateHealthSource for FakeSources {
    async fn observation(&self) -> Result<Option<Observation>, String> {
        Ok(self.certificate.lock().unwrap().clone())
    }
}

#[async_trait]
impl BuiltInHealthSource for FakeSources {
    async fn observations(&self) -> Result<BuiltInObservations, String> {
        Ok(self.built_in.lock().unwrap().clone())
    }
}

#[async_trait]
impl VpnHealthSource for FakeSources {
    async fn observations(&self) -> Result<VpnObservations, String> {
        Ok(self.vpn.lock().unwrap().clone())
    }
}

#[async_trait]
impl DownloadClientHealthSource for FakeSources {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        if *self.fail_clients.lock().unwrap() {
            return Err("database asleep".to_owned());
        }
        Ok(self.clients.lock().unwrap().clone())
    }
}

#[async_trait]
impl IndexerHealthSource for FakeSources {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        Ok(self.indexers.lock().unwrap().clone())
    }
}

#[async_trait]
impl LibraryRootHealthSource for FakeSources {
    async fn failing_roots(&self) -> Result<Vec<LibraryRootObservation>, String> {
        Ok(self.roots.lock().unwrap().clone())
    }
}

fn setup() -> (Arc<FakeSources>, Arc<FixedClock>, Arc<HealthAlerts>) {
    let sources = Arc::new(FakeSources::default());
    let mut builder = ServicesBuilder::default();
    builder
        .insert::<dyn DownloadClientHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn IndexerHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn LibraryRootHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn VpnHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn BuiltInHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn CertificateHealthSource>(sources.clone())
        .unwrap();
    let services = builder.build();
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
    ));
    let alerts = Arc::new(HealthAlerts::new(clock.clone()));
    alerts.configure(services);
    (sources, clock, alerts)
}

#[tokio::test]
async fn alerts_raise_after_ten_minutes_and_clear_after_five() {
    let (sources, clock, alerts) = setup();
    *sources.clients.lock().unwrap() = vec!["unhealthy".to_owned(), "disabled".to_owned()];

    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(9));
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(1));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].key, "all_download_clients_down");
    assert_eq!(raised[0].title, "Every download client is unreachable");
    assert_eq!(raised[0].fix_path, "/admin/clients");
    assert_eq!(raised[0].detail, None);
    assert_eq!(
        raised[0].since,
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    );
    assert_eq!(alerts.current(), raised);

    // A disabled-only or empty list is not an outage.
    *sources.clients.lock().unwrap() = vec!["disabled".to_owned()];
    clock.advance(TimeDelta::minutes(1));
    assert_eq!(
        alerts.refresh().await.len(),
        1,
        "clear period still running"
    );
    clock.advance(TimeDelta::minutes(4));
    assert!(
        alerts.refresh().await.is_empty(),
        "five clear minutes drop it"
    );
}

#[tokio::test]
async fn indexers_and_missing_library_roots_observe_with_their_fix_paths() {
    let (sources, clock, alerts) = setup();
    *sources.indexers.lock().unwrap() = vec!["unhealthy".to_owned(), "unhealthy".to_owned()];
    *sources.roots.lock().unwrap() = vec![
        LibraryRootObservation {
            key: "lp-movies".to_owned(),
            path: "/srv/movies".to_owned(),
            state: LibraryRootState::Missing,
        },
        LibraryRootObservation {
            key: "lp-share".to_owned(),
            path: "/mnt/share".to_owned(),
            state: LibraryRootState::Timeout,
        },
    ];
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 3, "{raised:?}");
    let find = |key: &str| raised.iter().find(|alert| alert.key == key).unwrap();
    let indexers = find("all_indexers_down");
    assert_eq!(indexers.title, "Every indexer is failing");
    assert_eq!(indexers.fix_path, "/admin/indexers");
    let movies = find("library_root_missing:lp-movies");
    assert_eq!(movies.title, "A library folder is missing");
    assert_eq!(
        movies.detail.as_deref(),
        Some("/srv/movies does not exist or is not a folder.")
    );
    assert_eq!(movies.fix_path, "/admin/library-paths");
    let share = find("library_root_missing:lp-share");
    assert_eq!(
        share.detail.as_deref(),
        Some("/mnt/share is not responding. Its drive or network share may be hung.")
    );
}

#[tokio::test]
async fn a_missing_https_certificate_raises_and_clears() {
    let (sources, clock, alerts) = setup();
    *sources.certificate.lock().unwrap() = Some(Observation::new(
        "Mydia could not get its HTTPS certificate",
        Some("Timeout during connect".to_owned()),
        "/admin/status",
    ));
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0].key, "https_certificate");
    assert_eq!(raised[0].detail.as_deref(), Some("Timeout during connect"));
    *sources.certificate.lock().unwrap() = None;
    clock.advance(TimeDelta::minutes(5));
    assert!(alerts.refresh().await.is_empty());
}

#[tokio::test]
async fn a_failing_source_reads_as_clear_and_never_raises() {
    let (sources, clock, alerts) = setup();
    *sources.clients.lock().unwrap() = vec!["unhealthy".to_owned()];
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    assert_eq!(alerts.refresh().await.len(), 1);
    // The source starts raising: its conditions read as clear, so after the
    // clear period the alert drops rather than inventing a banner.
    *sources.fail_clients.lock().unwrap() = true;
    clock.advance(TimeDelta::minutes(5));
    assert!(alerts.refresh().await.is_empty());
}

#[tokio::test]
async fn scheduler_starts_and_stops_without_panicking() {
    let (_sources, _clock, alerts) = setup();
    alerts.spawn_scheduler();
    alerts.stop_scheduler();
    alerts.stop_scheduler();
}

fn vpn_observation(detail: &str, immediate: bool) -> VpnObservation {
    VpnObservation {
        title: "The built-in VPN is not working".to_owned(),
        detail: detail.to_owned(),
        fix_path: "/admin/settings#vpn-settings-row".to_owned(),
        immediate,
    }
}

#[tokio::test]
async fn vpn_observations_raise_after_the_grace_period_or_at_once_when_immediate() {
    let (sources, clock, alerts) = setup();
    sources.vpn.lock().unwrap().down = Some(vpn_observation("The VPN tunnel is down.", false));
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].key, "vpn_down");
    assert_eq!(raised[0].title, "The built-in VPN is not working");
    assert_eq!(raised[0].detail.as_deref(), Some("The VPN tunnel is down."));
    assert_eq!(raised[0].fix_path, "/admin/settings#vpn-settings-row");

    // A capability the container lacks raises on the first gather.
    let (sources, _clock, alerts) = setup();
    sources.vpn.lock().unwrap().down = Some(vpn_observation("needs NET_ADMIN", true));
    sources.vpn.lock().unwrap().config_moved = Some(VpnObservation {
        title: "VPN settings in the YAML file are ignored".to_owned(),
        detail: "moved".to_owned(),
        fix_path: "/admin/settings#vpn-settings-row".to_owned(),
        immediate: false,
    });
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0].key, "vpn_down");
}

#[tokio::test]
async fn a_changed_list_is_published_to_admins_and_an_unchanged_one_is_not() {
    let (sources, clock, alerts) = setup();
    let bus = EventBus::new(16);
    alerts.publish_on(bus.clone());
    let mut rx = bus.subscribe::<HealthAlertsChanged>();
    sources.vpn.lock().unwrap().down = Some(vpn_observation("needs NET_ADMIN", true));

    alerts.refresh().await;
    let event = rx.try_recv().expect("published on the first change");
    assert_eq!(event.alerts.len(), 1);
    assert_eq!(event.alerts[0].key, "vpn_down");
    assert_eq!(
        mydia_events::Event::audience(&event),
        Audience::MinRole(mydia_core::auth::Role::Admin)
    );
    assert_eq!(
        <HealthAlertsChanged as mydia_events::Event>::TOPIC,
        "system.health_alerts"
    );

    clock.advance(TimeDelta::minutes(1));
    alerts.refresh().await;
    assert!(rx.try_recv().is_err(), "same alerts, nothing published");

    *sources.vpn.lock().unwrap() = VpnObservations::default();
    clock.advance(TimeDelta::minutes(5));
    alerts.refresh().await;
    assert!(rx.try_recv().expect("cleared").alerts.is_empty());
}

#[tokio::test]
async fn a_vpn_status_change_reevaluates_alerts_at_once() {
    let (sources, clock, alerts) = setup();
    let bus = EventBus::new(16);
    alerts.publish_on(bus.clone());
    alerts.spawn_scheduler();
    let mut changed = bus.subscribe::<HealthAlertsChanged>();

    sources.vpn.lock().unwrap().down = Some(vpn_observation("The VPN tunnel is down.", false));
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));

    bus.publish(VpnStatusChanged);

    let event = tokio::time::timeout(std::time::Duration::from_secs(5), changed.recv())
        .await
        .expect("re-evaluated without waiting for the one-minute tick")
        .expect("published the new alert list");
    assert_eq!(event.alerts.len(), 1);
    assert_eq!(event.alerts[0].key, "vpn_down");
    assert_eq!(alerts.current(), event.alerts);
    alerts.stop_scheduler();
}

fn built_in_blocked(immediate: bool) -> Observation {
    Observation {
        immediate,
        ..Observation::new(
            "Downloads stopped: the built-in client is blocked",
            Some("The VPN tunnel is down.".to_owned()),
            "/admin/clients",
        )
    }
}

/// One cause, one banner: the built-in client's alert replaces the VPN's and
/// "every client is unreachable" when it is the only client.
#[tokio::test]
async fn a_blocked_built_in_client_silences_the_alerts_it_explains() {
    let (sources, clock, alerts) = setup();
    *sources.clients.lock().unwrap() = vec!["unhealthy".to_owned()];
    sources.vpn.lock().unwrap().down = Some(VpnObservation {
        title: "The built-in VPN is not working".to_owned(),
        detail: "The VPN tunnel is down.".to_owned(),
        fix_path: "/admin/settings#vpn-settings-row".to_owned(),
        immediate: false,
    });
    *sources.built_in.lock().unwrap() = BuiltInObservations {
        blocked: Some(built_in_blocked(false)),
        low_disk: Some(Observation::new(
            "Downloads paused: low disk space",
            None,
            "/admin/clients",
        )),
        blocked_by_vpn: true,
        only_client: true,
    };
    let keys = async || {
        let alerts = alerts.refresh().await;
        alerts
            .into_iter()
            .map(|alert| alert.key)
            .collect::<Vec<_>>()
    };
    assert!(keys().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    assert_eq!(keys().await, ["built_in_blocked", "built_in_low_disk"]);

    // With another client, or a cause of its own, each speaks for itself.
    {
        let mut built_in = sources.built_in.lock().unwrap();
        built_in.blocked_by_vpn = false;
        built_in.only_client = false;
    }
    assert_eq!(keys().await.len(), 2);
    clock.advance(TimeDelta::minutes(10));
    assert_eq!(
        keys().await,
        [
            "built_in_blocked",
            "built_in_low_disk",
            "all_download_clients_down",
            "vpn_down"
        ]
    );
}

#[tokio::test]
async fn a_built_in_status_change_re_gathers_at_once() {
    let (sources, _clock, alerts) = setup();
    let events = EventBus::new(16);
    alerts.publish_on(events.clone());
    alerts.spawn_scheduler();
    sources.built_in.lock().unwrap().blocked = Some(built_in_blocked(true));
    // Far sooner than the one-minute interval; repeated until the watcher
    // has subscribed.
    for _ in 0..500 {
        events.publish(mydia_events::built_in::BuiltInStatusChanged);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        if !alerts.current().is_empty() {
            break;
        }
    }
    assert_eq!(alerts.current().len(), 1);
    alerts.stop_scheduler();
}
