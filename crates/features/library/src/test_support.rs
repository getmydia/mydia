//! Test helpers for this and other crates (feature `test-support`).
//!
//! [`FakeS3`] is an in-process, path-style S3 server on loopback holding one
//! bucket in memory: enough of the API for `object_store`'s `AmazonS3`
//! (HEAD, ranged GET, PUT with `If-None-Match: *` and `x-amz-copy-source`,
//! DELETE, `ListObjectsV2` with a delimiter, bulk delete). Signatures are not
//! checked. No test touches the network.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test support")]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use chrono::{DateTime, Utc};

use crate::storage::BackendConfig;

#[derive(Clone)]
struct Object {
    data: Bytes,
    modified: DateTime<Utc>,
}

#[derive(Default)]
struct Inner {
    objects: BTreeMap<String, Object>,
    /// Answer every request with this status (outage simulation).
    status_override: Option<u16>,
    /// The same, for requests of one object only: listings still answer.
    object_status_override: Option<u16>,
    /// `(method, key)` of each object request, in order.
    log: Vec<(String, String)>,
}

#[derive(Clone)]
struct Shared {
    bucket: String,
    inner: Arc<Mutex<Inner>>,
}

/// An S3 server on `127.0.0.1` holding one bucket; stops when dropped.
pub struct FakeS3 {
    shared: Shared,
    endpoint: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeS3 {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeS3 {
    /// Starts a server for `bucket` on a free loopback port.
    pub async fn start(bucket: &str) -> FakeS3 {
        let shared = Shared {
            bucket: bucket.to_owned(),
            inner: Arc::new(Mutex::new(Inner::default())),
        };
        let app = Router::new()
            .route("/{bucket}", any(bucket_route))
            .route("/{bucket}/", any(bucket_route))
            .route("/{bucket}/{*key}", any(object_route))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        FakeS3 {
            shared,
            endpoint: format!("http://{addr}"),
            task,
        }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn bucket(&self) -> &str {
        &self.shared.bucket
    }

    /// A path-style backend named `name` pointing at this server.
    pub fn backend(&self, name: &str) -> BackendConfig {
        BackendConfig {
            name: name.to_owned(),
            endpoint: Some(self.endpoint.clone()),
            region: "us-east-1".to_owned(),
            bucket: self.shared.bucket.clone(),
            access_key_id: "AKIDEXAMPLE".to_owned(),
            secret_access_key: "secret".to_owned(),
            path_style: true,
        }
    }

    /// Stores an object.
    pub fn put(&self, key: &str, data: impl Into<Bytes>) {
        self.shared.inner.lock().unwrap().objects.insert(
            key.to_owned(),
            Object {
                data: data.into(),
                modified: Utc::now(),
            },
        );
    }

    /// An object's bytes.
    pub fn get(&self, key: &str) -> Option<Bytes> {
        self.shared
            .inner
            .lock()
            .unwrap()
            .objects
            .get(key)
            .map(|o| o.data.clone())
    }

    /// Every key, sorted.
    pub fn keys(&self) -> Vec<String> {
        self.shared
            .inner
            .lock()
            .unwrap()
            .objects
            .keys()
            .cloned()
            .collect()
    }

    /// Answers every request with `status` (`None`: back to normal).
    pub fn set_status_override(&self, status: Option<u16>) {
        self.shared.inner.lock().unwrap().status_override = status;
    }

    /// Answers every request of a single object with `status`, while
    /// listings keep working (`None`: back to normal).
    pub fn set_object_status_override(&self, status: Option<u16>) {
        self.shared.inner.lock().unwrap().object_status_override = status;
    }

    /// `(method, key)` of each object request so far.
    pub fn log(&self) -> Vec<(String, String)> {
        self.shared.inner.lock().unwrap().log.clone()
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "application/xml")], body).into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    xml(
        status,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{code}</Code><Message>{code}</Message></Error>"
        ),
    )
}

fn override_status(shared: &Shared) -> Option<Response> {
    let status = shared.inner.lock().unwrap().status_override?;
    Some(overridden(status))
}

fn override_object_status(shared: &Shared) -> Option<Response> {
    let status = {
        let inner = shared.inner.lock().unwrap();
        inner.status_override.or(inner.object_status_override)?
    };
    Some(overridden(status))
}

fn overridden(status: u16) -> Response {
    error(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        "Override",
    )
}

fn etag(data: &[u8]) -> String {
    format!(
        "\"{:x}-{}\"",
        data.iter()
            .fold(0_u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(*b))),
        data.len()
    )
}

async fn bucket_route(
    State(shared): State<Shared>,
    Path(bucket): Path<String>,
    method: Method,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    if let Some(r) = override_status(&shared) {
        return r;
    }
    if bucket != shared.bucket {
        return error(StatusCode::NOT_FOUND, "NoSuchBucket");
    }
    if method == Method::POST && query.contains_key("delete") {
        return bulk_delete(&shared, &body);
    }
    if method == Method::GET || method == Method::HEAD {
        return list(&shared, &query);
    }
    error(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed")
}

fn list(shared: &Shared, query: &HashMap<String, String>) -> Response {
    let prefix = query.get("prefix").cloned().unwrap_or_default();
    let delimiter = query.get("delimiter").cloned().filter(|d| !d.is_empty());
    let inner = shared.inner.lock().unwrap();
    let mut contents = String::new();
    let mut prefixes = BTreeSet::new();
    let mut count = 0;
    for (key, obj) in inner.objects.range(prefix.clone()..) {
        if !key.starts_with(&prefix) {
            break;
        }
        if let Some(d) = &delimiter
            && let Some(pos) = key[prefix.len()..].find(d.as_str())
        {
            prefixes.insert(key[..prefix.len() + pos + d.len()].to_owned());
            continue;
        }
        count += 1;
        let _ = write!(
            contents,
            "<Contents><Key>{}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size><StorageClass>STANDARD</StorageClass></Contents>",
            xml_escape(key),
            obj.modified.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
            xml_escape(&etag(&obj.data)),
            obj.data.len()
        );
    }
    let mut common = String::new();
    for p in &prefixes {
        let _ = write!(
            common,
            "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
            xml_escape(p)
        );
    }
    xml(
        StatusCode::OK,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>{}</Name><Prefix>{}</Prefix><KeyCount>{}</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>false</IsTruncated>{contents}{common}</ListBucketResult>",
            xml_escape(&shared.bucket),
            xml_escape(&prefix),
            count + prefixes.len(),
        ),
    )
}

