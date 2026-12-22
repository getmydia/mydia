//! Jellyfin HTTP adapter (`Mydia.MediaServer.Client.Jellyfin`), through the
//! shared never-proxied [`mydia_net::Client`].

use std::collections::BTreeMap;
use std::time::Duration;

use mydia_net::{Client, Method, NetError, RawReply, RawRequest};
use serde_json::Value;

use crate::config::ServerConfig;
use crate::error::ClientError;

/// Default request budget; Elixir's `Req` uses its 15 s receive timeout plus
/// connection setup, and a media server scan can take a moment to answer.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const TICKS_PER_SECOND: i64 = 10_000_000;

/// A Jellyfin account as `/Users` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinUser {
    pub id: String,
    pub name: Option<String>,
}

/// `UserData` of one item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JellyfinUserData {
    pub played: bool,
    pub playback_position_ticks: Option<i64>,
    pub last_played_date: Option<String>,
}

/// One item `/Items` returns (`Movie` or `Episode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JellyfinItem {
    pub id: String,
    /// `Movie`, `Episode`, ...
    pub item_type: Option<String>,
    pub provider_ids: BTreeMap<String, String>,
    pub parent_index_number: Option<i32>,
    pub index_number: Option<i32>,
    pub user_data: JellyfinUserData,
}

/// The Jellyfin adapter. Cheap to clone.
#[derive(Clone)]
pub struct Jellyfin {
    client: Client,
    timeout: Duration,
}

impl std::fmt::Debug for Jellyfin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jellyfin").finish_non_exhaustive()
    }
}

impl Default for Jellyfin {
    fn default() -> Self {
        Self::new(Client::direct())
    }
}

