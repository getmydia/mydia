//! What someone with an account on a private tracker does, from the settings
//! page to the `.torrent`, with Prowlarr's engine chosen: the real component,
//! loaded from an operator's file, against three invented trackers.
//!
//! * Emberline is built like UNIT3D: an API key in a header, JSON, and links
//!   that carry a key.
//! * Vellum is built like Gazelle: a login form with a token, a session cookie,
//!   and links that carry a passkey.
//! * Harrowgate asks for a captcha and a 2FA code.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::TimeDelta;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_indexers::cardigann::prowlarr::EngineKind;
use mydia_indexers::download::{CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::indexer_search_events;
use mydia_indexers::error::IndexerError;
use mydia_indexers::login_flow::{IndexerLoginAnswers, IndexerLoginStatus};
use mydia_indexers::model::SearchResult;
use mydia_indexers::service::{IndexersService, SearchAllOptions};
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};

use crate::cardigann_engine::{Bench, artifact};
use crate::cardigann_guest::{guest_file, sha256_of};
use crate::common::{FakeServer, RequestRecord, alone, capture_logs, insert_definition};

type Answer = (u16, Vec<(String, String)>, Vec<u8>);

const API_KEY: &str = "emb-api-7f3c9d2e1a4b";
const RSS_KEY: &str = "emb-rss-5b8e2a9c40d1";
const USERNAME: &str = "lantern_keeper";
const PASSWORD: &str = "pw-quiet-harbor-91";
const TOKEN: &str = "vel-csrf-6a1f3e";
const AUTH_KEY: &str = "vel-auth-2d6f8b1e";
const PASSKEY: &str = "vel-pass-91c4e7aa03f2";
const CAPTCHA: &str = "K7QX";
const CODE: &str = "481516";
/// What sessions are called, followed by their number.
const SESSION: &str = "sid-5d1c";
const CAPTCHA_IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n and the rest";

/// The sessions a tracker handed out and still accepts.
#[derive(Clone, Default)]
struct Sessions(Arc<Mutex<(HashSet<String>, usize)>>);

impl Sessions {
    fn open(&self) -> String {
        let mut state = self.0.lock().unwrap();
        state.1 += 1;
        let id = format!("{SESSION}{}", state.1);
        state.0.insert(id.clone());
        id
    }

    /// Whether the cookie called `name` is one of them.
    fn know(&self, seen: &RequestRecord, name: &str) -> bool {
        let state = self.0.lock().unwrap();
        cookie(seen, name).is_some_and(|id| state.0.contains(id))
    }

    fn expire(&self) {
        self.0.lock().unwrap().0.clear();
    }
}

struct Tracker {
    server: FakeServer,
    sessions: Sessions,
}

impl Tracker {
    async fn start(answer: fn(&RequestRecord, &Sessions) -> Answer) -> Self {
        let sessions = Sessions::default();
        let known = sessions.clone();
        let handler = FakeServer::handler(move |seen| answer(seen, &known));
        let server = FakeServer::start(handler).await;
        Self { server, sessions }
    }

    /// The requests it got for that path.
    fn seen(&self, method: &str, path: &str) -> Vec<RequestRecord> {
        let requests = self.server.requests.lock().unwrap();
        let matching = requests
            .iter()
            .filter(|request| request.method == method && request.path == path);
        matching.cloned().collect()
    }

    fn count(&self, method: &str, path: &str) -> usize {
        self.seen(method, path).len()
    }

    fn total(&self) -> usize {
        self.server.requests.lock().unwrap().len()
    }
}

fn cookie<'a>(seen: &'a RequestRecord, name: &str) -> Option<&'a str> {
    let cookies = seen.headers.get("cookie")?;
    cookies
        .split("; ")
        .find_map(|cookie| cookie.strip_prefix(name)?.strip_prefix('='))
}

/// The fields of a posted form.
fn form(seen: &RequestRecord) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(seen.body.as_bytes())
        .into_owned()
        .collect()
}

fn page(body: &str) -> Answer {
    let html = ("content-type".to_owned(), "text/html".to_owned());
    (200, vec![html], format!("<html>{body}</html>").into_bytes())
}

