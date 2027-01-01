//! rTorrent XML-RPC adapter (`Mydia.Downloads.Client.Rtorrent`).

use async_trait::async_trait;
use base64::Engine as _;
use mydia_net::{Method, RawRequest};
use serde_json::Value as JsonValue;

use super::helpers::{self, parse_timestamp_unix};
use super::torrent_hash;
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Rtorrent;

const FIELDS: &[&str] = &[
    "d.hash=",
    "d.name=",
    "d.state=",
    "d.is_active=",
    "d.complete=",
    "d.is_hash_checking=",
    "d.bytes_done=",
    "d.size_bytes=",
    "d.down.rate=",
    "d.up.rate=",
    "d.up.total=",
    "d.ratio=",
    "d.directory=",
    "d.base_path=",
    "d.timestamp.started=",
    "d.timestamp.finished=",
];

#[derive(Debug, Clone)]
enum XmlValue {
    String(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    Base64(String),
    Array(Vec<XmlValue>),
    Struct(Vec<(String, XmlValue)>),
    Nil,
}

fn rpc_url(config: &AdapterConfig) -> String {
    let path = config.setting_str("rpc_path").unwrap_or("/RPC2");
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    format!("{}{path}", config.base_url())
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn encode_param(value: &XmlValue) -> String {
    let inner = match value {
        XmlValue::String(s) => format!("<string>{}</string>", escape_xml(s)),
        XmlValue::Int(i) => format!("<i8>{i}</i8>"),
        XmlValue::Double(d) => format!("<double>{d}</double>"),
        XmlValue::Bool(b) => format!("<boolean>{}</boolean>", u8::from(*b)),
        XmlValue::Base64(s) => format!("<base64>{s}</base64>"),
        XmlValue::Array(items) => {
            let values: String = items
                .iter()
                .map(|item| match item {
                    XmlValue::String(s) => {
                        format!("<value><string>{}</string></value>", escape_xml(s))
                    }
                    XmlValue::Int(i) => format!("<value><i8>{i}</i8></value>"),
                    XmlValue::Base64(s) => format!("<value><base64>{s}</base64></value>"),
                    other => {
                        let encoded = encode_param(other);
                        let inner = encoded
                            .trim_start_matches("<param>")
                            .trim_end_matches("</param>")
                            .trim_start_matches("<value>")
                            .trim_end_matches("</value>");
                        format!("<value>{inner}</value>")
                    }
                })
                .collect();
            format!("<array><data>{values}</data></array>")
        }
        XmlValue::Struct(_) | XmlValue::Nil => "<nil/>".to_owned(),
    };
    format!("<param><value>{inner}</value></param>")
}

fn build_request(method: &str, params: &[XmlValue]) -> String {
    let params_xml: String = params.iter().map(encode_param).collect();
    format!(
        "<?xml version=\"1.0\"?><methodCall><methodName>{}</methodName><params>{params_xml}</params></methodCall>",
        escape_xml(method)
    )
}

fn find_tag(xml: &str, tag: &str, from: usize) -> Option<(usize, usize, usize)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml[from..].find(&open)? + from;
    let content_start = start + open.len();
    let mut depth = 1usize;
    let mut pos = content_start;
    loop {
        let next_open = xml[pos..].find(&open).map(|i| pos + i);
        let next_close = xml[pos..].find(&close).map(|i| pos + i);
        match (next_open, next_close) {
            (_, None) => return None,
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                pos = o + open.len();
            }
            (_, Some(c)) => {
                depth -= 1;
                if depth == 0 {
                    return Some((start, content_start, c));
                }
                pos = c + close.len();
            }
        }
    }
}

fn find_tag_range(xml: &str, tag: &str, from: usize) -> Option<(usize, usize)> {
    find_tag(xml, tag, from).map(|(start, _, end)| (start, end))
}