fn bulk_delete(shared: &Shared, body: &[u8]) -> Response {
    let text = String::from_utf8_lossy(body);
    let mut deleted = String::new();
    let mut inner = shared.inner.lock().unwrap();
    for part in text.split("<Key>").skip(1) {
        let Some((key, _)) = part.split_once("</Key>") else {
            continue;
        };
        let key = key
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        inner.log.push(("DELETE".to_owned(), key.clone()));
        inner.objects.remove(&key);
        let _ = write!(
            deleted,
            "<Deleted><Key>{}</Key></Deleted>",
            xml_escape(&key)
        );
    }
    xml(
        StatusCode::OK,
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><DeleteResult>{deleted}</DeleteResult>"),
    )
}

async fn object_route(
    State(shared): State<Shared>,
    Path((bucket, key)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Some(r) = override_object_status(&shared) {
        return r;
    }
    if bucket != shared.bucket {
        return error(StatusCode::NOT_FOUND, "NoSuchBucket");
    }
    shared
        .inner
        .lock()
        .unwrap()
        .log
        .push((method.to_string(), key.clone()));
    match method {
        Method::HEAD | Method::GET => get(&shared, &key, &method, &headers),
        Method::PUT => put(&shared, &key, &headers, body),
        Method::DELETE => {
            shared.inner.lock().unwrap().objects.remove(&key);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => error(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed"),
    }
}

fn get(shared: &Shared, key: &str, method: &Method, headers: &HeaderMap) -> Response {
    let Some(obj) = shared.inner.lock().unwrap().objects.get(key).cloned() else {
        if method == Method::HEAD {
            return StatusCode::NOT_FOUND.into_response();
        }
        return error(StatusCode::NOT_FOUND, "NoSuchKey");
    };
    let size = obj.data.len() as u64;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|v| mydia_media::range::parse(Some(v), size));
    let (status, start, end) = match range {
        None | Some(mydia_media::range::RangeSpec::Full) => {
            (StatusCode::OK, 0, size.saturating_sub(1))
        }
        Some(mydia_media::range::RangeSpec::Partial { start, end }) => {
            (StatusCode::PARTIAL_CONTENT, start, end)
        }
        Some(mydia_media::range::RangeSpec::Unsatisfiable) => {
            return error(StatusCode::RANGE_NOT_SATISFIABLE, "InvalidRange");
        }
    };
    let len = if size == 0 { 0 } else { end - start + 1 };
    let mut response = if method == Method::HEAD {
        Response::new(Body::empty())
    } else {
        let s = usize::try_from(start).unwrap();
        let e = usize::try_from(start + len).unwrap();
        Response::new(Body::from(obj.data.slice(s..e)))
    };
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(
        header::ETAG,
        HeaderValue::from_str(&etag(&obj.data)).unwrap(),
    );
    h.insert(
        header::LAST_MODIFIED,
        HeaderValue::from_str(&obj.modified.format("%a, %d %b %Y %H:%M:%S GMT").to_string())
            .unwrap(),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if status == StatusCode::PARTIAL_CONTENT {
        h.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).unwrap(),
        );
    }
    response
}

fn put(shared: &Shared, key: &str, headers: &HeaderMap, body: Bytes) -> Response {
    let mut inner = shared.inner.lock().unwrap();
    if let Some(source) = headers
        .get("x-amz-copy-source")
        .and_then(|v| v.to_str().ok())
    {
        let decoded = percent_decode(source.trim_start_matches('/'));
        let Some(from_key) = decoded.strip_prefix(&format!("{}/", shared.bucket)) else {
            return error(StatusCode::NOT_FOUND, "NoSuchBucket");
        };
        let Some(obj) = inner.objects.get(from_key).cloned() else {
            return error(StatusCode::NOT_FOUND, "NoSuchKey");
        };
        let tag = etag(&obj.data);
        inner.objects.insert(
            key.to_owned(),
            Object {
                data: obj.data,
                modified: Utc::now(),
            },
        );
        return xml(
            StatusCode::OK,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><CopyObjectResult><ETag>{}</ETag><LastModified>{}</LastModified></CopyObjectResult>",
                xml_escape(&tag),
                Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ")
            ),
        );
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .is_some_and(|v| v.as_bytes() == b"*")
        && inner.objects.contains_key(key)
    {
        return error(StatusCode::PRECONDITION_FAILED, "PreconditionFailed");
    }
    let tag = etag(&body);
    inner.objects.insert(
        key.to_owned(),
        Object {
            data: body,
            modified: Utc::now(),
        },
    );
    let mut response = StatusCode::OK.into_response();
    response
        .headers_mut()
        .insert(header::ETAG, HeaderValue::from_str(&tag).unwrap());
    response
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