fn redirect(to: &str) -> Answer {
    let to = ("location".to_owned(), to.to_owned());
    (302, vec![to], Vec::new())
}

fn with_cookie(mut answer: Answer, cookie: &str) -> Answer {
    let cookie = ("set-cookie".to_owned(), format!("{cookie}; path=/"));
    answer.1.push(cookie);
    answer
}

/// Its announce URL carries the member's passkey, as on a real tracker.
fn torrent() -> Vec<u8> {
    let announce = format!("http://announce.invalid/{PASSKEY}/announce");
    format!(
        "d8:announce{}:{announce}4:infod6:lengthi5e4:name5:a.mkv12:piece lengthi16384e\
         6:pieces20:AAAAAAAAAAAAAAAAAAAA7:privatei1eee",
        announce.len()
    )
    .into_bytes()
}

fn torrent_file() -> Answer {
    let kind = "application/x-bittorrent".to_owned();
    (200, vec![("content-type".to_owned(), kind)], torrent())
}

/// As the framework of these sites writes it, link included: the definitions
/// tell a refused key by that link.
fn to_login() -> Answer {
    let (status, headers, _) = redirect("/login");
    let body = "<html><body>Redirecting to <a href=\"/login\">/login</a>.</body></html>";
    (status, headers, body.into())
}

fn emberline(seen: &RequestRecord, _: &Sessions) -> Answer {
    let file = format!("/torrent/download/101.{RSS_KEY}");
    let path = seen.path.as_str();
    if path == file {
        return torrent_file();
    }
    let key = seen.headers.get("authorization");
    let member = key.is_some_and(|key| *key == format!("Bearer {API_KEY}"));
    let base = format!("http://{}", seen.headers["host"]);
    match path {
        "/api/torrents" | "/api/torrents/filter" if !member => to_login(),
        "/api/torrents" => FakeServer::json(200, &json!({"data": []})),
        "/api/torrents/filter" => FakeServer::json(
            200,
            &json!({"data": [{
                "type": "torrent",
                "id": "101",
                "attributes": {
                    "name": "Fictional.Harbor.Lights.2031.1080p.BluRay.x264-INVENTED",
                    "category_id": 1,
                    "size": 8_589_934_592_u64,
                    "seeders": 42,
                    "leechers": 3,
                    "times_completed": 120,
                    "created_at": "2025-10-01T12:00:00.000000Z",
                    "details_link": format!("{base}/torrents/101"),
                    "download_link": format!("{base}{file}"),
                }
            }]}),
        ),
        _ => FakeServer::text(404, ""),
    }
}

fn vellum(seen: &RequestRecord, sessions: &Sessions) -> Answer {
    let member = sessions.know(seen, "session");
    match (seen.method.as_str(), seen.path.as_str()) {
        ("GET", "/login.php") => with_cookie(vellum_login(""), "PHPSESSID=vel-landing"),
        ("POST", "/login.php") => {
            let form = form(seen);
            let field = |name: &str| form.get(name).map(String::as_str);
            if field("auth") == Some(TOKEN)
                && field("username") == Some(USERNAME)
                && field("password") == Some(PASSWORD)
            {
                let session = format!("session={}", sessions.open());
                with_cookie(redirect("index.php"), &session)
            } else {
                vellum_login("<span class=\"warning\">Wrong username or password.</span>")
            }
        }
        ("GET", "/index.php") if member => page("<a href=\"logout.php?auth=x\">Logout</a>"),
        // The passkey is not enough, or the grab would not show that the
        // session went with it.
        ("GET", "/torrents.php") if seen.query_value("action") == Some("download") => {
            if member
                && seen.query_value("id") == Some("201")
                && seen.query_value("authkey") == Some(AUTH_KEY)
                && seen.query_value("torrent_pass") == Some(PASSKEY)
            {
                torrent_file()
            } else {
                FakeServer::text(403, "bad passkey")
            }
        }
        ("GET", "/torrents.php") if member => page(&format!(
            "<body><a href=\"logout.php?auth=x\">Logout</a>\
             <table id=\"torrent_table\"><tbody>\
             <tr class=\"colhead\"><td>Name</td></tr>\
             <tr class=\"torrent\"><td class=\"cat\">1</td><td>\
             <a href=\"torrents.php?action=download&amp;id=201&amp;authkey={AUTH_KEY}\
             &amp;torrent_pass={PASSKEY}\">DL</a> \
             <a href=\"torrents.php?id=201&amp;torrentid=201\">\
             Fictional.Quiet.Orchard.2030.2160p.WEB-DL.DDP5.1-INVENTED</a>\
             <strong class=\"freeleech\">Freeleech!</strong></td>\
             <td class=\"size\">14.2 GB</td><td class=\"snatches\">57</td>\
             <td class=\"seeders\">31</td><td class=\"leechers\">2</td></tr>\
             </tbody></table></body>"
        )),
        _ => redirect("login.php"),
    }
}