fn parse_value(xml: &str, from: usize) -> Result<(XmlValue, usize), String> {
    let (start, content_start, content_end) =
        find_tag(xml, "value", from).ok_or_else(|| "No value found in response".to_owned())?;
    let _ = start;
    let content = &xml[content_start..content_end];
    let trimmed_start = content
        .find(|c: char| !c.is_whitespace())
        .unwrap_or(content.len());
    let rest = &content[trimmed_start..];
    let end = content_end + "</value>".len();
    if rest.starts_with("<string>") {
        let (_, cs, ce) = find_tag(rest, "string", 0).ok_or("Malformed string value")?;
        return Ok((XmlValue::String(unescape_xml(&rest[cs..ce])), end));
    }
    if rest.starts_with("<i4>") || rest.starts_with("<int>") || rest.starts_with("<i8>") {
        let tag = if rest.starts_with("<i4>") {
            "i4"
        } else if rest.starts_with("<int>") {
            "int"
        } else {
            "i8"
        };
        let (_, cs, ce) = find_tag(rest, tag, 0).ok_or("Malformed integer value")?;
        let value = rest[cs..ce]
            .trim()
            .parse::<i64>()
            .map_err(|_| "Malformed integer value".to_owned())?;
        return Ok((XmlValue::Int(value), end));
    }
    if rest.starts_with("<double>") {
        let (_, cs, ce) = find_tag(rest, "double", 0).ok_or("Malformed double value")?;
        let value = rest[cs..ce]
            .trim()
            .parse::<f64>()
            .map_err(|_| "Malformed double value".to_owned())?;
        return Ok((XmlValue::Double(value), end));
    }
    if rest.starts_with("<boolean>") {
        let (_, cs, ce) = find_tag(rest, "boolean", 0).ok_or("Malformed boolean value")?;
        return Ok((XmlValue::Bool(rest[cs..ce].trim() == "1"), end));
    }
    if rest.starts_with("<base64>") {
        let (_, cs, ce) = find_tag(rest, "base64", 0).ok_or("Malformed base64 value")?;
        return Ok((XmlValue::Base64(rest[cs..ce].trim().to_owned()), end));
    }
    if rest.starts_with("<array>") {
        let (_, cs, ce) = find_tag(rest, "array", 0).ok_or("Malformed array value")?;
        let array = &rest[cs..ce];
        let (_, ds, de) = find_tag(array, "data", 0).ok_or("Malformed array data")?;
        let data = &array[ds..de];
        let mut items = Vec::new();
        let mut cursor = 0usize;
        while let Some((value_start, value_end)) = find_tag_range(data, "value", cursor) {
            let (value, consumed) = parse_value(data, value_start)?;
            items.push(value);
            cursor = value_end.max(consumed);
        }
        return Ok((XmlValue::Array(items), end));
    }
    if rest.starts_with("<struct>") {
        let (_, cs, ce) = find_tag(rest, "struct", 0).ok_or("Malformed struct value")?;
        let body = &rest[cs..ce];
        let mut members = Vec::new();
        let mut cursor = 0usize;
        while let Some((member_start, member_end)) = find_tag_range(body, "member", cursor) {
            let member = &body[member_start..member_end];
            let (_, ns, ne) = find_tag(member, "name", 0).ok_or("Malformed struct member")?;
            let name = unescape_xml(&member[ns..ne]);
            let (value, _) = parse_value(member, 0)?;
            members.push((name, value));
            cursor = member_end;
        }
        return Ok((XmlValue::Struct(members), end));
    }
    if rest.starts_with("<nil") {
        return Ok((XmlValue::Nil, end));
    }
    Ok((
        XmlValue::String(unescape_xml(rest.split('<').next().unwrap_or(""))),
        end,
    ))
}

fn parse_response(xml: &str) -> Result<XmlValue, ClientError> {
    if let Some((start, _, _)) = find_tag(xml, "fault", 0) {
        let fault = &xml[start..];
        let (value, _) = parse_value(fault, 0).map_err(|err| {
            ClientError::parse_error(format!("Failed to parse XML-RPC response: {err}"))
        })?;
        let mut string = None;
        if let XmlValue::Struct(members) = value {
            for (name, value) in members {
                match name.as_str() {
                    "faultCode" => {}
                    "faultString" => {
                        if let XmlValue::String(s) = value {
                            string = Some(s);
                        }
                    }
                    _ => {}
                }
            }
        }
        return Err(ClientError::api_error(format!(
            "XML-RPC fault: {}",
            string.unwrap_or_else(|| "unknown".to_owned())
        )));
    }
    let params = find_tag_range(xml, "params", 0)
        .ok_or_else(|| ClientError::parse_error("Failed to parse XML-RPC response: no params"))?;
    let body = &xml[params.0..params.1];
    let (value, _) = parse_value(body, 0).map_err(|err| {
        ClientError::parse_error(format!("Failed to parse XML-RPC response: {err}"))
    })?;
    Ok(value)
}