impl Jellyfin {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// The never-proxied client Elixir's `:direct` egress category uses.
    pub fn direct() -> Self {
        Self::new(Client::direct())
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `GET /System/Info`: any 200 is healthy.
    pub async fn test_connection(&self, config: &ServerConfig) -> Result<(), ClientError> {
        let url = endpoint(config, "/System/Info")?;
        let reply = self
            .send(request(
                Method::Get,
                url,
                Vec::new(),
                headers(config),
                None,
                self.timeout,
            ))
            .await
            .map_err(|err| ClientError::Unexpected(format!("Connection failed: {err}")))?;
        match reply.status {
            200 => Ok(()),
            401 | 403 => Err(ClientError::Auth(format!("HTTP {}", reply.status))),
            status => Err(ClientError::Unexpected(format!(
                "Connection failed: HTTP {status}"
            ))),
        }
    }

    /// `POST /Library/Refresh`: triggers a full library scan.
    pub async fn update_library(&self, config: &ServerConfig) -> Result<(), ClientError> {
        let url = endpoint(config, "/Library/Refresh")?;
        let reply = self
            .send(request(
                Method::Post,
                url,
                Vec::new(),
                headers(config),
                None,
                self.timeout,
            ))
            .await
            .map_err(|err| ClientError::Unexpected(format!("Scan failed: {err}")))?;
        match reply.status {
            200 | 204 => Ok(()),
            401 | 403 => Err(ClientError::Auth(format!("HTTP {}", reply.status))),
            status => Err(ClientError::Unexpected(format!(
                "Scan failed: HTTP {status}"
            ))),
        }
    }

    /// `GET /Users`: the server's user accounts.
    pub async fn list_users(
        &self,
        config: &ServerConfig,
    ) -> Result<Vec<JellyfinUser>, ClientError> {
        let body = self.get_json(config, "/Users", &[]).await?;
        let Value::Array(users) = body else {
            return Err(ClientError::Unexpected(
                "invalid response body: expected a user list".into(),
            ));
        };
        Ok(users
            .into_iter()
            .filter_map(|user| {
                let id = user.get("Id")?.as_str()?.to_owned();
                let name = user.get("Name").and_then(Value::as_str).map(str::to_owned);
                Some(JellyfinUser { id, name })
            })
            .collect())
    }

    /// `GET /Items`: paged movies and episodes (with `ProviderIds` and, for a
    /// user, `UserData`).
    pub async fn list_items(
        &self,
        config: &ServerConfig,
        user_id: Option<&str>,
        page_size: usize,
    ) -> Result<Vec<JellyfinItem>, ClientError> {
        let page_size = page_size.max(1);
        let mut out = Vec::new();
        let mut start_index = 0usize;
        loop {
            let mut query = vec![
                ("recursive".to_owned(), "true".to_owned()),
                ("includeItemTypes".to_owned(), "Movie,Episode".to_owned()),
                ("fields".to_owned(), "ProviderIds".to_owned()),
                ("startIndex".to_owned(), start_index.to_string()),
                ("limit".to_owned(), page_size.to_string()),
            ];
            if let Some(user_id) = user_id {
                query.push(("userId".to_owned(), user_id.to_owned()));
                query.push(("enableUserData".to_owned(), "true".to_owned()));
            }
            let body = self.get_json(config, "/Items", &query).await?;
            let Some(object) = body.as_object() else {
                return Err(ClientError::Unexpected(
                    "invalid response body: expected an item page".into(),
                ));
            };
            let items = match object.get("Items") {
                Some(Value::Array(items)) => items.as_slice(),
                None | Some(Value::Null) => &[],
                Some(_) => {
                    return Err(ClientError::Unexpected(
                        "invalid response body: Items is not a list".into(),
                    ));
                }
            };
            let total = object.get("TotalRecordCount").and_then(Value::as_i64);
            let page: Vec<JellyfinItem> = items.iter().filter_map(parse_item).collect();
            let page_len = items.len();
            out.extend(page);
            if page_len == 0 || page_len < page_size {
                break;
            }
            if let Some(total) = total
                && i64::try_from(out.len()).unwrap_or(i64::MAX) >= total
            {
                break;
            }
            start_index += page_len;
        }
        Ok(out)
    }

    /// Marks an item played for a user.
    pub async fn mark_played(
        &self,
        config: &ServerConfig,
        user_id: &str,
        item_id: &str,
    ) -> Result<(), ClientError> {
        self.played_request(Method::Post, config, user_id, item_id)
            .await
    }

    /// Marks an item unplayed for a user.
    pub async fn mark_unplayed(
        &self,
        config: &ServerConfig,
        user_id: &str,
        item_id: &str,
    ) -> Result<(), ClientError> {
        self.played_request(Method::Delete, config, user_id, item_id)
            .await
    }

    /// Writes a resume position in seconds. Servers without the `/UserData`
    /// endpoint (before Jellyfin 10.9) answer 404; that degrades to watched-
    /// only rather than failing the run.
    pub async fn set_position(
        &self,
        config: &ServerConfig,
        user_id: &str,
        item_id: &str,
        seconds: i32,
    ) -> Result<(), ClientError> {
        let url = endpoint(config, &format!("/UserItems/{item_id}/UserData"))?;
        let body = serde_json::json!({
            "PlaybackPositionTicks": i64::from(seconds) * TICKS_PER_SECOND,
        });
        let reply = self
            .send(request(
                Method::Post,
                url,
                vec![("userId".to_owned(), user_id.to_owned())],
                headers(config),
                Some(body),
                self.timeout,
            ))
            .await
            .map_err(classify_net)?;
        if reply.status == 404 || (200..300).contains(&reply.status) {
            return Ok(());
        }
        classify_status(&reply)
    }

    async fn played_request(
        &self,
        method: Method,
        config: &ServerConfig,
        user_id: &str,
        item_id: &str,
    ) -> Result<(), ClientError> {
        let current = endpoint(config, &format!("/UserPlayedItems/{item_id}"))?;
        let reply = self
            .send(request(
                method,
                current,
                vec![("userId".to_owned(), user_id.to_owned())],
                headers(config),
                None,
                self.timeout,
            ))
            .await
            .map_err(classify_net)?;
        if reply.status == 404 {
            let legacy = endpoint(config, &format!("/Users/{user_id}/PlayedItems/{item_id}"))?;
            let reply = self
                .send(request(
                    method,
                    legacy,
                    Vec::new(),
                    headers(config),
                    None,
                    self.timeout,
                ))
                .await
                .map_err(classify_net)?;
            return classify_played(&reply);
        }
        classify_played(&reply)
    }

    async fn get_json(
        &self,
        config: &ServerConfig,
        path: &str,
        query: &[(String, String)],
    ) -> Result<Value, ClientError> {
        let url = endpoint(config, path)?;
        let reply = self
            .send(request(
                Method::Get,
                url,
                query.to_vec(),
                headers(config),
                None,
                self.timeout,
            ))
            .await
            .map_err(classify_net)?;
        classify_status(&reply)?;
        reply
            .json()
            .ok_or_else(|| ClientError::Unexpected("invalid response body".into()))
    }

    async fn send(&self, request: RawRequest) -> Result<RawReply, NetError> {
        self.client.raw(request).await
    }
}

fn endpoint(config: &ServerConfig, path: &str) -> Result<String, ClientError> {
    let base = config
        .addressable_url()
        .ok_or_else(|| ClientError::Unexpected("missing server URL".into()))?;
    Ok(format!("{}{path}", base.trim_end_matches('/')))
}

fn headers(config: &ServerConfig) -> Vec<(String, String)> {
    let token = config.token.as_deref().unwrap_or("");
    vec![
        ("X-Emby-Token".to_owned(), token.to_owned()),
        (
            "Authorization".to_owned(),
            format!("MediaBrowser Token=\"{token}\""),
        ),
        ("Accept".to_owned(), "application/json".to_owned()),
    ]
}

fn request(
    method: Method,
    url: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    json: Option<Value>,
    timeout: Duration,
) -> RawRequest {
    RawRequest {
        method,
        url,
        query,
        headers,
        json,
        body: None,
        content_type: None,
        timeout,
        redirects: true,
        resolve: None,
        max_bytes: None,
    }
}

fn classify_net(err: NetError) -> ClientError {
    ClientError::from(err)
}

fn classify_status(reply: &RawReply) -> Result<(), ClientError> {
    match reply.status {
        200..300 => Ok(()),
        401 | 403 => Err(ClientError::Auth(format!("HTTP {}", reply.status))),
        status => Err(ClientError::Unexpected(format!("HTTP {status}"))),
    }
}

fn classify_played(reply: &RawReply) -> Result<(), ClientError> {
    classify_status(reply)
}

fn parse_item(item: &Value) -> Option<JellyfinItem> {
    let id = item.get("Id")?.as_str()?.to_owned();
    let item_type = item.get("Type").and_then(Value::as_str).map(str::to_owned);
    let provider_ids = item
        .get("ProviderIds")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    let parent_index_number = item
        .get("ParentIndexNumber")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let index_number = item
        .get("IndexNumber")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let user_data = item
        .get("UserData")
        .and_then(Value::as_object)
        .map(|ud| JellyfinUserData {
            played: ud.get("Played").and_then(Value::as_bool).unwrap_or(false),
            playback_position_ticks: ud.get("PlaybackPositionTicks").and_then(Value::as_i64),
            last_played_date: ud
                .get("LastPlayedDate")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
        .unwrap_or_default();
    Some(JellyfinItem {
        id,
        item_type,
        provider_ids,
        parent_index_number,
        index_number,
        user_data,
    })
}

/// Seconds from Jellyfin playback ticks (`div(ticks, 10_000_000)`), `None`
/// for zero or negative.
pub fn position_seconds(ticks: Option<i64>) -> Option<i32> {
    let ticks = ticks?;
    if ticks > 0 {
        i32::try_from(ticks / TICKS_PER_SECOND).ok()
    } else {
        None
    }
}