/// The token is outside the form.
fn vellum_login(warning: &str) -> Answer {
    page(&format!(
        "<head><meta name=\"csrf-token\" content=\"{TOKEN}\"></head><body>\
         <form id=\"loginform\" method=\"post\" action=\"login.php\">{warning}\
         <input type=\"text\" name=\"username\"><input type=\"password\" name=\"password\">\
         <input type=\"checkbox\" name=\"keeplogged\" value=\"1\">\
         <input type=\"submit\" name=\"login\" value=\"Log in\"></form></body>"
    ))
}

fn harrowgate(seen: &RequestRecord, sessions: &Sessions) -> Answer {
    let member = sessions.know(seen, "c_secure_uid");
    match (seen.method.as_str(), seen.path.as_str()) {
        ("GET", "/login.php") => with_cookie(
            page(
                "<body><form id=\"login\" method=\"post\" action=\"login.php?unused=1\">\
                 <input type=\"hidden\" name=\"imagehash\" value=\"hash-9a8b\">\
                 <input type=\"text\" name=\"username\">\
                 <input type=\"password\" name=\"password\">\
                 <input type=\"text\" name=\"imagestring\">\
                 <input type=\"text\" name=\"two_step_code\">\
                 <img alt=\"CAPTCHA\" src=\"image.php?action=regimage&amp;imagehash=hash-9a8b\">\
                 </form></body>",
            ),
            "PHPSESSID=har-landing",
        ),
        ("GET", "/image.php") => {
            let kind = ("content-type".to_owned(), "image/png".to_owned());
            (200, vec![kind], CAPTCHA_IMAGE.to_vec())
        }
        ("POST", "/takelogin.php") => {
            let form = form(seen);
            let right = [
                ("imagestring", CAPTCHA),
                ("two_step_code", CODE),
                ("imagehash", "hash-9a8b"),
                ("username", USERNAME),
                ("password", PASSWORD),
            ]
            .iter()
            .all(|(name, value)| form.get(*name).is_some_and(|given| given == value));
            if right && cookie(seen, "PHPSESSID") == Some("har-landing") {
                let session = format!("c_secure_uid={}", sessions.open());
                with_cookie(redirect("index.php"), &session)
            } else {
                page(
                    "<table><tr><td class=\"embedded\">\
                     <h2 class=\"failed\">Login failed!</h2></td></tr></table>",
                )
            }
        }
        ("GET", "/index.php") if member => page("<a href=\"logout.php\">Logout</a>"),
        ("GET", "/torrents.php") if member => page(
            "<body><a href=\"logout.php\">Logout</a><table class=\"torrents\"><tbody>\
             <tr class=\"row\"><td class=\"cat\">402</td>\
             <td><a href=\"details.php?id=301&amp;hit=1\">\
             Fictional.Salt.Meadow.S02E04.1080p.WEB-DL-INVENTED</a></td>\
             <td><a href=\"download.php?id=301\">DL</a></td><td class=\"size\">2.1 GB</td>\
             <td class=\"seeders\">18</td><td class=\"leechers\">1</td></tr>\
             </tbody></table></body>",
        ),
        ("GET", "/download.php") if member => torrent_file(),
        _ => redirect("login.php"),
    }
}