async fn xmlrpc_call(
    config: &AdapterConfig,
    method: &str,
    params: &[XmlValue],
) -> Result<XmlValue, ClientError> {
    let body = build_request(method, params);
    let mut request = RawRequest::method(Method::Post, rpc_url(config), http::TIMEOUT)
        .raw_body(body.into_bytes(), Some("text/xml"));
    if let Some(auth) = http::basic_auth(config.username.as_deref(), config.password.as_deref()) {
        request = request.header("authorization", auth);
    }
    let reply = http::send(request).await?;
    match reply.status {
        200 => {
            let text = String::from_utf8_lossy(&reply.body);
            parse_response(&text)
        }
        401 => Err(ClientError::authentication_failed(
            "Invalid username or password",
        )),
        403 => Err(ClientError::authentication_failed("Access forbidden")),
        _ => Err(http::status_error(&reply, "Unexpected response status")),
    }
}

fn parse_state(values: &std::collections::HashMap<String, XmlValue>) -> DownloadState {
    let int = |key: &str| -> i64 {
        match values.get(key) {
            Some(XmlValue::Int(n)) => *n,
            Some(XmlValue::String(s)) => s.parse().unwrap_or(0),
            _ => 0,
        }
    };
    let state = int("state");
    let active = int("is_active");
    let complete = int("complete");
    let checking = int("is_hash_checking");
    if checking == 1 {
        DownloadState::Checking
    } else if state == 1 && active == 1 && complete == 0 {
        DownloadState::Downloading
    } else if state == 1 && active == 1 && complete == 1 {
        DownloadState::Seeding
    } else if state == 0 && complete == 1 {
        DownloadState::Completed
    } else if state == 0 || active == 0 {
        // Stopped, or started and paused in the client (`d.pause`).
        DownloadState::Paused
    } else {
        DownloadState::Error
    }
}

fn parse_torrent(row: &XmlValue, fields: &[&str]) -> DownloadStatus {
    let mut values = std::collections::HashMap::new();
    if let XmlValue::Array(items) = row {
        for (field, value) in fields.iter().zip(items.iter()) {
            let key = field
                .trim_end_matches('=')
                .trim_start_matches("d.")
                .to_owned();
            values.insert(key, value.clone());
        }
    }
    let string = |key: &str| -> String {
        match values.get(key) {
            Some(XmlValue::String(s)) => s.clone(),
            Some(XmlValue::Int(i)) => i.to_string(),
            Some(XmlValue::Double(d)) => d.to_string(),
            _ => String::new(),
        }
    };
    let number = |key: &str| -> i64 {
        match values.get(key) {
            Some(XmlValue::Int(i)) => *i,
            Some(XmlValue::Double(d)) => *d as i64,
            Some(XmlValue::String(s)) => s.parse().unwrap_or(0),
            _ => 0,
        }
    };
    let size = number("size_bytes");
    let bytes_done = number("bytes_done");
    let rate = number("down.rate");
    let progress = if size > 0 {
        bytes_done as f64 / size as f64 * 100.0
    } else {
        0.0
    };
    let base_path = string("base_path");
    let ratio = match values.get("ratio") {
        Some(XmlValue::Int(r)) => *r as f64 / 1000.0,
        Some(XmlValue::Double(r)) => *r,
        Some(XmlValue::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    };
    let timestamp = |key: &str| -> Option<chrono::DateTime<chrono::Utc>> {
        let value = match values.get(key) {
            Some(XmlValue::Int(i)) => JsonValue::from(*i),
            Some(XmlValue::String(s)) => JsonValue::from(s.clone()),
            _ => return None,
        };
        parse_timestamp_unix(Some(&value))
    };
    let mut status = DownloadStatus::new(string("hash"), string("name"), parse_state(&values));
    status.progress = progress;
    status.download_speed = rate;
    status.upload_speed = number("up.rate");
    status.downloaded = bytes_done;
    status.uploaded = number("up.total");
    status.size = size;
    status.eta = if rate > 0 && size > bytes_done {
        Some((size - bytes_done) / rate)
    } else if rate > 0 {
        Some(0)
    } else {
        None
    };
    status.ratio = ratio;
    status.save_path = string("directory");
    status.files = (!base_path.is_empty()).then(|| vec![base_path]);
    status.added_at = timestamp("timestamp.started");
    status.completed_at = timestamp("timestamp.finished");
    status
}

fn view_for_filter(filter: Option<&str>) -> &'static str {
    match filter {
        Some("downloading") => "incomplete",
        Some("seeding") => "seeding",
        Some("completed") => "complete",
        Some("paused") => "stopped",
        Some("active") => "active",
        _ => "main",
    }
}

