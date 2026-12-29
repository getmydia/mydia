//! `MetadataRelayWeb.LogsLive.Index` and `.Device`: the devices that shared
//! their logs, the reports sent with a code, and one device's sessions. The
//! lines themselves are at [`super::logs_raw`].

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse as _, Redirect, Response};
use chrono::{DateTime, Duration, Utc};

use super::{Section, Shell, When, error_page, render};
use crate::AppState;
use crate::db::entities::{player_log_devices, player_log_reports};
use crate::player_logs::PlayerLogs;

/// `URI.encode_query/1` of pairs in the order given: `URI.encode_www_form`
/// keeps `A-Za-z0-9-._~` and writes a space as `+`.
fn encode_query(pairs: &[(&str, &str)]) -> String {
    fn encode(out: &mut String, value: &str) {
        for byte in value.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    out.push(char::from(byte));
                }
                b' ' => out.push('+'),
                _ => {
                    let _ = write!(out, "%{byte:02X}");
                }
            }
        }
    }
    let mut out = String::new();
    for (i, (key, value)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        encode(&mut out, key);
        out.push('=');
        encode(&mut out, value);
    }
    out
}

fn from_ms(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// `format_ms/1`.
fn format_ms(ms: i64) -> String {
    from_ms(ms).format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

/// `iso/1`: `DateTime.to_iso8601/1` of a millisecond time.
fn iso(ms: i64) -> String {
    from_ms(ms).format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen: When,
    pub streaming: bool,
}

pub struct ReportRow {
    pub code: String,
    pub device: String,
    pub note: String,
    pub sent: When,
}

/// The devices that sent a stream batch in the last hour.
pub(super) async fn streaming_devices(
    logs: &PlayerLogs,
    now: DateTime<Utc>,
) -> Result<HashSet<String>, sea_orm::DbErr> {
    logs.active_device_ids(now - Duration::hours(1)).await
}

/// Reports with their device's name, or its id when it has none.
pub(super) fn report_rows(
    reports: &[player_log_reports::Model],
    devices: &[player_log_devices::Model],
    now: DateTime<Utc>,
) -> Vec<ReportRow> {
    let names: HashMap<&str, Option<&str>> = devices
        .iter()
        .map(|d| (d.device_id.as_str(), d.name.as_deref()))
        .collect();
    reports
        .iter()
        .map(|r| ReportRow {
            code: r.code.clone(),
            device: names
                .get(r.device_id.as_str())
                .copied()
                .flatten()
                .unwrap_or(&r.device_id)
                .to_owned(),
            note: r.note.clone().unwrap_or_default(),
            sent: When::new(now, r.inserted_at.get()),
        })
        .collect()
}

#[derive(Template)]
#[template(path = "logs.html")]
struct IndexPage {
    shell: Shell,
    devices: Vec<DeviceRow>,
    reports: Vec<ReportRow>,
}

/// `GET /logs`. `notice=no_device` is the flash the device page leaves when
/// it sends the caller back.
pub async fn index(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let notice = url::form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
        .filter(|(k, _)| k == "notice")
        .map(|(_, v)| v.into_owned())
        .last();
    let logs = PlayerLogs::from_state(&state);
    let now = state.clock.now();
    let loaded = async {
        let devices = logs.list_devices().await?;
        let active = streaming_devices(&logs, now).await?;
        let reports = logs.list_recent_reports(50).await?;
        Ok::<_, sea_orm::DbErr>((devices, active, reports))
    }
    .await;
    let (devices, active, reports) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => return failed(&error),
    };
    let reports = report_rows(&reports, &devices, now);
    let devices = devices
        .iter()
        .map(|d| DeviceRow {
            id: d.device_id.clone(),
            name: d
                .name
                .clone()
                .unwrap_or_else(|| "Unnamed device".to_owned()),
            platform: d.platform.clone().unwrap_or_default(),
            app_version: d.app_version.clone().unwrap_or_default(),
            last_seen: When::new(now, d.last_seen_at.get()),
            streaming: active.contains(&d.device_id),
        })
        .collect();
    render(
        StatusCode::OK,
        &IndexPage {
            shell: Shell::load(
                &state,
                Section::Logs,
                "Player logs",
                "Devices that share their logs, and reports sent with a code.",
            )
            .await
            .error(
                (notice.as_deref() == Some("no_device"))
                    .then(|| "No logs from that device.".to_owned()),
            ),
            devices,
            reports,
        },
    )
}

fn failed(error: &impl std::fmt::Display) -> Response {
    tracing::error!(%error, "logs dashboard failed");
    error_page(StatusCode::INTERNAL_SERVER_ERROR, true)
}

pub struct SessionRow {
    pub dom_id: String,
    pub sid: String,
    pub url: String,
    pub from: String,
    pub to: String,
    pub lines: i64,
}

#[derive(Template)]
#[template(path = "device.html")]
struct DevicePage {
    shell: Shell,
    last_hour_url: String,
    sessions: Vec<SessionRow>,
}

/// A device's system, app version and id, as far as it sent them.
fn device_facts(device: &player_log_devices::Model) -> String {
    let system = [&device.platform, &device.os_version]
        .into_iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let app = device.app_version.as_ref().map(|v| format!("app {v}"));
    [Some(system), app, Some(device.device_id.clone())]
        .into_iter()
        .flatten()
        .filter(|fact| !fact.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `GET /logs/devices/:device_id`. A device with no logs sends the caller
/// to `/logs` with the flash (`push_navigate`, a 302 on the first request).
pub async fn device(State(state): State<AppState>, Path(device_id): Path<String>) -> Response {
    let logs = PlayerLogs::from_state(&state);
    let device = match logs.get_device(&device_id).await {
        Ok(Some(device)) => device,
        Ok(None) => {
            let mut redirect = Redirect::to("/logs?notice=no_device").into_response();
            *redirect.status_mut() = StatusCode::FOUND;
            return redirect;
        }
        Err(error) => return failed(&error),
    };
    let sessions = match logs.device_sessions(&device.device_id, 500).await {
        Ok(sessions) => sessions,
        Err(error) => return failed(&error),
    };
    let sessions = sessions
        .iter()
        .map(|s| {
            let sid = s.sid.clone().unwrap_or_else(|| "none".to_owned());
            SessionRow {
                dom_id: format!("log-session-{sid}"),
                url: format!(
                    "/logs/raw?{}",
                    encode_query(&[
                        ("device", &device.device_id),
                        ("session", s.sid.as_deref().unwrap_or("")),
                        ("since", &iso(s.first_t)),
                        ("until", &iso(s.last_t)),
                    ])
                ),
                sid,
                from: format_ms(s.first_t),
                to: format_ms(s.last_t),
                lines: s.lines,
            }
        })
        .collect();
    render(
        StatusCode::OK,
        &DevicePage {
            shell: Shell::load(
                &state,
                Section::Logs,
                device
                    .name
                    .clone()
                    .unwrap_or_else(|| "Unnamed device".to_owned()),
                device_facts(&device),
            )
            .await
            .back("/logs", "All devices"),
            last_hour_url: format!(
                "/logs/raw?{}",
                encode_query(&[("device", &device.device_id), ("since", "1h")])
            ),
            sessions,
        },
    )
}