/// A server on which someone chose Prowlarr's engine and added one tracker.
struct Journey {
    bench: Bench,
    service: IndexersService,
    tracker: Tracker,
    /// The library indexer, by id and by name.
    id: String,
    name: String,
    _data: tempfile::TempDir,
}

impl Journey {
    async fn start(
        backend: Backend,
        file: &Path,
        yaml: &str,
        answer: fn(&RequestRecord, &Sessions) -> Answer,
        settings: Value,
    ) -> Self {
        let data = tempfile::tempdir().unwrap();
        let vars = [
            ("CARDIGANN_ENGINE_PATH", file.to_str().unwrap()),
            ("MYDIA_DATA_DIR", data.path().to_str().unwrap()),
        ];
        let bench = Bench::new(backend, &vars).await;
        let bench = bench.with_artifact(artifact("http://127.0.0.1:9", sha256_of(file)));
        bench.engines.start();

        let tracker = Tracker::start(answer).await;
        let site = yaml
            .lines()
            .find_map(|line| line.trim().strip_prefix("- https://"))
            .unwrap();
        let link = format!("{}/", tracker.server.base);
        let yaml = yaml.replace(&format!("https://{site}"), &link);
        let model = insert_definition(&bench.env, &yaml, None, None).await;
        let service = bench.service();
        let journey = Self {
            bench,
            service,
            tracker,
            id: model.id.0.to_string(),
            name: model.name,
            _data: data,
        };
        journey.configure(settings).await;
        journey.choose(EngineKind::Prowlarr).await;
        journey
    }

    async fn configure(&self, settings: Value) {
        let configured = self.service.configure_definition(&self.id, settings);
        configured.await.unwrap();
    }

