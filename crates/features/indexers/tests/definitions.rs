//! Cardigann definition health writes (`Definitions::check_definition`).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_indexers::cardigann::session::SessionManager;
use mydia_indexers::definitions::Definitions;
use mydia_indexers::entities::cardigann_definitions;
use mydia_net::Client;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

const HEALTH_HTML: &str = r#"<html><body><table>
<tr class="row"><td class="title"><a href="/dl/1.torrent">The Matrix 1999 1080p</a></td></tr>
</table></body></html>"#;

fn definition_yaml(base: &str) -> String {
    format!(
        r#"---
id: fakehealth
name: FakeHealth
description: Health check test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  modes:
    search: [q]
search:
  paths:
    - path: search
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    title:
      selector: td.title
    download:
      selector: "td.title a"
      attribute: href
"#
    )
}

async fn insert_definition(
    env: &common::Env,
    base: &str,
    now: DateTime<Utc>,
) -> cardigann_definitions::Model {
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        indexer_id: Set("fakehealth".to_owned()),
        name: Set("FakeHealth".to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("public".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!({"default": format!("{base}/")}).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(definition_yaml(base)),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(None),
        last_synced_at: Set(Some(UtcSeconds::new(now))),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
        health_status: Set(Some("unknown".to_owned())),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(Some(2)),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(false)),
        active_link: Set(None),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(env.db.db().conn())
    .await
    .unwrap()
}

#[tokio::test]
async fn health_check_keeps_a_definition_parked_as_needs_login_during_the_probe() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let model = insert_definition(&env, &base, env.clock.now()).await;
        let park_now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        {
            let db = env.db.db().clone();
            let park_model = model.clone();
            tokio::spawn(async move {
                while let Ok((mut connection, _)) = listener.accept().await {
                    let db = db.clone();
                    let park_model = park_model.clone();
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        let mut buf = [0u8; 1024];
                        while !head.contains(&b'\n') {
                            let Ok(read) = connection.read(&mut buf).await else {
                                return;
                            };
                            if read == 0 {
                                return;
                            }
                            head.extend_from_slice(&buf[..read]);
                        }
                        let net = Client::direct();
                        let session = SessionManager::new(&db, &net, park_now);
                        let _ = session.park(&park_model).await;
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{HEALTH_HTML}",
                            HEALTH_HTML.len()
                        );
                        let _ = connection.write_all(response.as_bytes()).await;
                        let _ = connection.shutdown().await;
                    });
                }
            });
        }

        let definitions = Definitions::new(env.db.db().clone());
        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &model.id.0.to_string(),
                env.clock.now(),
            )
            .await
            .unwrap();
        assert_eq!(result.status, "healthy", "{backend:?}");

        let row = cardigann_definitions::Entity::find_by_id(model.id)
            .one(env.db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.health_status.as_deref(),
            Some("needs_login"),
            "{backend:?}"
        );
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(park_now)),
            "{backend:?}"
        );
        assert_eq!(row.consecutive_failures, Some(2), "{backend:?}");
        assert_eq!(row.last_successful_query_at, None, "{backend:?}");
    }
}