fn load_commands(opts: &AddOptions, config: &AdapterConfig) -> Vec<XmlValue> {
    let mut commands = Vec::new();
    if let Some(save_path) = &opts.save_path {
        commands.push(XmlValue::String(format!("d.directory.set={save_path}")));
    }
    if let Some(category) = opts.category.as_deref().filter(|v| !v.is_empty()) {
        commands.push(XmlValue::String(format!("d.custom1.set={category}")));
    }
    if opts.paused {
        commands.push(XmlValue::String("d.state.set=0".to_owned()));
    }
    if let Some(value) = helpers::resolve_priority(
        helpers::priority_atom_from_opts(opts),
        &config.priority_profile,
        None,
    ) {
        let text = match value {
            JsonValue::String(s) => s,
            other => other.to_string(),
        };
        commands.push(XmlValue::String(format!("d.priority.set={text}")));
    }
    commands
}

fn int_result(result: &XmlValue, context: &str) -> Result<(), ClientError> {
    match result {
        XmlValue::Int(0) => Ok(()),
        _ => Err(ClientError::api_error(context)),
    }
}

#[async_trait]
impl DownloadClient for Rtorrent {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let XmlValue::String(version) = xmlrpc_call(config, "system.client_version", &[]).await?
        else {
            return Err(ClientError::api_error("Unexpected response from rTorrent"));
        };
        let api_version = match xmlrpc_call(config, "system.library_version", &[]).await {
            Ok(XmlValue::String(value)) => value,
            _ => "unknown".to_owned(),
        };
        Ok(ClientInfo::new(version).with_api_version(api_version))
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        let hash =
            torrent_hash::extract_with_net(input.clone(), false, &config.indexer_net()?).await?;
        let mut params = vec![XmlValue::String(String::new())];
        let method = match input {
            TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
                params.push(XmlValue::String(magnet));
                "load.start"
            }
            TorrentInput::File(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                params.push(XmlValue::Base64(encoded));
                "load.raw_start"
            }
        };
        params.extend(load_commands(opts, config));
        let result = xmlrpc_call(config, method, &params).await?;
        int_result(&result, "Failed to add torrent to rTorrent")?;
        Ok(hash)
    }

    async fn default_save_path(
        &self,
        config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        // Commands other than `system.*` take a target first; none here.
        let target = [XmlValue::String(String::new())];
        Ok(
            match xmlrpc_call(config, "directory.default", &target).await? {
                XmlValue::String(folder) => Some(folder),
                _ => None,
            },
        )
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        // `d.multicall2` cannot select one torrent (an argument to a getter is
        // ignored), so the row is picked from the whole view by its hash,
        // which rTorrent writes in upper case.
        self.list_torrents(config, &ListOptions::default())
            .await?
            .into_iter()
            .find(|status| status.id.eq_ignore_ascii_case(client_id))
            .ok_or_else(|| ClientError::not_found("Torrent not found"))
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let mut params = vec![
            XmlValue::String(String::new()),
            XmlValue::String(view_for_filter(opts.filter.as_deref()).to_owned()),
        ];
        params.extend(FIELDS.iter().map(|f| XmlValue::String((*f).to_owned())));
        match xmlrpc_call(config, "d.multicall2", &params).await? {
            XmlValue::Array(rows) => {
                Ok(rows.iter().map(|row| parse_torrent(row, FIELDS)).collect())
            }
            _ => Err(ClientError::api_error("Unexpected response format")),
        }
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        _opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        match xmlrpc_call(config, "d.erase", &[XmlValue::String(client_id.to_owned())]).await {
            Ok(result) => int_result(&result, "Failed to remove torrent"),
            Err(ClientError::ApiError(message)) if message.contains("Could not find") => {
                Err(ClientError::not_found("Torrent not found"))
            }
            Err(error) => Err(error),
        }
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        let result =
            xmlrpc_call(config, "d.stop", &[XmlValue::String(client_id.to_owned())]).await?;
        int_result(&result, "Failed to pause torrent")
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        let result =
            xmlrpc_call(config, "d.start", &[XmlValue::String(client_id.to_owned())]).await?;
        int_result(&result, "Failed to resume torrent")
    }
}