    /// Saves the setting, and waits until that engine is the active one.
    async fn choose(&self, engine: EngineKind) {
        self.bench.save(engine.as_str()).await;
        let engines = self.service.cardigann_engines();
        let switched = async {
            while engines.active() != engine {
                let transition = engines.snapshot().transition;
                let error = transition.and_then(|transition| transition.error);
                assert_eq!(error, None);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let switched = tokio::time::timeout(Duration::from_mins(1), switched);
        switched.await.unwrap();
    }

    /// Searches as the search page does, a while after whatever came before.
    /// The error is its type.
    async fn search(&self) -> Result<SearchResult, String> {
        self.bench.env.clock.advance(TimeDelta::minutes(2));
        let options = SearchAllOptions::default();
        let found = self.service.search_all("Fictional", &options).await;
        let mut found = found.unwrap();
        assert_eq!(found.indexers_searched, 1);
        if let Some(error) = found.indexer_errors.pop() {
            assert!(found.results.is_empty());
            return Err(error.error_type);
        }
        assert_eq!(found.results.len(), 1, "{:?}", found.results);
        Ok(found.results.remove(0))
    }

    async fn grab(&self, release: &SearchResult) -> CardigannDownloadResolution {
        assert_eq!(release.indexer, self.name);
        let url = &release.download_url;
        let grabbed = self.service.resolve_cardigann_download(&self.name, url);
        grabbed.await.unwrap()
    }

    /// [`Self::grab`], which has to get the tracker's file as it is.
    async fn grab_file(&self, release: &SearchResult) {
        let file = CardigannDownloadResolution::Resolved(ResolvedDownload::Torrent(torrent()));
        assert_eq!(self.grab(release).await, file);
    }

    async fn status(&self) -> String {
        let definition = self.service.get_definition(&self.id).await.unwrap();
        definition.health_status
    }

    /// The engine of every search so far, in no particular order.
    async fn engines_used(&self) -> Vec<String> {
        let events = indexer_search_events::Entity::find()
            .all(self.bench.env.db.db().conn())
            .await
            .unwrap();
        let mut used: Vec<_> = events
            .into_iter()
            .map(|event| event.engine.unwrap())
            .collect();
        used.sort_unstable();
        used
    }
}

/// Mydia's own lines. The database's are only written at debug level, and the
/// how-to says that they have download links in them.
fn assert_no_secrets(logs: &str) {
    let own: Vec<_> = logs
        .lines()
        .filter(|line| line.contains(" mydia_"))
        .collect();
    assert!(!own.is_empty());
    for line in own {
        for secret in [
            API_KEY, RSS_KEY, PASSWORD, TOKEN, AUTH_KEY, PASSKEY, CODE, SESSION,
        ] {
            assert!(!line.contains(secret), "{secret} in {line}");
        }
    }
}

fn account(password: &str) -> Value {
    json!({"username": USERNAME, "password": password})
}

#[tokio::test]
async fn an_api_key_searches_and_grabs() {
    let _alone = alone().await;
    let Some(file) = guest_file() else { return };
    let yaml = include_str!("fixtures/private_trackers/emberline-api.yml");
    for backend in backends() {
        let settings = json!({"apikey": "revoked"});
        let journey = Journey::start(backend, &file, yaml, emberline, settings).await;
        let ((), logs) = Box::pin(capture_logs(async {
            assert_eq!(journey.search().await.unwrap_err(), "authentication_failed");
            let tested = journey.service.test_cardigann_definition(&journey.id).await;
            let tested = tested.unwrap();
            assert!(!tested.success);
            assert_eq!(tested.message, "Login failed");
            assert_ne!(journey.status().await, "needs_login");

            journey.configure(json!({"apikey": API_KEY})).await;
            let release = journey.search().await.unwrap();
            assert_eq!(
                release.title,
                "Fictional.Harbor.Lights.2031.1080p.BluRay.x264-INVENTED"
            );
            assert_eq!(release.seeders, Some(42));
            assert_eq!(release.size, 8_589_934_592);
            journey.grab_file(&release).await;
        }))
        .await;
        assert_no_secrets(&logs);
        let searches = journey.tracker.seen("GET", "/api/torrents/filter");
        // Asked once with the right key, which needs no login.
        let right = format!("Bearer {API_KEY}");
        let searches: Vec<_> = searches
            .iter()
            .filter(|seen| seen.headers["authorization"] == right)
            .collect();
        assert_eq!(searches.len(), 1);
        assert_eq!(searches[0].query_value("name"), Some("Fictional"));
        assert_eq!(journey.engines_used().await, ["prowlarr", "prowlarr"]);
    }
}

#[tokio::test]
async fn a_form_login_is_reused_until_it_expires() {
    let _alone = alone().await;
    let Some(file) = guest_file() else { return };
    let yaml = include_str!("fixtures/private_trackers/vellum.yml");
    for backend in backends() {
        let journey = Journey::start(backend, &file, yaml, vellum, account("nope")).await;
        let tracker = &journey.tracker;
        let logins = || tracker.count("POST", "/login.php");
        let ((), logs) = capture_logs(async {
            assert_eq!(journey.search().await.unwrap_err(), "authentication_failed");
            journey.configure(account(PASSWORD)).await;
            let refused = logins();

            let release = journey.search().await.unwrap();
            assert_eq!(
                release.title,
                "Fictional.Quiet.Orchard.2030.2160p.WEB-DL.DDP5.1-INVENTED"
            );
            assert_eq!(logins(), refused + 1);
            journey.search().await.unwrap();
            assert_eq!(logins(), refused + 1);
            journey.grab_file(&release).await;
            assert_eq!(logins(), refused + 1);

            tracker.sessions.expire();
            journey.search().await.unwrap();
            assert_eq!(logins(), refused + 2);
        })
        .await;
        assert_no_secrets(&logs);

        let sent = form(tracker.seen("POST", "/login.php").last().unwrap());
        assert_eq!(sent["auth"], TOKEN);
        assert_eq!(sent["keeplogged"], "1");
        let grabs: Vec<_> = tracker
            .seen("GET", "/torrents.php")
            .into_iter()
            .filter(|seen| seen.query_value("action").is_some_and(|a| a == "download"))
            .collect();
        assert_eq!(grabs.len(), 1);
        assert_eq!(
            cookie(&grabs[0], "session"),
            Some(format!("{SESSION}1").as_str())
        );
        assert_eq!(journey.status().await, "unknown");
        assert_eq!(journey.engines_used().await, ["prowlarr"; 4]);
    }
}

#[tokio::test]
async fn a_captcha_and_a_code_wait_for_a_person() {
    let _alone = alone().await;
    let Some(file) = guest_file() else { return };
    let yaml = include_str!("fixtures/private_trackers/harrowgate.yml");
    for backend in backends() {
        let journey = Journey::start(backend, &file, yaml, harrowgate, account(PASSWORD)).await;
        let tracker = &journey.tracker;
        let logins = || tracker.count("POST", "/takelogin.php");
        let ((), logs) = Box::pin(capture_logs(async {
            assert_eq!(journey.search().await.unwrap_err(), "login_required");
            assert_eq!(journey.status().await, "needs_login");
            // Left alone from now on.
            let before = tracker.total();
            assert_eq!(journey.search().await.unwrap_err(), "login_required");
            assert_eq!(tracker.total(), before);
            assert_eq!(logins(), 0);

            // **Log in** on the Indexers page.
            let begun = journey.service.begin_definition_login(&journey.id).await;
            let begun = begun.unwrap();
            assert_eq!(begun.status, IndexerLoginStatus::NeedsInput);
            let asked = begun.challenge.unwrap();
            let mut fields = asked.fields;
            fields.sort_unstable();
            assert_eq!(fields, ["2facode", "captcha"]);
            let image = format!("data:image/png;base64,{}", STANDARD.encode(CAPTCHA_IMAGE));
            assert_eq!(asked.image, Some(image));
            let answers = IndexerLoginAnswers {
                challenge_id: asked.id,
                answers: BTreeMap::from([
                    ("captcha".to_owned(), CAPTCHA.to_owned()),
                    ("2facode".to_owned(), CODE.to_owned()),
                ]),
            };
            let service = &journey.service;
            let done = service.complete_definition_login(&journey.id, &answers);
            let done = done.await.unwrap();
            assert_eq!(done.status, IndexerLoginStatus::LoggedIn, "{done:?}");
            assert_ne!(journey.status().await, "needs_login");

            let release = journey.search().await.unwrap();
            assert_eq!(
                release.title,
                "Fictional.Salt.Meadow.S02E04.1080p.WEB-DL-INVENTED"
            );
            journey.grab_file(&release).await;
            assert_eq!(logins(), 1);
            let grabs = tracker.seen("GET", "/download.php");
            assert_eq!(grabs.len(), 1);
            assert_eq!(
                cookie(&grabs[0], "c_secure_uid"),
                Some(format!("{SESSION}1").as_str())
            );

            // The tracker ends the session, and only a person can renew it.
            tracker.sessions.expire();
            assert_eq!(journey.search().await.unwrap_err(), "login_required");
            assert_eq!(journey.status().await, "needs_login");
            let before = tracker.total();
            let CardigannDownloadResolution::Failed(IndexerError::LoginRequired(_)) =
                journey.grab(&release).await
            else {
                panic!("a grab cannot log in either");
            };
            assert_eq!(tracker.total(), before);
            assert_eq!(logins(), 1);
        }))
        .await;
        assert_no_secrets(&logs);
    }
}

/// Both engines read and write the one stored session.
#[tokio::test]
async fn switching_engines_keeps_the_login() {
    let _alone = alone().await;
    let Some(file) = guest_file() else { return };
    let yaml = include_str!("fixtures/private_trackers/vellum.yml");
    for backend in backends() {
        let journey = Journey::start(backend, &file, yaml, vellum, account(PASSWORD)).await;
        let on_prowlarr = journey.search().await.unwrap();
        journey.choose(EngineKind::Builtin).await;
        let on_builtin = journey.search().await.unwrap();
        journey.choose(EngineKind::Prowlarr).await;
        journey.search().await.unwrap();

        assert_eq!(on_builtin.title, on_prowlarr.title);
        assert_eq!(on_builtin.download_url, on_prowlarr.download_url);
        assert_eq!(journey.tracker.count("POST", "/login.php"), 1);
        assert_eq!(
            journey.engines_used().await,
            ["builtin", "prowlarr", "prowlarr"]
        );
    }
}
