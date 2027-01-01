mod common;

use agent_auth_cli::{
    cli::{self, Environment},
    dashboard::{
        AuthMode, BoundDashboard, BoundHub, DashboardSettings, HubLink, HubOptions, ServeOptions,
        machines::{self, MachineEntry},
        runtime,
    },
    protocol::SCHEMA_VERSION,
    session::{client, store},
};
use cli_command_kit::Mode;
use common::write_executable;
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};

const GOOD_CODE: &str = "good-code#s123";

/// Offline Claude stand-in: `auth status` honours an optional delay file and logs each call.
fn write_fake_claude(dir: &Path) -> PathBuf {
    let path = dir.join("fake-claude");
    let script = r#"#!/usr/bin/env python3
import json, os, sys, time

home = os.environ["HOME"]
state = os.path.join(home, ".claude-auth.json")
args = sys.argv[1:]

if args[:2] == ["auth", "status"]:
    with open(os.path.join(home, "status-calls.log"), "a") as f:
        f.write("status\n")
    delay = os.path.join(home, "status-delay")
    if os.path.exists(delay):
        time.sleep(float(open(delay).read().strip()))
    fail = os.path.join(home, "status-fail")
    if os.path.exists(fail):
        sys.stderr.write(open(fail).read())
        sys.exit(1)
    if os.path.exists(state):
        sys.stdout.write(open(state).read())
    else:
        sys.stdout.write('{"loggedIn":false,"authMethod":"none"}')
    sys.exit(0)

if args[:2] == ["auth", "logout"]:
    open(os.path.join(home, "logout-ran"), "a").close()
    if os.path.exists(state):
        os.remove(state)
    sys.exit(0)

if args[:2] == ["auth", "login"]:
    sys.stdout.write("If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=s123\n")
    sys.stdout.write("Paste code here if prompted > ")
    sys.stdout.flush()
    code = sys.stdin.readline().strip()
    if code == "good-code#s123":
        with open(state, "w") as f:
            json.dump({"loggedIn": True, "authMethod": "claudeai", "email": "claude@example.com", "subscriptionType": "max"}, f)
        sys.exit(0)
    sys.stderr.write("Invalid authorization code.\n")
    sys.exit(1)

sys.exit(2)
"#;
    write_executable(&path, script.as_bytes());
    path
}

/// Offline Codex stand-in: answers `app-server --stdio` initialize and account/read requests.
fn write_fake_codex(path: &Path) {
    let script = r#"#!/usr/bin/env python3
import json, os, sys

if sys.argv[1:2] != ["app-server"]:
    sys.exit(2)

state_dir = os.environ.get("CODEX_HOME") or os.path.join(os.environ["HOME"], ".codex")
# Codex refuses to start when CODEX_HOME names a missing directory.
if "CODEX_HOME" in os.environ and not os.path.isdir(state_dir):
    sys.exit("CODEX_HOME does not exist")
auth_file = os.path.join(state_dir, "auth.json")

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method, req_id = msg.get("method"), msg.get("id")
    if method == "initialize":
        resp = {"id": req_id, "result": {"codexHome": state_dir, "platformFamily": "unix", "platformOs": "linux", "userAgent": "fake"}}
    elif method == "account/login/start":
        assert not os.path.exists(auth_file)
        os.makedirs(state_dir,exist_ok=True)
        json.dump({"type":"chatgpt","email":"local@example.test"},open(auth_file,"w"),separators=(",",":"))
        print(json.dumps({"id":req_id,"result":{"loginId":"local","verificationUrl":"https://example.test/device","userCode":"TEST-CODE"}}),flush=True)
        resp={"method":"account/login/completed","params":{"loginId":"local","success":True}}
    elif method == "account/read":
        account = json.load(open(auth_file)) if os.path.exists(auth_file) else None
        if account and account.get("auth_mode")=="chatgptAuthTokens":
            account={"type":"chatgpt","email":"sample@example.test"}
        resp = {"id": req_id, "result": {"account": account, "requiresOpenaiAuth": True}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;
    write_executable(path, script.as_bytes());
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    rt: PathBuf,
    home: PathBuf,
    claude: PathBuf,
}

/// A failed assertion skips a test's own cleanup, so stop any worker still registered in this
/// fixture's runtime directory before its temp directory goes away. Workers end their provider
/// children on SIGTERM.
impl Drop for Fixture {
    fn drop(&mut self) {
        let Ok(entries) = fs::read_dir(&self.rt) else {
            return;
        };
        for entry in entries.flatten() {
            let is_meta = entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".meta.json"));
            let pid = is_meta
                .then(|| fs::read_to_string(entry.path()).ok())
                .flatten()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|meta| meta["worker_pid"].as_i64())
                .and_then(|pid| libc::pid_t::try_from(pid).ok())
                .filter(|pid| *pid > 1);
            if let Some(pid) = pid {
                // Safety: signals only the worker this fixture's runtime directory registered.
                unsafe { libc::kill(pid, libc::SIGTERM) };
            }
        }
    }
}

impl Fixture {
    fn new() -> Self {
        // Short system-temp paths keep Unix socket paths under the platform limit.
        let tmp = tempfile::Builder::new()
            .prefix("aad-")
            .tempdir_in("/tmp")
            .unwrap();
        let root = tmp.path().to_path_buf();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let claude = write_fake_claude(&root);
        Self {
            rt: root.join("rt"),
            home,
            claude,
            root,
            _tmp: tmp,
        }
    }

    /// Provider overrides: fake Claude, and missing binaries for the others so no real CLI runs.
    fn provider_bins(&self) -> BTreeMap<String, PathBuf> {
        BTreeMap::from([
            ("claude".to_owned(), self.claude.clone()),
            ("codex".to_owned(), self.root.join("missing-codex")),
            ("remarkable".to_owned(), self.root.join("remarkable")),
            ("gh".to_owned(), self.root.join("gh")),
            ("twg".to_owned(), self.root.join("twg")),
            ("agy".to_owned(), self.root.join("missing-agy")),
        ])
    }

    fn env(&self, mode: Mode) -> Environment {
        Environment {
            mode,
            home: Some(self.home.clone()),
            runtime_dir: self.rt.clone(),
            worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
        }
    }

    fn status_calls(&self) -> usize {
        fs::read_to_string(self.home.join("status-calls.log"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    async fn start(&self, auth: AuthMode) -> Server {
        self.start_linked(auth, None).await
    }

    async fn start_linked(&self, auth: AuthMode, hub: Option<HubLink>) -> Server {
        self.start_selected(auth, hub, self.provider_bins().into_keys().collect())
            .await
    }

    async fn start_selected(
        &self,
        auth: AuthMode,
        hub: Option<HubLink>,
        providers: Vec<String>,
    ) -> Server {
        let bound = BoundDashboard::bind(ServeOptions {
            listen: "127.0.0.1:0".parse().unwrap(),
            public_url: Some("https://dash.example.test/".parse().unwrap()),
            token: None,
            hub,
            settings: DashboardSettings {
                auth,
                providers,
                runtime_dir: self.rt.clone(),
                worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
                provider_home: Some(self.home.clone()),
                provider_bins: self.provider_bins(),
                fold_home: Some(self.home.clone()),
            },
        })
        .await
        .unwrap();
        let base = format!("http://{}", bound.state().listen);
        let token = bound.state().token.clone();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(bound.run(async move {
            let _ = rx.await;
        }));
        Server {
            base,
            token,
            cookie: None,
            http: Client::new(),
            stop: Some(tx),
            handle,
        }
    }

    /// Cancel or release every worker left in the runtime directory and wait for their files to go.
    async fn reap_sessions(&self) {
        let Ok(entries) = fs::read_dir(&self.rt) else {
            return;
        };
        let ids: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".meta.json"))
                    .map(str::to_owned)
            })
            .collect();
        for id in ids {
            let _ = client::cancel_session(&self.rt, &id).await;
            wait_until(Duration::from_secs(10), || {
                !store::socket_path(&self.rt, &id).exists()
                    && !store::meta_path(&self.rt, &id).exists()
            })
            .await;
        }
    }
}

struct Server {
    base: String,
    token: Option<String>,
    cookie: Option<String>,
    http: Client,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    handle: JoinHandle<agent_auth_cli::Result<()>>,
}

impl Server {
    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let mut req = self.http.get(format!("{}{path}", self.base));
        if let Some(cookie) = &self.cookie {
            req = req.header(header::COOKIE, cookie);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.post_raw(path, body.to_string()).await
    }

    async fn post_raw(&self, path: &str, body: impl Into<reqwest::Body>) -> (StatusCode, Value) {
        let mut req = self
            .http
            .post(format!("{}{path}", self.base))
            .header(header::ORIGIN, &self.base)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(cookie) = &self.cookie {
            req = req.header(header::COOKIE, cookie);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    async fn sign_in(&mut self) {
        let token = self.token.clone().unwrap();
        let resp = self
            .http
            .post(format!("{}/api/access", self.base))
            .json(&json!({ "token": token }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Strict"));
        assert!(
            cookie.contains("Secure"),
            "https public URL marks the cookie Secure"
        );
        self.cookie = Some(cookie.split(';').next().unwrap().to_owned());
    }

    async fn card(&self, id: &str) -> Value {
        let (status, body) = self.get("/api/dashboard").await;
        assert_eq!(status, StatusCode::OK);
        body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["descriptor"]["id"] == id)
            .cloned()
            .unwrap()
    }

    async fn wait_card<F: Fn(&Value) -> bool>(&self, id: &str, pred: F) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let card = self.card(id).await;
            if pred(&card) {
                return card;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for card: {card}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Open the SSE stream and forward each `provider` event's card.
    async fn events(&self) -> (mpsc::UnboundedReceiver<Value>, JoinHandle<()>) {
        let mut resp = self
            .http
            .get(format!("{}/api/events", self.base))
            .header(header::COOKIE, self.cookie.clone().unwrap_or_default())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[header::CONTENT_TYPE].to_str().unwrap(),
            "text/event-stream"
        );
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let mut buf = String::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(end) = buf.find("\n\n") {
                    let frame: String = buf.drain(..end + 2).collect();
                    if frame.lines().any(|l| l == "event: provider") {
                        let data: String = frame
                            .lines()
                            .filter_map(|l| l.strip_prefix("data: "))
                            .collect();
                        let _ = tx.send(serde_json::from_str::<Value>(&data).unwrap());
                    }
                }
            }
        });
        (rx, task)
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(30), self.handle)
            .await
            .expect("dashboard stops")
            .unwrap()
            .unwrap();
    }
}

async fn next_event<F: Fn(&Value) -> bool>(
    rx: &mut mpsc::UnboundedReceiver<Value>,
    pred: F,
) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let card = rx.recv().await.expect("event stream open");
            if pred(&card) {
                return card;
            }
        }
    })
    .await
    .expect("expected SSE event")
}

async fn wait_until<F: Fn() -> bool>(limit: Duration, cond: F) {
    let deadline = tokio::time::Instant::now() + limit;
    while !cond() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(cond(), "condition not reached within {limit:?}");
}

fn idle_check(card: &Value) -> bool {
    card["check"]["state"] == "idle" && !card["check"]["checked_at"].is_null()
}

fn unavailable_card(card: &Value) -> bool {
    card["descriptor"]["available"] == false
        && card["check"]["state"] == "idle"
        && card["check"]["checked_at"].is_null()
        && card["check"]["report"].is_null()
}

#[tokio::test]
async fn access_token_exchange_guards_and_error_paths() {
    let fx = Fixture::new();
    let mut server = fx.start(AuthMode::Token).await;
    let state_file = runtime::state_path(&fx.rt);
    assert!(state_file.exists());

    let page = server
        .http
        .get(format!("{}/", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(
        page.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("connect-src 'self'")
    );
    assert!(
        page.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("img-src 'self' data:")
    );
    let html = page.text().await.unwrap();
    assert!(html.contains("agent-auth dashboard"));
    assert!(html.contains(r#"href="/favicon.svg""#));
    assert!(html.contains(r#"href="/favicon.ico""#));

    // Embedded favicons are served without the access cookie and match their advertised types.
    let svg = server
        .http
        .get(format!("{}/favicon.svg", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(svg.status(), StatusCode::OK);
    assert!(
        svg.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("image/svg+xml")
    );
    assert!(svg.text().await.unwrap().contains("<svg"));

    let ico = server
        .http
        .get(format!("{}/favicon.ico", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(ico.status(), StatusCode::OK);
    assert_eq!(ico.headers()[header::CONTENT_TYPE], "image/x-icon");
    let ico_bytes = ico.bytes().await.unwrap();
    assert!(ico_bytes.starts_with(&[0, 0, 1, 0]), "valid ICO header");

    // Every font the stylesheet references is embedded, served without the access cookie, and
    // allowed by the page's font-src.
    let css_resp = server
        .http
        .get(format!("{}/assets/app.css", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(css_resp.status(), StatusCode::OK);
    assert!(
        css_resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("text/css")
    );
    let css = css_resp.text().await.unwrap();
    let js_resp = server
        .http
        .get(format!("{}/assets/app.js", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert!(
        js_resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("application/javascript")
    );
    let fonts: Vec<&str> = css
        .split("url(/fonts/")
        .skip(1)
        .map(|rest| rest.split(')').next().unwrap().trim_matches('"'))
        .collect();
    assert_eq!(fonts.len(), 4, "{fonts:?}");
    for name in fonts {
        let resp = server
            .http
            .get(format!("{}/fonts/{name}", server.base))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{name}");
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "font/woff2");
        assert!(
            resp.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        assert!(resp.bytes().await.unwrap().starts_with(b"wOF2"), "{name}");
    }
    let license = server
        .http
        .get(format!("{}/fonts/LICENSE.txt", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(license.status(), StatusCode::OK);
    assert!(
        license
            .text()
            .await
            .unwrap()
            .contains("SIL Open Font License")
    );
    let missing = server
        .http
        .get(format!("{}/fonts/nope.woff2", server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    let (status, body) = server.get("/api/dashboard").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["schema_version"], SCHEMA_VERSION);
    assert_eq!(body["error"]["code"], "dashboard_unauthorized");
    let (status, _) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = server
        .post("/api/access", json!({ "token": "wrong" }))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "dashboard_unauthorized");

    let token = server.token.clone().unwrap();
    let plain = server
        .http
        .post(format!("{}/api/access", server.base))
        .header(header::CONTENT_TYPE, "text/plain")
        .body(format!("{{\"token\":\"{token}\"}}"))
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), StatusCode::FORBIDDEN);
    let body: Value = plain.json().await.unwrap();
    assert_eq!(body["error"]["code"], "dashboard_forbidden_origin");
    let cross = server
        .http
        .post(format!("{}/api/access", server.base))
        .header(header::ORIGIN, "http://evil.example.test")
        .json(&json!({ "token": token }))
        .send()
        .await
        .unwrap();
    assert_eq!(cross.status(), StatusCode::FORBIDDEN);
    let public_origin = server
        .http
        .post(format!("{}/api/access", server.base))
        .header(header::ORIGIN, "https://dash.example.test")
        .json(&json!({ "token": token }))
        .send()
        .await
        .unwrap();
    assert_eq!(public_origin.status(), StatusCode::NO_CONTENT);
    let (status, body) = server.post("/api/access", json!({ "nope": 1 })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid_input");

    server.sign_in().await;
    let (status, body) = server.get("/api/dashboard").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["schema_version"], SCHEMA_VERSION);
    assert_eq!(body["dashboard"]["auth"], "token");
    assert_eq!(body["dashboard"]["version"], env!("CARGO_PKG_VERSION"));
    let ids: Vec<&str> = body["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["descriptor"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["codex", "claude", "agy", "remarkable", "gh", "twg"]);

    let (status, body) = server.get("/api/unknown").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    // Missing provider binaries stay idle without bogus error reports or checked_at timestamps.
    server.wait_card("claude", idle_check).await;
    let codex = server.card("codex").await;
    assert!(unavailable_card(&codex), "{codex}");

    let (status, body) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["schema_version"], SCHEMA_VERSION);
    assert_eq!(body["providers"].as_array().unwrap().len(), 6);
    assert!(unavailable_card(&body["providers"][0]), "{body}");
    assert!(unavailable_card(&body["providers"][2]), "{body}");

    let (status, body) = server
        .post("/api/providers/antigravity/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["descriptor"]["id"], "agy");
    assert!(unavailable_card(&body), "{body}");
    let (status, body) = server.post("/api/providers/nope/check", json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "unsupported_provider");

    // Agy signs out like the others; this fixture's agy binary is missing, so the sign-out
    // finishes with an error on the card instead of being refused up front.
    for alias in ["agy", "antigravity"] {
        let (status, body) = server
            .post(&format!("/api/providers/{alias}/logout"), json!({}))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(body["descriptor"]["id"], "agy");
        assert_eq!(body["descriptor"]["supports_logout"], true);
        let card = server
            .wait_card("agy", |c| {
                c["logout"]["state"] == "idle" && !c["logout"]["error"].is_null()
            })
            .await;
        assert!(card["logout"]["error"]["code"].is_string());
    }

    let (status, body) = server
        .post("/api/providers/claude/login", json!({ "method": "smoke" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid_input");
    let (status, body) = server
        .post("/api/providers/claude/login", json!({ "method": "device" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "unsupported_method");
    let (status, body) = server
        .post("/api/providers/codex/login", json!({ "method": "auto" }))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "provider_not_found");

    for action in ["submit", "cancel", "dismiss"] {
        let (status, body) = server
            .post(
                &format!("/api/sessions/0123456789abcdef/{action}"),
                json!({ "input": "x" }),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
        assert_eq!(body["error"]["code"], "session_not_found");
    }
    let (status, body) = server
        .post("/api/sessions/0123456789abcdef/submit", json!({}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid_input");

    server.wait_card("claude", idle_check).await;
    server.stop().await;
    assert!(!state_file.exists());
    let leftovers: Vec<_> = fs::read_dir(&fx.rt)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".shims") || n.ends_with(".sock"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    fx.reap_sessions().await;
}

#[tokio::test]
async fn checks_coalesce_onto_the_one_in_flight() {
    let fx = Fixture::new();
    let mut server = fx.start(AuthMode::Token).await;
    server.sign_in().await;
    let first = server.wait_card("claude", idle_check).await;
    assert_eq!(first["check"]["report"]["status"], "unauthenticated");
    let before = fx.status_calls();

    fs::write(fx.home.join("status-delay"), "0.8").unwrap();
    let (status, a) = server.post("/api/providers/claude/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(a["check"]["state"], "checking");
    assert_eq!(
        a["check"]["report"], first["check"]["report"],
        "the last report stays visible while a new check runs"
    );
    let (_, b) = server.post("/api/providers/claude/check", json!({})).await;
    assert_eq!(b["check"]["state"], "checking");
    let (_, all) = server.post("/api/check", json!({})).await;
    assert_eq!(all["providers"][1]["check"]["state"], "checking");

    let done = server
        .wait_card("claude", |c| {
            c["check"]["state"] == "idle"
                && c["check"]["checked_at"] != first["check"]["checked_at"]
        })
        .await;
    assert_eq!(done["check"]["report"]["status"], "unauthenticated");
    assert_eq!(fx.status_calls(), before + 1);
    server.stop().await;
}

#[tokio::test]
async fn login_submit_cancel_dismiss_and_logout_stream_over_sse() {
    let fx = Fixture::new();
    let mut server = fx.start(AuthMode::Token).await;
    server.sign_in().await;
    let checked = server.wait_card("claude", idle_check).await;
    let (mut events, sse) = server.events().await;
    // A check that finished before the browser connected must still reach its card.
    let initial = next_event(&mut events, |c| c["descriptor"]["id"] == "claude").await;
    assert_eq!(initial, checked);

    let (status, snap) = server
        .post("/api/providers/claude/login", json!({ "method": "auto" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["status"], "awaiting_input");
    assert_eq!(snap["method"], "oauth");
    let sid = snap["session_id"].as_str().unwrap().to_owned();
    next_event(&mut events, |c| c["session"]["session_id"] == sid.as_str()).await;

    // Dashboard sessions are ordinary workers that the CLI lists.
    let mut listed = Vec::new();
    cli::execute(
        ["agent-auth", "session", "list", "--json"],
        &fx.env(Mode::Agent),
        &mut listed,
    )
    .await
    .unwrap();
    assert!(String::from_utf8(listed).unwrap().contains(&sid));

    let (status, body) = server
        .post("/api/providers/claude/login", json!({ "method": "oauth" }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "session_active");
    assert_eq!(body["session"]["session_id"], sid.as_str());
    let (status, body) = server
        .post(&format!("/api/sessions/{sid}/dismiss"), json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["session"]["session_id"], sid.as_str());

    let (status, rejected) = server
        .post(
            &format!("/api/sessions/{sid}/submit"),
            // An address from another sign-in (state mismatch) is rejected without ending it.
            json!({ "input": "http://localhost:54545/callback?code=abc&state=other" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rejected["status"], "awaiting_input");
    assert_eq!(rejected["error"]["code"], "invalid_input");

    let (status, accepted) = server
        .post(
            &format!("/api/sessions/{sid}/submit"),
            json!({ "input": GOOD_CODE }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        ["exchanging", "authenticated"].contains(&accepted["status"].as_str().unwrap()),
        "{accepted}"
    );
    let authed = next_event(&mut events, |c| c["session"]["status"] == "authenticated").await;
    assert_eq!(authed["session"]["account"]["email"], "claude@example.com");
    let checked = next_event(&mut events, |c| {
        c["descriptor"]["id"] == "claude" && c["check"]["report"]["status"] == "authenticated"
    })
    .await;
    assert_eq!(checked["session"]["status"], "authenticated");

    let (status, _) = server
        .post(&format!("/api/sessions/{sid}/dismiss"), json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(server.card("claude").await["session"].is_null());
    next_event(&mut events, |card| {
        card["descriptor"]["id"] == "claude" && card["session"].is_null()
    })
    .await;

    let (status, second) = server.post("/api/providers/claude/login", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let second_id = second["session_id"].as_str().unwrap().to_owned();
    let (status, cancelled) = server
        .post(&format!("/api/sessions/{second_id}/cancel"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cancelled["status"], "cancelled");
    let card = server.card("claude").await;
    assert_eq!(card["session"]["status"], "cancelled");

    let (status, rejected) = server
        .post_raw(
            "/api/providers/claude/logout",
            r#"{"account":"work","account":null}"#,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected["error"]["code"], "invalid_input");
    assert!(!fx.home.join("logout-ran").exists());
    assert!(fx.home.join(".claude-auth.json").exists());
    let (status, card) = server.post("/api/providers/claude/logout", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(card["logout"]["state"], "running");
    next_event(&mut events, |c| {
        c["descriptor"]["id"] == "claude" && c["logout"]["state"] == "idle"
    })
    .await;
    let after = next_event(&mut events, |c| {
        c["descriptor"]["id"] == "claude" && c["check"]["report"]["status"] == "unauthenticated"
    })
    .await;
    assert!(after["logout"]["error"].is_null());

    fx.reap_sessions().await;
    // Shutdown must end open event streams instead of waiting on them.
    server.stop().await;
    tokio::time::timeout(Duration::from_secs(5), sse)
        .await
        .expect("event stream closes on shutdown")
        .unwrap();
}

#[tokio::test]
async fn cancelling_targeted_github_login_restores_the_account_and_preserves_its_lease() {
    use sha2::{Digest, Sha256};

    let fx = Fixture::new();
    write_executable(
        &fx.root.join("gh"),
        r#"#!/bin/sh
case "$1 $2" in
  'auth status')
    active=$(/bin/cat "$HOME/active")
    if [ "$active" = 'new' ]; then
      printf '{"hosts":{"github.com":[{"login":"old","state":"success","active":false},{"login":"new","state":"success","active":true}]}}'
    elif [ -f "$HOME/expired" ]; then
      printf '{"hosts":{"github.com":[{"login":"old","state":"error","error":"HTTP 401","active":true},{"login":"new","state":"success","active":false}]}}'
    else
      printf '{"hosts":{"github.com":[{"login":"old","state":"success","active":true},{"login":"new","state":"success","active":false}]}}'
    fi ;;
  'auth switch') printf '%s' "$6" > "$HOME/active" ;;
  'auth token') printf 'fake-token-%s' "$6" ;;
  'auth login')
    until [ -f "$HOME/challenge-ready" ]; do /bin/sleep 0.05; done
    printf '%s\n' '! First copy your one-time code: ABCD-1234' >&2
    printf '%s\n' 'Open this URL to continue in your web browser: https://github.com/login/device' >&2
    exec /bin/sleep 30 ;;
  *) exit 1 ;;
esac
"#,
    );
    fs::write(fx.home.join("active"), "old").unwrap();
    let lease = fx.home.join(".config/agent-auth/leases/gh.json");
    fs::create_dir_all(lease.parent().unwrap()).unwrap();
    let digest: [u8; 32] = Sha256::digest(b"fake-token-old").into();
    fs::write(
        &lease,
        json!({"group": "example", "host": "github.com", "digest": digest}).to_string(),
    )
    .unwrap();
    let server = fx
        .start_selected(AuthMode::None, None, vec!["gh".into()])
        .await;
    let active_login =
        |card: &Value, login: &str| card["check"]["report"]["account"]["login"] == login;
    server
        .wait_card("gh", |card| active_login(card, "old"))
        .await;

    let env = fx.env(Mode::Agent);
    let binary = fx.root.join("gh");
    let launch = async {
        let mut out = Vec::new();
        cli::execute(
            [
                "agent-auth",
                "provider",
                "login",
                "gh",
                "--json",
                "--account",
                "new",
                "--provider-bin",
                binary.to_str().unwrap(),
                "--home",
                fx.home.to_str().unwrap(),
            ],
            &env,
            &mut out,
        )
        .await
        .unwrap();
        serde_json::from_slice::<Value>(&out).unwrap()
    };
    let check_startup = async {
        wait_until(Duration::from_secs(5), || {
            fs::read_to_string(fx.home.join("active")).is_ok_and(|login| login == "new")
        })
        .await;
        let (status, body) = server.post("/api/providers/gh/check", json!({})).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let starting = server
            .wait_card("gh", |card| active_login(card, "new"))
            .await;
        fs::write(fx.home.join("challenge-ready"), "").unwrap();
        starting
    };
    let (started, starting): (Value, _) = tokio::join!(launch, check_startup);
    let id = started["session_id"].as_str().unwrap();
    assert!(starting["session"].is_null(), "{starting}");
    assert_eq!(starting["fleet_managed"], false);

    let (status, body) = server.post("/api/providers/gh/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let checked = server
        .wait_card("gh", |card| {
            active_login(card, "new") && card["check"]["state"] == "idle"
        })
        .await;
    assert_eq!(checked["fleet_managed"], false);
    assert!(lease.exists());

    let (status, cancelled) = server
        .post(&format!("/api/sessions/{id}/cancel"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["status"], "cancelled");
    let restored = server
        .wait_card("gh", |card| active_login(card, "old"))
        .await;
    assert_eq!(restored["fleet_managed"], true);
    assert!(lease.exists());

    fs::write(fx.home.join("expired"), "").unwrap();
    let (status, body) = server.post("/api/providers/gh/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let rejected = server
        .wait_card("gh", |card| card["check"]["report"]["status"] == "error")
        .await;
    assert_eq!(
        rejected["check"]["report"]["error"]["reason"],
        "credentials_rejected"
    );
    assert_eq!(rejected["check"]["report"]["accounts"][1]["id"], "new");
    let (status, switched) = server
        .post(
            "/api/providers/gh/switch",
            json!({"account":"new", "include_checked_at":true}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(switched["account"]["login"], "new");
    let checked_at = switched["checked_at"].as_str().unwrap();
    let switched = server
        .wait_card("gh", |card| active_login(card, "new"))
        .await;
    assert_eq!(switched["check"]["checked_at"], checked_at);
    assert_eq!(switched["fleet_managed"], false);
    assert!(lease.exists());
    fs::remove_file(fx.home.join("expired")).unwrap();
    let (status, switched) = server
        .post("/api/providers/gh/switch", json!({"account":"old"}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(switched.get("checked_at").is_none());
    let restored = server
        .wait_card("gh", |card| active_login(card, "old"))
        .await;
    assert_eq!(restored["fleet_managed"], true);
    fx.reap_sessions().await;
    server.stop().await;
}

#[tokio::test]
async fn cli_started_sessions_show_on_the_dashboard() {
    let fx = Fixture::new();
    let mut server = fx.start(AuthMode::Token).await;
    server.sign_in().await;

    let mut out = Vec::new();
    cli::execute(
        [
            "agent-auth",
            "provider",
            "login",
            "claude",
            "--json",
            "--provider-bin",
            fx.claude.to_str().unwrap(),
            "--home",
            fx.home.to_str().unwrap(),
        ],
        &fx.env(Mode::Agent),
        &mut out,
    )
    .await
    .unwrap();
    let sid = serde_json::from_slice::<Value>(&out).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    server
        .wait_card("claude", |c| c["session"]["session_id"] == sid.as_str())
        .await;

    let (status, body) = server.post("/api/providers/claude/login", json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["session"]["session_id"], sid.as_str());

    cli::execute(
        ["agent-auth", "session", "cancel", &sid],
        &fx.env(Mode::Agent),
        &mut Vec::new(),
    )
    .await
    .unwrap();
    server
        .wait_card("claude", |c| c["session"]["status"] == "cancelled")
        .await;
    let (status, _) = server
        .post(&format!("/api/sessions/{sid}/dismiss"), json!({}))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A worker that dies without reporting a terminal state drops off its card.
    let mut out = Vec::new();
    cli::execute(
        [
            "agent-auth",
            "provider",
            "login",
            "claude",
            "--json",
            "--provider-bin",
            fx.claude.to_str().unwrap(),
            "--home",
            fx.home.to_str().unwrap(),
        ],
        &fx.env(Mode::Agent),
        &mut out,
    )
    .await
    .unwrap();
    let doomed = serde_json::from_slice::<Value>(&out).unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    server
        .wait_card("claude", |c| c["session"]["session_id"] == doomed.as_str())
        .await;
    let pid = store::read_meta(&fx.rt, &doomed).unwrap().worker_pid;
    // Safety: killing the session worker this test started.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    server.wait_card("claude", |c| c["session"].is_null()).await;
    fx.reap_sessions().await;
    server.stop().await;
}

#[tokio::test]
async fn auth_none_allows_every_request_on_loopback() {
    let fx = Fixture::new();
    let server = fx.start(AuthMode::None).await;
    assert!(server.token.is_none());
    let (status, _) = server.post("/api/access", json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = server.get("/api/dashboard").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["dashboard"]["auth"], "none");

    let err = BoundDashboard::bind(ServeOptions {
        listen: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        token: None,
        hub: None,
        settings: DashboardSettings {
            auth: AuthMode::Token,
            providers: vec![],
            runtime_dir: fx.rt.clone(),
            worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
            provider_home: None,
            provider_bins: BTreeMap::new(),
            fold_home: None,
        },
    })
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "dashboard_already_running");
    assert_eq!(err.exit_code(), 1);
    server.stop().await;
}

/// Two TLS backends in one build make the connection to an `https://` hub panic.
#[test]
fn serve_starts_a_tls_handshake_with_an_https_hub() {
    use std::io::Read;
    let fx = Fixture::new();
    let hub = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}", hub.local_addr().unwrap());
    let token = fx.root.join("hub-token");
    fs::write(&token, MACHINE_TOKEN).unwrap();
    let (mut child, _) = spawn_serve(
        &fx,
        &["--hub", &url, "--hub-token-file", token.to_str().unwrap()],
    );
    let (mut socket, _) = hub.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut first = [0];
    let read = socket.read(&mut first);
    let _ = child.kill();
    let _ = child.wait();
    const TLS_HANDSHAKE_RECORD: u8 = 0x16;
    assert_eq!(
        read.unwrap(),
        1,
        "the dashboard hung up before the handshake"
    );
    assert_eq!(first[0], TLS_HANDSHAKE_RECORD);
}

fn spawn_serve(fx: &Fixture, extra: &[&str]) -> (Child, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-auth"))
        .env_remove("ISSUE_TRACKER_ACCOUNT")
        .env_remove("ISSUE_TRACKER_AGENT_ACCOUNT")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("VERCEL_TOKEN")
        .env_remove("DOCKER_CONFIG")
        .env_remove("AMP_API_KEY")
        .env_remove("AIRLIFT_API_URL")
        .env_remove("AIRLIFT_CONFIG")
        .env_remove("AIRLIFT_ORG")
        .env_remove("AIRLIFT_PROFILE")
        .env_remove("AIRLIFT_TOKEN")
        .env_remove("GOOGLE_WORKSPACE_CLI_TOKEN")
        .env_remove("GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE")
        .env_remove("CLOUDSDK_AUTH_ACCESS_TOKEN")
        .env_remove("CLOUDSDK_AUTH_ACCESS_TOKEN_FILE")
        .env_remove("CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE")
        .env_remove("TWG_TOKEN")
        .env_remove("TWG_OAUTH_ACCESS_TOKEN")
        .env("TWG_SITE", "example.atlassian.net")
        .env("TWG_PROFILE", "work")
        .env("XDG_CONFIG_HOME", &fx.home)
        .args([
            "--runtime-dir",
            fx.rt.to_str().unwrap(),
            "dashboard",
            "serve",
        ])
        .args([
            "--listen",
            "127.0.0.1:0",
            "--home",
            fx.home.to_str().unwrap(),
        ])
        .args(["--provider-bin", &format!("claude={}", fx.claude.display())])
        .args([
            "--provider-bin",
            &format!("codex={}", fx.root.join("x").display()),
        ])
        .args([
            "--provider-bin",
            &format!("antigravity={}", fx.root.join("y").display()),
        ])
        .args([
            "--provider-bin",
            &format!("remarkable={}", fx.root.join("remarkable").display()),
        ])
        .args([
            "--provider-bin",
            &format!("gh={}", fx.root.join("gh").display()),
        ])
        .args([
            "--provider-bin",
            &format!("twg={}", fx.root.join("twg").display()),
        ])
        .args(
            [
                "issue-tracker",
                "gws",
                "gcloud",
                "docker",
                "npm",
                "vercel",
                "amp",
                "fly",
                "aws",
                "airlift",
                "android-fleet",
            ]
            .into_iter()
            .flat_map(|name| {
                [
                    "--provider-bin".to_string(),
                    format!("{name}={}", fx.root.join(name).display()),
                ]
            }),
        )
        .args(extra)
        .arg("--json")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    (child, serde_json::from_str(&line).unwrap())
}

fn run_cli(fx: &Fixture, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_agent-auth"))
        .env("XDG_CONFIG_HOME", &fx.home)
        .args(["--runtime-dir", fx.rt.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

fn terminate(child: &mut Child) -> std::process::ExitStatus {
    // Safety: signalling the dashboard child this test spawned.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    child.wait().unwrap()
}

#[tokio::test]
async fn dashboard_discovery_is_local_and_hosted_machines_require_selection() {
    let fx = Fixture::new();
    let default = fx.home.join("agent-auth/config.toml");
    let explicit = fx.root.join("selected.toml");
    fs::create_dir_all(default.parent().unwrap()).unwrap();
    let read_ids = |extra: &[&str]| {
        let (mut child, started) = spawn_serve(&fx, &[&["--auth", "none"][..], extra].concat());
        async move {
            let response =
                reqwest::get(format!("{}api/dashboard", started["url"].as_str().unwrap())).await;
            assert!(terminate(&mut child).success());
            let body = response.unwrap().json::<Value>().await.unwrap();
            body["providers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["descriptor"]["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(
        read_ids(&[]).await,
        [
            "codex",
            "claude",
            "agy",
            "remarkable",
            "gh",
            "issue-tracker",
            "opencode",
            "twg",
            "gws",
            "gcloud",
            "docker",
            "npm",
            "vercel",
            "amp",
            "fly",
            "aws",
            "airlift",
            "android-fleet"
        ]
    );
    let token = fx.root.join("connector");
    fs::write(&token, MACHINE_TOKEN).unwrap();
    let hosted = [
        "--hub",
        "http://127.0.0.1:1",
        "--hub-token-file",
        token.to_str().unwrap(),
    ];
    let before = fx.status_calls();
    assert!(read_ids(&hosted).await.is_empty());
    assert_eq!(fx.status_calls(), before);
    fs::write(&default, "[dashboard]\nproviders = ['*']").unwrap();
    assert_eq!(read_ids(&hosted).await.len(), 18);
    fs::write(
        &default,
        "[dashboard]\nproviders = ['gh', 'antigravity', 'agy']",
    )
    .unwrap();
    assert_eq!(read_ids(&[]).await, ["agy", "gh"]);
    assert_eq!(read_ids(&hosted).await, ["agy", "gh"]);
    let args = ["--config", explicit.to_str().unwrap()];
    fs::write(&explicit, "[dashboard]\nproviders = ['remarkable']").unwrap();
    assert_eq!(read_ids(&args).await, ["remarkable"]);
    let before_empty = fx.status_calls();
    fs::write(&explicit, "[dashboard]\nproviders = []").unwrap();
    assert!(read_ids(&args).await.is_empty());
    assert_eq!(fx.status_calls(), before_empty);
    fs::write(&explicit, "[dashboard]\nproviders = ['claude']").unwrap();
    assert_eq!(read_ids(&args).await, ["claude"]);
    assert_eq!(fx.status_calls(), before_empty + 1);

    fs::remove_file(&explicit).unwrap();
    for input in [
        None,
        Some("[dashboard]\nproviders = 'SECRET'"),
        Some("wrong = 1"),
        Some("dashboard.providers = ['unknown']"),
        Some("dashboard.providers = ['*', 'unknown']"),
    ] {
        if let Some(text) = input {
            fs::write(&explicit, text).unwrap();
        }
        let rejected = run_cli(&fx, &["dashboard", "serve", "--json", "--config", args[1]]);
        assert_eq!(rejected.status.code(), Some(1));
        assert!(!String::from_utf8_lossy(&rejected.stderr).contains("SECRET"));
        assert!(!runtime::state_path(&fx.rt).exists());
    }
}

#[test]
fn serve_status_and_url_commands_manage_one_instance() {
    let fx = Fixture::new();

    let stopped = run_cli(&fx, &["dashboard", "status", "--json"]);
    assert!(stopped.status.success());
    let body: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(body["status"], "stopped");
    let missing = run_cli(&fx, &["dashboard", "url", "--json"]);
    assert_eq!(missing.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(err["error"]["code"], "dashboard_not_running");

    let token_file = fx.root.join("token");
    let (mut child, started) = spawn_serve(&fx, &["--token-file", token_file.to_str().unwrap()]);
    let token = fs::read_to_string(&token_file).unwrap().trim().to_owned();
    assert_eq!(started["status"], "running");
    assert_eq!(started["auth"], "token");
    let listen = started["listen"].as_str().unwrap().to_owned();
    assert_eq!(
        started["url"],
        format!("http://{listen}/#token={token}").as_str()
    );

    let status = run_cli(&fx, &["dashboard", "status", "--json"]);
    let body: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(body["status"], "running");
    assert_eq!(body["pid"], child.id());
    assert!(!String::from_utf8_lossy(&status.stdout).contains(&token));
    for mode in ["0", "1"] {
        let out = Command::new(env!("CARGO_BIN_EXE_agent-auth"))
            .env("AGENT", mode)
            .args([
                "--runtime-dir",
                fx.rt.to_str().unwrap(),
                "dashboard",
                "status",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(&listen) && !text.contains(&token), "{text}");
    }
    let url = run_cli(&fx, &["dashboard", "url"]);
    assert!(String::from_utf8(url.stdout).unwrap().contains(&token));

    let second = run_cli(
        &fx,
        &["dashboard", "serve", "--listen", "127.0.0.1:0", "--json"],
    );
    assert_eq!(second.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&second.stderr).unwrap();
    assert_eq!(err["error"]["code"], "dashboard_already_running");

    assert!(terminate(&mut child).success());
    assert!(!runtime::state_path(&fx.rt).exists());
    let after = run_cli(&fx, &["dashboard", "status", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&after.stdout).unwrap()["status"],
        "stopped"
    );

    // The token file survives restarts; --auth none prints a token-free link.
    let (mut child, started) = spawn_serve(&fx, &["--token-file", token_file.to_str().unwrap()]);
    assert!(started["url"].as_str().unwrap().ends_with(&token));
    assert!(terminate(&mut child).success());
    let (mut child, started) = spawn_serve(
        &fx,
        &["--auth", "none", "--public-url", "http://localhost:9/"],
    );
    assert_eq!(started["url"], "http://localhost:9/");
    let url = run_cli(&fx, &["dashboard", "url", "--json"]);
    let body: Value = serde_json::from_slice(&url.stdout).unwrap();
    assert!(!body["url"].as_str().unwrap().contains("token="));
    assert!(terminate(&mut child).success());

    for bad in ["ftp://host/", "not a url"] {
        let rejected = run_cli(&fx, &["dashboard", "serve", "--public-url", bad]);
        assert_eq!(rejected.status.code(), Some(2), "{bad}");
    }
    let refused = run_cli(
        &fx,
        &[
            "dashboard",
            "serve",
            "--auth",
            "none",
            "--listen",
            "0.0.0.0:0",
        ],
    );
    assert_eq!(refused.status.code(), Some(2));
    assert!(!runtime::state_path(&fx.rt).exists());
    let bad_bin = run_cli(
        &fx,
        &["dashboard", "serve", "--provider-bin", "nope=/bin/true"],
    );
    assert_eq!(bad_bin.status.code(), Some(1));

    // A state file left by a dead process is reaped.
    fs::write(
        runtime::state_path(&fx.rt),
        r#"{"schema_version":1,"pid":999999999,"listen":"127.0.0.1:1","public_url":null,"auth":"token","started_at":"2026-01-01T00:00:00Z","token":"t"}"#,
    )
    .unwrap();
    let reaped = run_cli(&fx, &["dashboard", "status", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&reaped.stdout).unwrap()["status"],
        "stopped"
    );
    assert!(!runtime::state_path(&fx.rt).exists());
}

#[tokio::test]
async fn status_and_url_render_in_every_mode() {
    let fx = Fixture::new();
    store::ensure_runtime_dir(&fx.rt).unwrap();
    runtime::write_state(
        &fx.rt,
        &runtime::DashboardStateFile {
            schema_version: SCHEMA_VERSION,
            pid: std::process::id(),
            listen: "127.0.0.1:7878".into(),
            public_url: Some("https://dash.example.test".into()),
            auth: AuthMode::Token,
            started_at: "2026-01-01T00:00:00Z".into(),
            token: Some("secret-token".into()),
            hub_url: None,
        },
    )
    .unwrap();
    for mode in [Mode::Human, Mode::Agent] {
        for json in [false, true] {
            let mut args = vec!["agent-auth", "dashboard", "status"];
            if json {
                args.push("--json");
            }
            let mut out = Vec::new();
            cli::execute(args, &fx.env(mode), &mut out).await.unwrap();
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains("https://dash.example.test"), "{text}");
            assert!(!text.contains("secret-token"));

            let mut args = vec!["agent-auth", "dashboard", "url"];
            if json {
                args.push("--json");
            }
            let mut out = Vec::new();
            cli::execute(args, &fx.env(mode), &mut out).await.unwrap();
            assert!(
                String::from_utf8(out)
                    .unwrap()
                    .contains("https://dash.example.test/#token=secret-token")
            );
        }
    }
    fs::remove_file(runtime::state_path(&fx.rt)).unwrap();
    let mut out = Vec::new();
    cli::execute(
        ["agent-auth", "dashboard", "status"],
        &fx.env(Mode::Agent),
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "status:stopped\n");
}

// ---------- hub ----------

const MACHINE_TOKEN: &str = "machine-token-0123456789abcdef";

fn enrolled(name: &str, token: &str) -> MachineEntry {
    MachineEntry {
        name: name.into(),
        token_sha256: machines::hash_token(token),
    }
}

struct Hub {
    _tmp: tempfile::TempDir,
    server: Server,
    connect: String,
}

async fn start_hub(
    entries: Vec<MachineEntry>,
    auth: AuthMode,
    user_header: Option<&'static str>,
) -> Hub {
    hub_at(tempfile::tempdir().unwrap(), entries, auth, user_header).await
}

async fn hub_at(
    tmp: tempfile::TempDir,
    entries: Vec<MachineEntry>,
    auth: AuthMode,
    user_header: Option<&'static str>,
) -> Hub {
    let bound = BoundHub::bind(HubOptions {
        runtime_dir: tmp.path().into(),
        codex_bin: Some(tmp.path().join("missing-codex")),
        listen: "127.0.0.1:0".parse().unwrap(),
        connect_listen: "127.0.0.1:0".parse().unwrap(),
        public_url: Some("https://hub.example.test/".parse().unwrap()),
        auth,
        token: None,
        user_header: user_header.map(axum::http::HeaderName::from_static),
        machines: entries,
    })
    .await
    .unwrap();
    let report = bound.report().clone();
    assert_eq!(report.status, "running");
    let token = report.url.split_once("#token=").map(|(_, t)| t.to_owned());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(bound.run(async move {
        let _ = rx.await;
    }));
    Hub {
        _tmp: tmp,
        server: Server {
            base: format!("http://{}", report.listen),
            token,
            cookie: None,
            http: Client::new(),
            stop: Some(tx),
            handle,
        },
        connect: format!("http://{}", report.connect_listen),
    }
}

fn link(hub: &Hub, token: &str) -> HubLink {
    HubLink::new(&hub.connect.parse().unwrap(), token.into()).unwrap()
}

async fn machine_view(hub: &Server, name: &str) -> Value {
    let (status, body) = hub.get("/api/hub").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == name)
        .cloned()
        .unwrap()
}

async fn wait_machine<F: Fn(&Value) -> bool>(hub: &Server, name: &str, pred: F) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let view = machine_view(hub, name).await;
        if pred(&view) {
            return view;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for machine: {view}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn provider<'a>(view: &'a Value, id: &str) -> &'a Value {
    view["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["descriptor"]["id"] == id)
        .unwrap()
}

#[tokio::test]
async fn machine_and_hub_cannot_access_unselected_providers_or_local_workers() {
    let fx = Fixture::new();
    let mut out = Vec::new();
    cli::execute(
        [
            "agent-auth",
            "provider",
            "login",
            "claude",
            "--json",
            "--provider-bin",
            fx.claude.to_str().unwrap(),
            "--home",
            fx.home.to_str().unwrap(),
        ],
        &fx.env(Mode::Agent),
        &mut out,
    )
    .await
    .unwrap();
    let login: Value = serde_json::from_slice(&out).unwrap();
    let sid = login["session_id"].as_str().unwrap();
    let before = fx.status_calls();

    let hub = start_hub(vec![enrolled("box", MACHINE_TOKEN)], AuthMode::None, None).await;
    let machine = fx
        .start_selected(
            AuthMode::None,
            Some(link(&hub, MACHINE_TOKEN)),
            vec!["gh".into()],
        )
        .await;
    let view = wait_machine(&hub.server, "box", |m| m["state"] == "online").await;
    assert_eq!(view["providers"].as_array().unwrap().len(), 1);
    assert_eq!(view["providers"][0]["descriptor"]["id"], "gh");
    for (server, base) in [(&machine, "/api"), (&hub.server, "/api/machines/box")] {
        let (_, body) = server.post(&format!("{base}/check"), json!({})).await;
        assert_eq!(body["providers"], view["providers"]);
        for verb in ["check", "login", "logout"] {
            for name in ["claude", "twg"] {
                let (status, body) = server
                    .post(&format!("{base}/providers/{name}/{verb}"), json!({}))
                    .await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
                assert_eq!(body["error"]["code"], "unsupported_provider");
            }
        }
        for verb in ["submit", "cancel", "dismiss"] {
            let input = if verb == "submit" {
                json!({"input":"good-code#s123"})
            } else {
                json!({})
            };
            let (status, body) = server
                .post(&format!("{base}/sessions/{sid}/{verb}"), input)
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["error"]["code"], "session_not_found");
        }
    }
    machine.stop().await;
    wait_machine(&hub.server, "box", |m| m["state"] == "offline").await;
    let machine = fx
        .start_selected(AuthMode::None, Some(link(&hub, MACHINE_TOKEN)), vec![])
        .await;
    let empty = wait_machine(&hub.server, "box", |m| m["state"] == "online").await;
    assert_eq!(empty["providers"], json!([]));
    machine.stop().await;
    hub.server.stop().await;
    assert_eq!(fx.status_calls(), before);
    let live = store::list_active_sessions(&fx.rt).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].session_id, sid);
    fx.reap_sessions().await;
}

#[tokio::test]
async fn twg_hub_uses_only_the_selected_machine_profile() {
    let fx = Fixture::new();
    let hub = start_hub(
        vec![enrolled("build-box", MACHINE_TOKEN)],
        AuthMode::None,
        None,
    )
    .await;
    write_executable(&fx.root.join("twg"), include_bytes!("fixtures/twg"));
    let token = fx.root.join("connect-token");
    fs::write(&token, MACHINE_TOKEN).unwrap();
    let config = fx.root.join("selected.toml");
    fs::write(&config, "dashboard.providers = ['twg']").unwrap();
    struct Machine(Child);
    impl Drop for Machine {
        fn drop(&mut self) {
            terminate(&mut self.0);
        }
    }
    let machine = Machine(
        spawn_serve(
            &fx,
            &[
                "--hub",
                &hub.connect,
                "--hub-token-file",
                token.to_str().unwrap(),
                "--config",
                config.to_str().unwrap(),
            ],
        )
        .0,
    );
    let online = wait_machine(&hub.server, "build-box", |m| m["state"] == "online").await;
    assert_eq!(online["providers"].as_array().unwrap().len(), 1);
    let (status, snap) = hub
        .server
        .post("/api/machines/build-box/providers/twg/login", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["user_code"], "AB12-CD34");
    assert_eq!(
        snap["auth_url"],
        "https://auth.atlassian.com/oauth/activate?user_code=AB12-CD34"
    );
    assert!(!snap.to_string().contains("SECRET"));
    fs::write(fx.home.join("answer"), "approve").unwrap();
    let signed_in = wait_machine(&hub.server, "build-box", |m| {
        provider(m, "twg")["check"]["report"]["account"]["email"] == "dana@example.com"
    })
    .await;
    assert!(!signed_in.to_string().contains("SECRET"));
    let account = &provider(&signed_in, "twg")["check"]["report"]["account"];
    assert_eq!(account["host"], "example.atlassian.net");
    assert_eq!(account["profile"], "work");
    assert!(account["workspace"].is_null());
    assert_eq!(account["identity"]["kind"], "email");
    assert_eq!(account["identity"]["value"], "dana@example.com");
    assert_eq!(account["credential_type"], "stored_token");
    assert_eq!(
        provider(&signed_in, "twg")["descriptor"]["supports_usage"],
        false
    );
    let (status, rejected) = hub
        .server
        .post_raw(
            "/api/machines/build-box/providers/twg/logout",
            r#"{"account":"work","account":null}"#,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected["error"]["code"], "invalid_input");
    assert!(fx.home.join("identity").exists());
    let (status, _) = hub
        .server
        .post("/api/machines/build-box/providers/twg/logout", json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_machine(&hub.server, "build-box", |m| {
        provider(m, "twg")["check"]["report"]["status"] == "unauthenticated"
    })
    .await;
    assert!(!fx.home.join("identity").exists());
    fs::write(fx.home.join("offline"), "").unwrap();
    let (status, _) = hub
        .server
        .post("/api/machines/build-box/providers/twg/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let failed = wait_machine(&hub.server, "build-box", |m| {
        provider(m, "twg")["check"]["report"]["status"] == "error"
    })
    .await;
    let error = &provider(&failed, "twg")["check"]["report"]["error"];
    assert_eq!(error["reason"], "command_failed");
    assert_eq!(error["retryable"], false);
    assert!(!failed.to_string().contains("SECRET"));

    fx.reap_sessions().await;
    drop(machine);
    hub.server.stop().await;
}

#[tokio::test]
async fn hub_shows_machines_and_runs_sign_ins_on_them() {
    let fx = Fixture::new();
    let mut hub = start_hub(
        vec![
            enrolled("build-box", MACHINE_TOKEN),
            enrolled("laptop", "laptop-token-0123456789"),
        ],
        AuthMode::Token,
        None,
    )
    .await;
    let (status, body) = hub.server.get("/api/hub").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    hub.server.sign_in().await;
    let page = hub
        .server
        .http
        .get(format!("{}/", hub.server.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains(r#"<body data-mode="hub">"#));

    // The event stream sends a byte at once, so proxies that hold headers until the first body
    // byte don't keep the page waiting for the 15-second keepalive.
    let mut stream = hub
        .server
        .http
        .get(format!("{}/api/events", hub.server.base))
        .header(header::COOKIE, hub.server.cookie.clone().unwrap())
        .send()
        .await
        .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), stream.chunk())
        .await
        .expect("the event stream opens with a comment")
        .unwrap()
        .unwrap();
    assert_eq!(&first[..], b": connected\n\n");
    let initial = tokio::time::timeout(Duration::from_secs(2), stream.chunk())
        .await
        .expect("the stream sends the current machine view without waiting for an update")
        .unwrap()
        .unwrap();
    let frame = std::str::from_utf8(&initial).unwrap();
    assert!(frame.lines().any(|line| line == "event: machine"));
    let view: Value = serde_json::from_str(
        frame
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view, machine_view(&hub.server, "build-box").await);
    drop(stream);

    let waiting = machine_view(&hub.server, "build-box").await;
    assert_eq!(waiting["state"], "waiting");
    assert!(waiting["providers"].as_array().unwrap().is_empty());

    write_executable(
        &fx.root.join("remarkable"),
        br#"#!/bin/sh
case "$*" in
  "auth status") [ -f "$HOME/paired" ] || exit 4 ;;
  "auth pair ABCD1234") : > "$HOME/paired" ;;
  *) exit 1 ;;
esac
"#,
    );
    write_executable(&fx.root.join("gh"), br#"#!/bin/sh
host=${GH_HOST:-github.com}
case "$2" in
  status)
    if [ -f "$HOME/approved" ]; then
      printf '{"hosts":{"%s":[{"active":true,"state":"success","login":"octo","token":"NEVER_RETURN"}]}}' "$host"
    else echo '{"hosts":{}}'; fi ;;
  login)
    echo '! First copy your one-time code: QWER-1234' >&2
    echo "Open this URL to continue in your web browser: https://$host/login/device" >&2
    while [ ! -f "$HOME/approved" ]; do sleep 0.05; done ;;
  *) exit 1 ;;
esac
"#);
    let mut named_link = link(&hub, MACHINE_TOKEN);
    named_link.display_name = Some("Build worker 東京".into());
    let machine = fx.start_linked(AuthMode::Token, Some(named_link)).await;
    let online = wait_machine(&hub.server, "build-box", |m| {
        m["state"] == "online"
            && m["providers"].as_array().is_some_and(|p| {
                p.len() == 6
                    && idle_check(provider(m, "claude"))
                    && unavailable_card(provider(m, "codex"))
                    && unavailable_card(provider(m, "agy"))
            })
    })
    .await;
    assert_eq!(online["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(online["display_name"], "Build worker 東京");
    assert_eq!(online["name"], "build-box");
    assert_eq!(
        provider(&online, "claude")["check"]["report"]["status"],
        "unauthenticated"
    );

    let (status, body) = hub.server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["machines"], json!(["build-box"]));
    let (status, body) = hub
        .server
        .post("/api/machines/build-box/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["providers"].as_array().unwrap().len(), 6);

    let (status, snap) = hub
        .server
        .post("/api/machines/build-box/providers/claude/login", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["status"], "awaiting_input");
    let sid = snap["session_id"].as_str().unwrap().to_owned();
    wait_machine(&hub.server, "build-box", |m| {
        provider(m, "claude")["session"]["session_id"] == sid.as_str()
    })
    .await;
    let (status, accepted) = hub
        .server
        .post(
            &format!("/api/machines/build-box/sessions/{sid}/submit"),
            json!({ "input": GOOD_CODE }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    let signed_in = wait_machine(&hub.server, "build-box", |m| {
        provider(m, "claude")["check"]["report"]["status"] == "authenticated"
    })
    .await;
    assert_eq!(
        provider(&signed_in, "claude")["check"]["report"]["account"]["email"],
        "claude@example.com"
    );
    let (status, _) = hub
        .server
        .post(
            &format!("/api/machines/build-box/sessions/{sid}/dismiss"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = hub
        .server
        .post(
            "/api/machines/build-box/providers/remarkable/logout",
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "unsupported_operation");
    let (status, snap) = hub
        .server
        .post(
            "/api/machines/build-box/providers/remarkable/login",
            json!({"method":"pairing"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["expected_input"]["kind"], "code");
    let sid = snap["session_id"].as_str().unwrap();
    let (status, _) = hub
        .server
        .post(
            &format!("/api/machines/build-box/sessions/{sid}/submit"),
            json!({"input":"ABCD1234"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let paired = wait_machine(&hub.server, "build-box", |m| {
        provider(m, "remarkable")["check"]["report"]["status"] == "authenticated"
    })
    .await;
    assert!(!paired.to_string().contains("ABCD1234"));
    assert!(fx.home.join("paired").exists());

    let (status, snap) = hub
        .server
        .post("/api/machines/build-box/providers/gh/login", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["user_code"], "QWER-1234");
    fs::write(fx.home.join("approved"), "").unwrap();
    let approved = wait_machine(&hub.server, "build-box", |m| {
        provider(m, "gh")["check"]["report"]["account"]["login"] == "octo"
    })
    .await;
    assert!(!approved.to_string().contains("NEVER_RETURN"));
    assert_eq!(
        provider(&approved, "gh")["descriptor"]["supports_logout"],
        false
    );

    // Errors from the machine pass through unchanged.
    let (status, body) = hub
        .server
        .post("/api/machines/build-box/providers/nope/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "unsupported_provider");
    let (status, body) = hub
        .server
        .post("/api/machines/build-box/dashboard", json!({}))
        .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "machines run only action routes"
    );
    assert_eq!(body["error"]["code"], "not_found");
    let (status, body) = hub
        .server
        .post("/api/machines/build-box/providers/claude/login", json!("x"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = hub
        .server
        .post("/api/machines/laptop/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"]["code"], "machine_offline");
    let (status, body) = hub
        .server
        .post("/api/machines/ghost/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "machine_not_found");

    // A machine that stops shows as offline with its last cards, and refuses actions.
    fx.reap_sessions().await;
    machine.stop().await;
    let offline = wait_machine(&hub.server, "build-box", |m| m["state"] == "offline").await;
    assert_eq!(offline["providers"].as_array().unwrap().len(), 6);
    assert_eq!(offline["display_name"], "Build worker 東京");
    let (status, body) = hub
        .server
        .post("/api/machines/build-box/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    hub.server.stop().await;
}

#[tokio::test]
async fn hub_refuses_unknown_tokens_and_keeps_machine_routes_apart() {
    let fx = Fixture::new();
    let hub = start_hub(
        vec![enrolled("build-box", MACHINE_TOKEN)],
        AuthMode::None,
        Some("x-forwarded-user"),
    )
    .await;
    let http = Client::new();
    let base = &hub.server.base;

    // Browser pages and token management require the proxy identity.
    let resp = http.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["code"], "dashboard_untrusted_request");
    let resp = http
        .get(format!("{base}/api/hub"))
        .header("x-forwarded-user", "dana")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let issued: Value = http
        .post(format!("{base}/api/tokens"))
        .header("x-forwarded-user", "dana")
        .json(&json!({"name":"proxy","days":1}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = issued["token"].as_str().unwrap();
    let cli = format!("{base}/api/cli/hub");
    assert_eq!(http.get(&cli).send().await.unwrap().status(), 401);
    let report = http.get(&cli).bearer_auth(token).send().await.unwrap();
    assert_eq!(report.status(), 200);
    assert_eq!(report.headers()["cache-control"], "no-store");
    assert_eq!(
        http.get(format!("{base}/api/tokens"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for suffix in [
        "providers/codex/logout",
        "providers/codex%2F..%2Flogout/login",
        "sessions/foo/dismiss",
    ] {
        let resp = http
            .post(format!("{base}/api/cli/machines/build-box/{suffix}"))
            .bearer_auth(token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
    }

    // The connector listener serves the machine connection and a health check, nothing else.
    let connect = &hub.connect;
    let resp = http.get(format!("{connect}/health")).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    for path in [
        "/",
        "/favicon.svg",
        "/favicon.ico",
        "/api/hub",
        "/api/machines/build-box/check",
        "/api/cli/hub",
        "/api/tokens",
        "/api/cli/codex",
    ] {
        let resp = http.get(format!("{connect}{path}")).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
    }

    // A machine with a wrong token never appears; its own dashboard keeps working.
    let machine = fx
        .start_linked(AuthMode::Token, Some(link(&hub, "wrong-token-0123456789")))
        .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let view = machine_view_with(&http, base, "build-box").await;
    assert_eq!(view["state"], "waiting");
    machine.stop().await;
    hub.server.stop().await;
}

async fn machine_view_with(http: &Client, base: &str, name: &str) -> Value {
    let body: Value = http
        .get(format!("{base}/api/hub"))
        .header("x-forwarded-user", "dana")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == name)
        .cloned()
        .unwrap()
}

/// Speak the machine side of the link by hand to cover replies the real dashboard never sends.
#[tokio::test]
async fn hub_link_protocol_edges() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let hub = start_hub(
        vec![enrolled("build-box", MACHINE_TOKEN)],
        AuthMode::None,
        None,
    )
    .await;
    let ws_url = format!("{}/connect", hub.connect.replace("http://", "ws://"));
    let dial = |token: Option<&str>| {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        if let Some(token) = token {
            req.headers_mut()
                .insert("authorization", format!("Bearer {token}").parse().unwrap());
        }
        tokio_tungstenite::connect_async(req)
    };
    let close_reason = |msg: Option<Result<Message, _>>| match msg {
        Some(Ok(Message::Close(Some(frame)))) => frame.reason.to_string(),
        other => panic!("expected a close frame, got {other:?}"),
    };

    match dial(None).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED)
        }
        other => panic!("expected 401, got {:?}", other.map(|_| ())),
    }

    let (mut ws, _) = dial(Some(MACHINE_TOKEN)).await.unwrap();
    ws.send(Message::text(r#"{"type":"card"}"#)).await.unwrap();
    assert_eq!(close_reason(ws.next().await), "expected hello");

    let (mut ws, _) = dial(Some(MACHINE_TOKEN)).await.unwrap();
    ws.send(Message::text(
        r#"{"type":"hello","protocol":99,"version":"9.9.9","providers":[]}"#,
    ))
    .await
    .unwrap();
    assert!(close_reason(ws.next().await).contains("link protocol 1"));

    // A real hello with one bad card: the hub keeps only cards with safe ids.
    let card = |id: &str| {
        json!({
            "schema_version": SCHEMA_VERSION,
            "descriptor": {
                "id": id, "aliases": [], "binary": id, "available": true,
                "default_method": "oauth", "supported_methods": ["oauth"], "supports_logout": true
            },
            "check": { "state": "idle", "checked_at": null, "report": null },
            "session": null,
            "logout": { "state": "idle", "error": null }
        })
    };
    let hello = json!({
        "type": "hello", "protocol": 1, "version": "0.0.1",
        "providers": [card("codex"), card("Bad\"Id")]
    });
    let (mut first, _) = dial(Some(MACHINE_TOKEN)).await.unwrap();
    first.send(Message::text(hello.to_string())).await.unwrap();
    let welcome = first.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(welcome.to_text().unwrap()).unwrap(),
        json!({ "type": "welcome", "name": "build-box", "github_lease_confirmation": true })
    );
    let view = wait_machine(&hub.server, "build-box", |m| m["state"] == "online").await;
    assert_eq!(view["providers"].as_array().unwrap().len(), 1);
    assert!(view["display_name"].is_null());
    let (plan, ()) = tokio::join!(
        hub.server.post(
            "/api/upgrades/reconcile",
            json!({"latest":env!("CARGO_PKG_VERSION"),"containers":[]})
        ),
        async {
            let request = first.next().await.unwrap().unwrap();
            let req: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
            assert_eq!(req["method"], "UPGRADE");
            assert_eq!(req["body"], env!("CARGO_PKG_VERSION"));
            first
                .send(Message::text(
                    json!({"type":"reply","id":req["id"],"status":202,"body":null}).to_string(),
                ))
                .await
                .unwrap();
        }
    );
    assert_eq!(plan.1["machines"][0]["status"], "installing");
    let mut renamed = hello.clone();
    renamed["display_name"] = json!("  Friendly worker  ");
    first
        .send(Message::text(renamed.to_string()))
        .await
        .unwrap();
    wait_machine(&hub.server, "build-box", |m| {
        m["display_name"] == "Friendly worker"
    })
    .await;
    renamed["display_name"] = json!("invalid\nlabel");
    first
        .send(Message::text(renamed.to_string()))
        .await
        .unwrap();
    wait_machine(&hub.server, "build-box", |m| m["display_name"].is_null()).await;

    first
        .send(Message::text(
            json!({ "type": "card", "card": card("claude") }).to_string(),
        ))
        .await
        .unwrap();
    first
        .send(Message::text(
            json!({ "type": "card", "card": card("No Good") }).to_string(),
        ))
        .await
        .unwrap();
    wait_machine(&hub.server, "build-box", |m| {
        m["providers"].as_array().unwrap().len() == 2
    })
    .await;

    // A forwarded request waits for the machine's reply and returns it verbatim.
    let server = &hub.server;
    let ask = server.post("/api/machines/build-box/providers/codex/check", json!({}));
    let answer = async {
        let request = loop {
            let msg = first.next().await.unwrap().unwrap();
            if let Ok(text) = msg.to_text() {
                let value: Value = serde_json::from_str(text).unwrap_or(Value::Null);
                if value["type"] == "request" {
                    break value;
                }
            }
        };
        assert_eq!(request["path"], "/api/providers/codex/check");
        let reply =
            json!({ "type": "reply", "id": request["id"], "status": 202, "body": {"ok": true} });
        first.send(Message::text(reply.to_string())).await.unwrap();
        let stray = json!({ "type": "reply", "id": 999_999, "status": 200, "body": null });
        first.send(Message::text(stray.to_string())).await.unwrap();
    };
    let ((status, body), ()) = tokio::join!(ask, answer);
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "ok": true }));

    // A second connection for the same machine replaces the first.
    let (mut second, _) = dial(Some(MACHINE_TOKEN)).await.unwrap();
    second.send(Message::text(hello.to_string())).await.unwrap();
    assert!(second.next().await.unwrap().unwrap().is_text());
    let replaced = loop {
        match first.next().await {
            Some(Ok(Message::Close(frame))) => break frame.unwrap().reason.to_string(),
            Some(Ok(_)) => continue,
            other => panic!("expected a close frame, got {other:?}"),
        }
    };
    assert_eq!(replaced, "replaced by a newer connection");
    let view = machine_view(&hub.server, "build-box").await;
    assert_eq!(
        view["state"], "online",
        "the old connection must not mark it offline"
    );

    // Stopping the hub closes machine connections.
    hub.server.stop().await;
    let mut closed = false;
    while let Some(msg) = second.next().await {
        if matches!(msg, Ok(Message::Close(_)) | Err(_)) {
            closed = true;
            break;
        }
    }
    assert!(closed);
}

#[test]
fn enroll_hub_and_probe_commands() {
    let fx = Fixture::new();
    let token_file = fx.root.join("hub/token");
    let out = run_cli(
        &fx,
        &[
            "dashboard",
            "enroll",
            "build-box",
            "--token-file",
            token_file.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let token = fs::read_to_string(&token_file).unwrap();
    assert_eq!(
        report["machines_line"],
        format!("build-box sha256:{}", machines::hash_token(&token))
    );
    let again = run_cli_as(
        &fx,
        "0",
        &[
            "dashboard",
            "enroll",
            "build-box",
            "--token-file",
            token_file.to_str().unwrap(),
        ],
    );
    let text = String::from_utf8(again.stdout).unwrap();
    assert!(
        text.contains("Add this line to the hub's machines file"),
        "{text}"
    );
    assert!(text.contains(report["machines_line"].as_str().unwrap()));
    let flag = report["machine_flag"].as_str().unwrap().to_owned();
    assert!(text.contains(&format!("--machine {flag}")), "{text}");
    let bad = run_cli(
        &fx,
        &["dashboard", "enroll", "Bad Name", "--token-file", "x"],
    );
    assert_eq!(bad.status.code(), Some(2));

    let machines_file = fx.root.join("machines");
    fs::write(
        &machines_file,
        format!("{}\n", report["machines_line"].as_str().unwrap()),
    )
    .unwrap();
    let refused = run_cli(
        &fx,
        &[
            "dashboard",
            "hub",
            "--machines",
            machines_file.to_str().unwrap(),
            "--listen",
            "0.0.0.0:0",
            "--auth",
            "none",
        ],
    );
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--trusted-user-header"));
    let empty = fx.root.join("empty");
    fs::write(&empty, "# nobody yet\n").unwrap();
    let none = run_cli(
        &fx,
        &[
            "dashboard",
            "hub",
            "--machines",
            empty.to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
            "--connect-listen",
            "127.0.0.1:0",
        ],
    );
    assert_eq!(none.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&none.stderr).contains("lists no machines"));
    let no_source = run_cli(&fx, &["dashboard", "hub", "--listen", "127.0.0.1:0"]);
    assert_eq!(no_source.status.code(), Some(2));
    let twice = run_cli(
        &fx,
        &[
            "dashboard",
            "hub",
            "--machines",
            machines_file.to_str().unwrap(),
            "--machine",
            &flag,
        ],
    );
    assert_eq!(twice.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&twice.stderr).contains("listed twice"));

    let laptop = format!("laptop=sha256:{}", machines::hash_token("laptop-token"));
    let mut hub = Command::new(env!("CARGO_BIN_EXE_agent-auth"))
        .arg("--runtime-dir")
        .arg(&fx.rt)
        .args([
            "dashboard",
            "hub",
            "--machines",
            machines_file.to_str().unwrap(),
            "--machine",
            &laptop,
        ])
        .args(["--listen", "127.0.0.1:0", "--connect-listen", "127.0.0.1:0"])
        .args(["--token-file", fx.root.join("page-token").to_str().unwrap()])
        .env("AGENT", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(hub.stdout.take().unwrap()).lines();
    let mut fields = BTreeMap::new();
    for line in lines.by_ref().take(8) {
        let line = line.unwrap();
        if let Some((k, v)) = line.split_once(':') {
            fields.insert(k.to_owned(), v.to_owned());
        }
    }
    assert_eq!(fields["status"], "running");
    assert_eq!(fields["machines"], "build-box, laptop");
    let page_token = fs::read_to_string(fx.root.join("page-token")).unwrap();
    assert!(fields["url"].ends_with(&format!("#token={}", page_token.trim())));

    let health = format!("http://{}/health", fields["connect_listen"]);
    let probe = run_cli_as(&fx, "0", &["dashboard", "probe", &health]);
    assert!(probe.status.success(), "{probe:?}");
    assert!(String::from_utf8_lossy(&probe.stdout).contains("answered 200"));
    let probe = run_cli(&fx, &["dashboard", "probe", &health, "--json"]);
    let body: Value = serde_json::from_slice(&probe.stdout).unwrap();
    assert_eq!(body["http_status"], 200);
    let missing = format!("http://{}/nope", fields["connect_listen"]);
    let probe = run_cli(&fx, &["dashboard", "probe", &missing]);
    assert_eq!(probe.status.code(), Some(1));
    assert!(terminate(&mut hub).success());
    assert!(fx.rt.join("hub/dashboard.lock").is_file());

    // `serve --hub` needs TLS off loopback and an existing token file.
    let plain = run_cli(
        &fx,
        &[
            "dashboard",
            "serve",
            "--hub",
            "http://hub.example.test",
            "--hub-token-file",
            token_file.to_str().unwrap(),
        ],
    );
    assert_eq!(plain.status.code(), Some(2));
    let no_file = run_cli(
        &fx,
        &[
            "dashboard",
            "serve",
            "--hub",
            "https://hub.example.test",
            "--hub-token-file",
            fx.root.join("nope").to_str().unwrap(),
        ],
    );
    assert_eq!(no_file.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&no_file.stderr).contains("dashboard enroll"));
    let half = run_cli(
        &fx,
        &["dashboard", "serve", "--hub", "https://hub.example.test"],
    );
    assert_eq!(half.status.code(), Some(2));

    let (mut child, report) = spawn_serve(
        &fx,
        &[
            "--hub",
            "https://hub.example.test",
            "--hub-token-file",
            token_file.to_str().unwrap(),
            "--display-name",
            "Build worker",
        ],
    );
    assert_eq!(report["hub"], "https://hub.example.test");
    let status = run_cli_as(&fx, "0", &["dashboard", "status"]);
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("Hub:        https://hub.example.test")
    );
    let status = run_cli_as(&fx, "1", &["dashboard", "status"]);
    assert!(String::from_utf8_lossy(&status.stdout).contains("hub:https://hub.example.test"));
    assert!(terminate(&mut child).success());
}

fn run_cli_as(fx: &Fixture, agent: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_agent-auth"))
        .env("AGENT", agent)
        .args(["--runtime-dir", fx.rt.to_str().unwrap()])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn display_names_are_labels_not_machine_identifiers() {
    use agent_auth_cli::dashboard::machines::parse_display_name;
    assert_eq!(
        parse_display_name("  GPU worker 東京  ").unwrap(),
        "GPU worker 東京"
    );
    assert!(parse_display_name(&"a".repeat(80)).is_ok());
    for invalid in ["", "  ", "a\nb", "a\tb", &"a".repeat(81)] {
        assert!(parse_display_name(invalid).is_err());
    }
    let fx = Fixture::new();
    for value in ["", " ", "a\nb", &"a".repeat(81)] {
        let output = run_cli(&fx, &["dashboard", "serve", "--display-name", value]);
        assert_eq!(output.status.code(), Some(2));
    }
    let output = run_cli(
        &fx,
        &["dashboard", "serve", "--display-name", "Build worker"],
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "a label requires a hub connection"
    );
}

#[tokio::test]
async fn uninstalled_providers_skip_probes_and_track_install_changes() {
    let fx = Fixture::new();
    // Make installed claude fail its initial status check so we also verify real provider errors
    // still populate check.report and checked_at while uninstalled providers stay quiet.
    fs::write(
        fx.home.join("status-fail"),
        "simulated auth failure SECRET\n",
    )
    .unwrap();

    let server = fx.start(AuthMode::None).await;
    let claude = server.wait_card("claude", idle_check).await;
    assert_eq!(claude["descriptor"]["available"], true);
    assert_eq!(claude["check"]["report"]["status"], "error");
    let error = &claude["check"]["report"]["error"];
    assert_eq!(error["code"], "provider_failed");
    assert_eq!(error["reason"], "command_failed");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("Cannot verify account status")
    );
    assert!(!claude.to_string().contains("SECRET"));
    assert!(claude["check"]["checked_at"].is_string());
    assert!(unavailable_card(&server.card("codex").await));
    assert!(unavailable_card(&server.card("agy").await));

    // Recover claude status and confirm Check all still skips missing binaries.
    fs::remove_file(fx.home.join("status-fail")).unwrap();
    let (status, all) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(unavailable_card(&all["providers"][0]), "{all}");
    assert!(unavailable_card(&all["providers"][2]), "{all}");
    let claude = server
        .wait_card("claude", |c| {
            c["check"]["state"] == "idle" && c["check"]["report"]["status"] == "unauthenticated"
        })
        .await;
    assert_eq!(claude["descriptor"]["available"], true);
    assert!(unavailable_card(&server.card("codex").await));

    // Explicit single-provider check on a missing binary stays idle with no bogus error report.
    let (status, body) = server.post("/api/providers/codex/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(unavailable_card(&body), "{body}");

    // Installing codex later makes Check all probe it and populate status + checked_at.
    let codex_bin = fx.root.join("missing-codex");
    write_fake_codex(&codex_bin);
    let (status, all) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(all["providers"][0]["descriptor"]["available"], true);
    let codex = server
        .wait_card("codex", |c| {
            c["descriptor"]["available"] == true && idle_check(c)
        })
        .await;
    assert_eq!(codex["check"]["report"]["status"], "unauthenticated");

    // Removing codex immediately hides stale check state on GET /api/dashboard and clears + emits
    // over SSE when Check all runs.
    fs::remove_file(&codex_bin).unwrap();
    let card_before_check = server.card("codex").await;
    assert!(unavailable_card(&card_before_check), "{card_before_check}");

    let (mut events, sse) = server.events().await;
    assert_eq!(
        next_event(&mut events, |c| c["descriptor"]["id"] == "codex").await,
        card_before_check
    );
    let (status, all) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(unavailable_card(&all["providers"][0]), "{all}");
    let cleared = next_event(&mut events, |c| {
        c["descriptor"]["id"] == "codex" && unavailable_card(c)
    })
    .await;
    assert!(unavailable_card(&cleared), "{cleared}");

    // Reinstall, check, remove again, and verify single-provider check also clears and emits.
    write_fake_codex(&codex_bin);
    let (status, _) = server.post("/api/providers/codex/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    server
        .wait_card("codex", |c| {
            c["descriptor"]["available"] == true && idle_check(c)
        })
        .await;
    fs::remove_file(&codex_bin).unwrap();
    let (status, cleared_single) = server.post("/api/providers/codex/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(unavailable_card(&cleared_single), "{cleared_single}");
    next_event(&mut events, |c| {
        c["descriptor"]["id"] == "codex" && unavailable_card(c)
    })
    .await;

    server.stop().await;
    tokio::time::timeout(Duration::from_secs(5), sse)
        .await
        .expect("event stream closes on shutdown")
        .unwrap();
}

#[tokio::test]
async fn dashboard_ui_hides_uninstalled_providers_and_handles_empty_states() {
    let hub = start_hub(
        vec![enrolled("legacy-host", MACHINE_TOKEN)],
        AuthMode::None,
        None,
    )
    .await;
    let hub_html = hub
        .server
        .http
        .get(format!("{}/", hub.server.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let hub_js = hub
        .server
        .http
        .get(format!("{}/assets/app.js", hub.server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(hub_js.status(), StatusCode::OK);
    assert!(hub_js.text().await.unwrap().contains("Filter providers"));
    let hub_css = hub
        .server
        .http
        .get(format!("{}/assets/app.css", hub.server.base))
        .send()
        .await
        .unwrap();
    assert_eq!(hub_css.status(), StatusCode::OK);
    assert!(!hub_css.bytes().await.unwrap().is_empty());
    hub.server.stop().await;

    let fx = Fixture::new();
    let machine = fx.start(AuthMode::None).await;
    let machine_html = machine
        .http
        .get(format!("{}/", machine.base))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    machine.stop().await;

    assert!(hub_html.contains(r#"<body data-mode="hub">"#));
    assert!(hub_html.contains(r#"src="/assets/app.js""#));
    assert!(hub_html.contains(r#"href="/assets/app.css""#));
    assert!(!machine_html.contains("data-mode"));
    assert!(machine_html.contains(r#"src="/assets/app.js""#));
    assert!(machine_html.contains(r#"href="/assets/app.css""#));
}

async fn issue_token(server: &Server, name: &str, group: Option<&str>) -> String {
    let (code, body) = server
        .post("/api/tokens", json!({"name":name,"days":7,"group":group}))
        .await;
    assert_eq!(code, StatusCode::CREATED, "{body}");
    body["token"].as_str().unwrap().into()
}

async fn remote(
    fx: &Fixture,
    server: &Server,
    args: &[&str],
    input: &str,
) -> agent_auth_cli::Result<Value> {
    let file = fx.root.join("cli-key");
    let mut argv = vec![
        "agent-auth",
        "--json",
        "remote",
        "--url",
        &server.base,
        "--token-file",
        file.to_str().unwrap(),
    ];
    argv.extend_from_slice(args);
    let mut out = vec![];
    cli::execute_with_io(argv, &fx.env(Mode::Agent), &mut input.as_bytes(), &mut out).await?;
    Ok(serde_json::from_slice(&out).unwrap())
}

#[tokio::test]
async fn dashboard_tokens_control_sessions_without_administration() {
    let fx = Fixture::new();
    let mut server = fx.start(AuthMode::Token).await;
    assert_eq!(server.get("/api/tokens").await.0, 401);
    server.sign_in().await;
    assert_eq!(
        server
            .post("/api/tokens", json!({"name":"","days":0}))
            .await
            .0,
        400
    );
    let token = issue_token(&server, "terminal", None).await;
    fs::write(fx.root.join("cli-key"), &token).unwrap();
    assert_eq!(
        server
            .post("/api/tokens", json!({"name":"terminal","days":1}))
            .await
            .0,
        409
    );
    for path in [
        "/api/tokens",
        "/api/providers/claude/logout",
        "/api/cli/providers/claude/logout",
        "/api/cli/tokens",
        "/api/cli/codex",
        "/api/access",
    ] {
        let resp = server
            .http
            .post(format!("{}{path}", server.base))
            .bearer_auth(&token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
    }
    let listed = server.get("/api/tokens").await.1;
    assert!(!listed.to_string().contains(&token));
    assert!(!listed.to_string().contains("digest"));
    assert!(
        !fs::read_to_string(fx.rt.join("cli-tokens.json"))
            .unwrap()
            .contains(&token)
    );
    let id = listed["tokens"][0]["id"].as_str().unwrap();
    let session = remote(&fx, &server, &["login", "claude"], "")
        .await
        .unwrap();
    let sid = session["session_id"].as_str().unwrap();
    assert_eq!(
        remote(&fx, &server, &["status", "claude"], "")
            .await
            .unwrap()["session_id"],
        sid
    );
    assert_eq!(
        remote(&fx, &server, &["cancel", sid], "").await.unwrap()["status"],
        "cancelled"
    );
    server
        .wait_card("claude", |c| c["session"]["status"] == "cancelled")
        .await;
    let (_, session) = server.post("/api/providers/claude/login", json!({})).await;
    let sid = session["session_id"].as_str().unwrap();
    remote(&fx, &server, &["submit", sid], GOOD_CODE)
        .await
        .unwrap();
    server
        .wait_card("claude", |c| c["session"]["status"] == "authenticated")
        .await;
    server.stop().await;
    let mut server = fx.start(AuthMode::Token).await;
    server.sign_in().await;
    server
        .wait_card("claude", |c| {
            c["check"]["report"]["status"] == "authenticated"
        })
        .await;
    assert_eq!(
        remote(&fx, &server, &["status", "claude"], "")
            .await
            .unwrap()["status"],
        "authenticated"
    );
    assert_eq!(
        server
            .post(&format!("/api/tokens/{id}/revoke"), json!({}))
            .await
            .0,
        204
    );
    assert!(
        remote(&fx, &server, &["status", "claude"], "")
            .await
            .is_err()
    );
    server.stop().await;
}

fn fake_owner(path: &Path) {
    write_executable(path, br#"#!/usr/bin/env python3
import os,sys,json,base64,time
assert os.environ["NO_BROWSER"]=="1"
assert os.path.realpath(os.environ["CODEX_HOME"])==os.path.join(os.getcwd(),".codex")
if not os.path.isdir(os.environ["CODEX_HOME"]): sys.exit("CODEX_HOME does not exist")
for line in sys.stdin:
    msg=json.loads(line)
    method=msg["method"]
    if method=="initialize": result={}
    elif method=="account/login/start":
        assert msg["params"]["type"]=="chatgptDeviceCode"
        result={"loginId":"fresh","verificationUrl":"https://example.test/device","userCode":"TEST-CODE"}
    elif method=="account/read": result={"account":{"type":"chatgpt","email":"sample@example.test"}}
    elif method=="getAuthStatus":
        assert os.path.isfile("approved")
        claims={"exp":int(time.time())+3600,"https://api.openai.com/auth":{"chatgpt_account_id":"sample"}}
        access="e30."+base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")+"."+os.urandom(8).hex()
        result={"authMethod":"chatgpt","authToken":access}
    else:continue
    print(json.dumps({"id":msg["id"],"result":result}),flush=True)
    if method=="account/login/start" and not os.path.isfile("../../pause"):
        open("approved","w").close()
        print(json.dumps({"method":"account/login/completed","params":{"loginId":"fresh","success":True}}),flush=True)
"#);
}

#[tokio::test]
async fn fleet_approval_handoff_restart_and_local_override() {
    let dir = tempfile::tempdir().unwrap();
    fake_owner(&dir.path().join("missing-codex"));
    let entries = vec![
        enrolled("one", MACHINE_TOKEN),
        enrolled("two", "other-fixture-token"),
    ];
    let hub = hub_at(dir, entries.clone(), AuthMode::None, None).await;
    let first = Fixture::new();
    let second = Fixture::new();
    let attach = async |hub: &Hub, fx: &Fixture, token: &str| {
        write_fake_codex(&fx.root.join("missing-codex"));
        fx.start_selected(AuthMode::None, Some(link(hub, token)), vec!["codex".into()])
            .await
    };
    let a = attach(&hub, &first, MACHINE_TOKEN).await;
    let b = attach(&hub, &second, "other-fixture-token").await;
    for name in ["one", "two"] {
        wait_machine(&hub.server, name, |v| {
            v["providers"][0]["check"]["report"]["status"] == "unauthenticated"
        })
        .await;
    }
    let terminal = Fixture::new();
    let control = issue_token(&hub.server, "control", None).await;
    fs::write(terminal.root.join("cli-key"), control).unwrap();
    assert_eq!(
        remote(
            &terminal,
            &hub.server,
            &["--machine", "one", "status", "codex"],
            ""
        )
        .await
        .unwrap()["status"],
        "unauthenticated"
    );
    let start = "/api/fleet/codex";
    let selection = json!({"machines":["one","two"]});
    assert_eq!(
        hub.server
            .post(start, json!({"machines":["unknown"]}))
            .await
            .0,
        409
    );
    fs::write(hub._tmp.path().join("pause"), "").unwrap();
    let (code, job) = hub.server.post(start, selection.clone()).await;
    assert_eq!(code, 200, "{job}");
    let path = format!("/api/fleet/{}", job["id"].as_str().unwrap());
    assert_eq!(hub.server.post(start, selection.clone()).await.0, 409);
    assert_eq!(
        hub.server
            .post(&format!("{path}/cancel"), json!({}))
            .await
            .0,
        204
    );
    let wait = async |path: &str, wanted: &str| {
        for _ in 0..100 {
            let result = hub.server.get(path).await.1;
            if result["status"] == wanted {
                return result;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("fleet did not reach {wanted}")
    };
    wait(&path, "cancelled").await;
    fs::remove_file(hub._tmp.path().join("pause")).unwrap();
    let (_, job) = hub.server.post(start, selection.clone()).await;
    assert_eq!(job["user_code"], "TEST-CODE");
    let id = job["id"].as_str().unwrap();
    let result = wait(&format!("/api/fleet/{id}"), "complete").await;
    assert_eq!(
        result["machines"],
        json!({"one":"signed_in","two":"signed_in"})
    );
    assert!(result["user_code"].is_null());
    let auth = first.home.join(".codex/auth.json");
    let initial = fs::read_to_string(&auth).unwrap();
    let doc: Value = serde_json::from_str(&initial).unwrap();
    assert_eq!(doc["tokens"]["refresh_token"], "");
    let access = doc["tokens"]["access_token"].as_str().unwrap();
    assert!(
        !hub.server
            .get("/api/hub")
            .await
            .1
            .to_string()
            .contains(access)
    );
    assert_eq!(hub.server.post("/api/cli/codex", json!({})).await.0, 401);
    let token = issue_token(&hub.server, "receiver", Some(id)).await;
    fs::write(terminal.root.join("cli-key"), &token).unwrap();
    assert!(
        remote(
            &terminal,
            &hub.server,
            &["--machine", "one", "status", "codex"],
            ""
        )
        .await
        .is_err()
    );
    let bin = terminal.root.join("codex");
    write_fake_codex(&bin);
    let args = [
        "receive",
        "--provider-bin",
        bin.to_str().unwrap(),
        "--home",
        terminal.home.to_str().unwrap(),
    ];
    let output = remote(&terminal, &hub.server, &args, "").await.unwrap();
    assert_eq!(output["status"], "authenticated");
    assert!(!output.to_string().contains(access));
    let local = second.home.join(".codex/auth.json");
    let independent = r#"{"type":"chatgpt","email":"local@example.test"}"#;
    let (code, body) = b.post("/api/providers/codex/login", json!({})).await;
    assert_eq!(code, 200, "{body}");
    b.wait_card("codex", |c| {
        c["session"]["status"] == "authenticated" && c["fleet_managed"] == false
    })
    .await;
    assert_eq!(fs::read_to_string(&local).unwrap(), independent);
    a.stop().await;
    b.stop().await;
    hub.server.stop().await;
    let hub = hub_at(hub._tmp, entries, AuthMode::None, None).await;
    let a = attach(&hub, &first, MACHINE_TOKEN).await;
    let b = attach(&hub, &second, "other-fixture-token").await;
    tokio::time::timeout(Duration::from_secs(12), async {
        while fs::read_to_string(&auth).unwrap() == initial {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&local).unwrap(), independent);
    // The last member leaves. A terminal with the old permission cannot renew.
    fs::remove_file(&auth).unwrap();
    assert_eq!(a.post("/api/providers/codex/check", json!({})).await.0, 202);
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let listed = hub.server.get("/api/tokens").await.1;
            if listed["groups"] == json!([]) && listed["tokens"].as_array().unwrap().len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert!(remote(&terminal, &hub.server, &args, "").await.is_err());
    a.stop().await;
    b.stop().await;
    hub.server.stop().await;
}

#[tokio::test]
async fn token_administration_requires_dashboard_access_and_never_prints_secrets() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let server = fx.start(AuthMode::Token).await;
    let admin = fx.root.join("admin");
    let key = server.token.as_ref().unwrap();
    fs::write(&admin, key).unwrap();
    let output = fx.root.join("terminal");
    let path = output.to_str().unwrap();
    let run = async |args: &[&str], input: &str| -> agent_auth_cli::Result<String> {
        let mut argv = vec!["agent-auth", "token", "--url", &server.base];
        argv.extend_from_slice(args);
        let mut out = vec![];
        cli::execute_with_io(argv, &fx.env(Mode::Agent), &mut input.as_bytes(), &mut out).await?;
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains(key) && !text.contains("aa_"));
        Ok(text)
    };
    let create = [
        "--dashboard-token-file",
        admin.to_str().unwrap(),
        "create",
        "test",
        "--output",
        path,
        "--days",
        "2",
        "--json",
    ];
    let result: Value = serde_json::from_str(&run(&create, "").await.unwrap()).unwrap();
    assert_eq!(result["name"], "test");
    assert!(result.get("token").is_none());
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let original = fs::read_to_string(path).unwrap();
    assert!(original.starts_with("aa_"));
    assert!(run(&create, "").await.is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert!(
        run(&["--dashboard-token-file", path, "list"], "")
            .await
            .is_err()
    );
    let cookie = format!("agent_auth_dashboard={key}\n");
    assert!(
        run(&["--cookie-stdin", "list"], "session=wrong")
            .await
            .is_err()
    );
    assert!(
        run(&["--cookie-stdin", "list"], &cookie)
            .await
            .unwrap()
            .contains("test")
    );
    let id = result["id"].as_str().unwrap();
    assert!(
        run(&["--cookie-stdin", "revoke", id], &cookie)
            .await
            .unwrap()
            .contains(id)
    );
    assert!(
        run(&["--cookie-stdin", "revoke", id], &cookie)
            .await
            .is_err()
    );
    let list = run(&["--cookie-stdin", "list", "--json"], &cookie)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&list).unwrap()["tokens"],
        json!([])
    );
    server.stop().await;
}

#[tokio::test]
async fn fleet_upgrade_permissions_persistence_and_policies() {
    let fx = Fixture::new();
    let entries = || vec![enrolled("desk", MACHINE_TOKEN)];
    let mut hub = start_hub(entries(), AuthMode::Token, None).await;
    hub.server.sign_in().await;
    let s = &hub.server;
    let key = fx.root.join("cli-key");
    fs::write(&key, issue_token(s, "terminal", None).await).unwrap();
    assert!(remote(&fx, s, &["upgrade", "status"], "").await.is_err());
    let (code, issued) = s
        .post(
            "/api/tokens",
            json!({"name":"ops","days":1,"upgrades":true}),
        )
        .await;
    assert_eq!(code, 201);
    let secret = issued["token"].as_str().unwrap();
    fs::write(&key, secret).unwrap();
    for path in [
        "/api/upgrades/reconcile",
        "/api/cli/machines/desk/providers/gh/login",
        "/api/tokens",
    ] {
        let res = s
            .http
            .post(format!("{}{path}", s.base))
            .bearer_auth(secret)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 401);
    }
    let status = remote(&fx, s, &["upgrade", "status"], "").await.unwrap();
    assert_eq!(status["ready"], false);
    assert!(remote(&fx, s, &["upgrade", "apply"], "").await.is_err());
    assert!(
        remote(&fx, s, &["upgrade", "policy", "manual"], "")
            .await
            .is_err()
    );
    let report = "/api/upgrades/reconcile";
    for bad in [
        json!({"latest":"bad","containers":[]}),
        json!({"latest":"9.0.0","containers":["other"]}),
        json!({"latest":"9.0.0","containers":[],"results":{"desk":"failed"}}),
    ] {
        assert_eq!(s.post(report, bad).await.0, 400);
    }
    let plan = s
        .post(report, json!({"latest":"9.0.0","containers":["desk"]}))
        .await
        .1;
    assert_eq!(plan["ready"], true);
    assert_eq!(plan["machines"][0]["status"], "offline");
    for bad in ["bad", "10.1.2"] {
        assert!(
            remote(&fx, s, &["--machine", "desk", "upgrade", "policy", bad], "")
                .await
                .is_err()
        );
    }
    for p in ["2.0.0", "manual", "auto"] {
        let v = remote(&fx, s, &["--machine", "desk", "upgrade", "policy", p], "")
            .await
            .unwrap();
        assert_eq!(v["machines"][0]["policy"], p);
        let applied = remote(&fx, s, &["--machine", "desk", "upgrade", "apply"], "").await;
        assert_eq!(applied.is_err(), p == "2.0.0");
    }
    let plan = remote(&fx, s, &["upgrade", "apply"], "").await.unwrap();
    assert_eq!(plan["hub"]["status"], "queued");
    assert_eq!(plan["machines"][0]["target"], "9.0.0");
    let v = s
        .post(
            report,
            json!({"latest":"9.0.0","containers":["desk"],"results":{"":"rolled_back"}}),
        )
        .await
        .1;
    assert_eq!(v["hub"]["status"], "rolled_back");
    hub.server.stop().await;
    let hub = hub_at(hub._tmp, entries(), AuthMode::None, None).await;
    assert_eq!(hub.server.get("/api/upgrades").await.1, v);
    hub.server.stop().await;
}

#[tokio::test]
async fn hub_routes_native_web_sign_in_only_to_the_selected_machine() {
    let fx = Fixture::new();
    let hub = start_hub(vec![enrolled("box", MACHINE_TOKEN)], AuthMode::None, None).await;
    let tools = [
        "issue-tracker",
        "gws",
        "gcloud",
        "docker",
        "npm",
        "vercel",
        "amp",
        "fly",
        "aws",
        "airlift",
        "android-fleet",
    ];
    for name in tools {
        let script: &[u8] = match name {
            "issue-tracker" => include_bytes!("fixtures/issue-tracker-gh"),
            _ => include_bytes!("fixtures/tools"),
        };
        write_executable(&fx.root.join(name), script);
    }
    let token = fx.root.join("connect-token");
    fs::write(&token, MACHINE_TOKEN).unwrap();
    let config = fx.root.join("selected.toml");
    fs::write(&config, format!("dashboard.providers = {tools:?}")).unwrap();
    struct Machine(Child);
    impl Drop for Machine {
        fn drop(&mut self) {
            terminate(&mut self.0);
        }
    }
    let machine = Machine(
        spawn_serve(
            &fx,
            &[
                "--hub",
                &hub.connect,
                "--hub-token-file",
                token.to_str().unwrap(),
                "--config",
                config.to_str().unwrap(),
            ],
        )
        .0,
    );
    let online = wait_machine(&hub.server, "box", |m| {
        m["state"] == "online"
            && m["providers"]
                .as_array()
                .is_some_and(|cards| cards.len() == tools.len() && cards.iter().all(idle_check))
    })
    .await;
    for tool in tools {
        let card = provider(&online, tool);
        assert_eq!(card["descriptor"]["supports_usage"], false);
        assert_eq!(
            card["descriptor"]["supports_logout"],
            matches!(tool, "aws" | "airlift" | "android-fleet")
        );
        assert_eq!(
            card["check"]["report"]["status"], "unauthenticated",
            "{card}"
        );
    }
    let (status, snap) = hub
        .server
        .post("/api/machines/box/providers/vercel/login", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["user_code"], "ABCD-EFGH");
    fs::write(fx.home.join("approved-vercel"), "").unwrap();
    wait_machine(&hub.server, "box", |m| {
        provider(m, "vercel")["check"]["report"]["account"]["login"] == "dana"
    })
    .await;

    let (status, snap) = hub
        .server
        .post("/api/machines/box/providers/issue-tracker/login", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{snap}");
    assert_eq!(snap["user_code"], "A1B2-C3D4");
    fs::write(fx.home.join("status"), r#"{"hosts":{"github.com":[{"active":true,"login":"dana","state":"success","scopes":"project","token":"SECRET"}]}}"#).unwrap();
    fs::write(fx.home.join("done"), "").unwrap();
    let approved = wait_machine(&hub.server, "box", |m| {
        provider(m, "issue-tracker")["check"]["report"]["account"]["login"] == "dana"
    })
    .await;
    assert_eq!(provider(&approved, "issue-tracker")["sync_mode"], "none");
    assert!(!approved.to_string().contains("SECRET"));
    drop(machine);
    hub.server.stop().await;
    fx.reap_sessions().await;
}

#[test]
fn every_registered_provider_has_an_embedded_svg_icon() {
    let logos = include_str!("../web/src/lib/providerIcons.ts");
    let registry = agent_auth_cli::providers::ProviderRegistry::new();
    for adapter in registry.all() {
        let id = adapter.id();
        let entry = logos
            .split_once(&format!("{id}:"))
            .or_else(|| logos.split_once(&format!(r#""{id}":"#)))
            .map(|(_, rest)| rest.trim_start());
        assert!(
            entry.is_some_and(|rest| rest.starts_with("'<svg ") || rest.starts_with("\"<svg ")),
            "provider `{id}` must have an embedded SVG icon in dashboard UI PROVIDER_LOGOS"
        );
    }
}

#[tokio::test]
async fn fleet_credential_sync_portable_and_owner_lease() {
    let first = Fixture::new();
    let second = Fixture::new();
    let write_fake_fly = |path: &Path| {
        write_executable(
            path,
            r#"#!/bin/sh
if grep -q "access_token: fly-live-tok" "$HOME/.fly/config.yml" 2>/dev/null; then
  # Like the real CLI, refuse a saved token that has no login date.
  if ! grep -q "^last_login: 2" "$HOME/.fly/config.yml"; then
    printf 'Error: your flyctl session has expired. Run `fly auth login` to log in again\n' >&2
    exit 1
  fi
  printf '{"email":"fly@example.test"}\n'
  exit 0
fi
printf 'Error: not logged in\n' >&2
exit 1
"#,
        );
    };
    let write_fake_claude = |path: &Path| {
        write_executable(
            path,
            r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then
  if grep -q "cl-live-access" "$HOME/.claude/.credentials.json" 2>/dev/null; then
    printf '{"loggedIn":true,"authMethod":"claude.ai","email":"cl@example.test","subscriptionType":"max"}\n'
    exit 0
  fi
  printf '{"loggedIn":false}\n'
  exit 1
fi
exit 1
"#,
        );
    };
    for fx in [&first, &second] {
        write_fake_fly(&fx.root.join("fly"));
        write_fake_claude(&fx.root.join("claude"));
    }
    // Seed authenticated fly + claude credentials on `first`, plus host-specific state on `second`.
    fs::create_dir_all(first.home.join(".fly")).unwrap();
    fs::write(
        first.home.join(".fly/config.yml"),
        "access_token: fly-live-tok\nlast_login: 2026-01-02T03:04:05Z\nwire_guard_state:\n  peer: source-only\n",
    )
    .unwrap();
    fs::create_dir_all(second.home.join(".fly")).unwrap();
    fs::write(
        second.home.join(".fly/config.yml"),
        "wire_guard_state:\n  peer: second-keep\n",
    )
    .unwrap();
    let future_ms = (time::OffsetDateTime::now_utc().unix_timestamp() + 3600) * 1000;
    fs::create_dir_all(first.home.join(".claude")).unwrap();
    fs::write(
        first.home.join(".claude/.credentials.json"),
        serde_json::to_vec(&json!({
            "claudeAiOauth": {
                "accessToken": "cl-live-access",
                "refreshToken": "cl-secret-refresh",
                "expiresAt": future_ms,
                "subscriptionType": "max"
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let make_entry = |name: &str, token: &str| MachineEntry {
        name: name.into(),
        token_sha256: machines::hash_token(token),
    };
    let entries = vec![
        make_entry("one", MACHINE_TOKEN),
        make_entry("two", "other-fixture-token"),
        make_entry("three", "offline-fixture-token"),
    ];
    let hub = hub_at(
        tempfile::tempdir().unwrap(),
        entries.clone(),
        AuthMode::None,
        None,
    )
    .await;

    let attach_sync = async |connect: &str, fx: &Fixture, token: &str| -> Server {
        let link = HubLink::new(&url::Url::parse(connect).unwrap(), token.into()).unwrap();
        let mut bins = BTreeMap::new();
        bins.insert("fly".into(), fx.root.join("fly"));
        bins.insert("claude".into(), fx.root.join("claude"));
        let bound = BoundDashboard::bind(ServeOptions {
            listen: "127.0.0.1:0".parse().unwrap(),
            public_url: Some("https://dash.example.test/".parse().unwrap()),
            token: None,
            hub: Some(link),
            settings: DashboardSettings {
                auth: AuthMode::Token,
                providers: vec!["fly".into(), "claude".into()],
                runtime_dir: fx.rt.clone(),
                worker_exe: PathBuf::from(env!("CARGO_BIN_EXE_agent-auth")),
                provider_home: Some(fx.home.clone()),
                provider_bins: bins,
                fold_home: Some(fx.home.clone()),
            },
        })
        .await
        .unwrap();
        let base = format!("http://{}", bound.state().listen);
        let token = bound.state().token.clone();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(bound.run(async move {
            let _ = rx.await;
        }));
        Server {
            base,
            token,
            cookie: None,
            http: Client::new(),
            stop: Some(tx),
            handle,
        }
    };

    let a = attach_sync(&hub.connect, &first, MACHINE_TOKEN).await;
    let b = attach_sync(&hub.connect, &second, "other-fixture-token").await;

    wait_machine(&hub.server, "one", |m| {
        m["state"] == "online"
            && provider(m, "fly")["check"]["report"]["status"] == "authenticated"
            && provider(m, "claude")["check"]["report"]["status"] == "authenticated"
    })
    .await;
    wait_machine(&hub.server, "two", |m| {
        m["state"] == "online"
            && provider(m, "fly")["check"]["report"]["status"] == "unauthenticated"
            && provider(m, "claude")["check"]["report"]["status"] == "unauthenticated"
    })
    .await;

    // 1. Portable sync: fly one -> two (+ offline three fails gracefully)
    let (status, body) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({ "provider": "fly", "source": "one", "targets": ["two", "three"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "portable");
    assert!(body.get("group").is_none());
    assert_eq!(body["results"]["two"]["status"], "synced");
    assert_eq!(body["results"]["three"]["status"], "failed");
    let second_fly = fs::read_to_string(second.home.join(".fly/config.yml")).unwrap();
    assert!(second_fly.contains("access_token: fly-live-tok"));
    assert!(second_fly.contains("peer: second-keep"));
    assert!(!second_fly.contains("source-only"));
    wait_machine(&hub.server, "two", |m| {
        provider(m, "fly")["check"]["report"]["status"] == "authenticated"
            && provider(m, "fly")["sync_mode"] == "portable"
    })
    .await;

    // 2. Owner-backed lease sync: claude one -> two
    let (status, body) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({ "provider": "claude", "source": "one", "targets": ["two"] }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "lease");
    let group_id = body["group"].as_str().expect("lease group id").to_owned();
    assert_eq!(body["results"]["two"]["status"], "synced");
    // Hub lease file has no secrets
    let lease_file = hub._tmp.path().join(format!("hub/leases/{group_id}.json"));
    let lease_text = fs::read_to_string(&lease_file).unwrap();
    assert!(!lease_text.contains("cl-live-access"));
    assert!(!lease_text.contains("cl-secret-refresh"));
    // Target has access token, no refresh token, and reports fleet_managed: true
    let second_cl = fs::read_to_string(second.home.join(".claude/.credentials.json")).unwrap();
    assert!(second_cl.contains("cl-live-access"));
    assert!(!second_cl.contains("cl-secret-refresh"));
    wait_machine(&hub.server, "two", |m| {
        provider(m, "claude")["check"]["report"]["status"] == "authenticated"
            && provider(m, "claude")["fleet_managed"] == true
            && provider(m, "claude")["sync_mode"] == "lease"
    })
    .await;

    // 3. Error cases: leased host cannot be a lease source; unsupported provider; empty targets
    let (status, err) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({ "provider": "claude", "source": "two", "targets": ["one"] }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["code"], "source_is_leased");

    let (status, err) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({ "provider": "agy", "source": "one", "targets": ["two"] }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "unsupported_sync");

    let (status, err) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({ "provider": "fly", "source": "one", "targets": ["one"] }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid_targets");

    // 4. Hub restart resumes persisted lease group, renews from source, and drops target on local override
    a.stop().await;
    b.stop().await;
    hub.server.stop().await;
    // Rotate access token on source `one`
    fs::write(
        first.home.join(".claude/.credentials.json"),
        serde_json::to_vec(&json!({
            "claudeAiOauth": {
                "accessToken": "cl-live-access-v2",
                "refreshToken": "cl-secret-refresh-2",
                "expiresAt": future_ms + 3_600_000,
                "subscriptionType": "max"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let hub2 = hub_at(hub._tmp, entries, AuthMode::None, None).await;
    let a2 = attach_sync(&hub2.connect, &first, MACHINE_TOKEN).await;
    wait_machine(&hub2.server, "one", |m| m["state"] == "online").await;
    // The target was away while the source's new token was fetched. It gets it on return.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let b2 = attach_sync(&hub2.connect, &second, "other-fixture-token").await;
    wait_until(Duration::from_secs(10), || {
        fs::read_to_string(second.home.join(".claude/.credentials.json"))
            .is_ok_and(|s| s.contains("cl-live-access-v2"))
    })
    .await;
    a2.stop().await;
    b2.stop().await;
    hub2.server.stop().await;
}

#[tokio::test]
async fn fleet_credential_sync_airlift_portable() {
    let first = Fixture::new();
    let second = Fixture::new();
    #[cfg(target_os = "macos")]
    let rel_cfg = "Library/Application Support/airlift/config.toml";
    #[cfg(not(target_os = "macos"))]
    let rel_cfg = ".config/airlift/config.toml";

    let write_fake_airlift = |path: &Path| {
        let script = format!(
            r#"#!/bin/sh
cfg="$HOME/{rel_cfg}"
if [ "$1" = "whoami" ]; then
  if grep -q 'token = "airlift-live-tok"' "$cfg" 2>/dev/null; then
    if [ -f "$HOME/reject-import" ]; then
      printf 'profile=other\napi_url=https://other.example.com\nemail=local@example.test\norg=other\n'
      exit 0
    fi
    printf 'profile=default\napi_url=https://airlift.example.com\nemail=dana@example.test\norg=acme\n'
    exit 0
  fi
  printf 'Error: not authenticated\n' >&2
  exit 1
fi
exit 1
"#
        );
        write_executable(path, script.as_bytes());
    };
    for fx in [&first, &second] {
        write_fake_airlift(&fx.root.join("airlift"));
    }
    let first_cfg = first.home.join(rel_cfg);
    let second_cfg = second.home.join(rel_cfg);
    fs::create_dir_all(first_cfg.parent().unwrap()).unwrap();
    fs::write(
        &first_cfg,
        r#"default_profile = "default"

[profiles.default]
api_url = "https://airlift.example.com"
token = "airlift-live-tok"
org = "acme"
"#,
    )
    .unwrap();
    fs::create_dir_all(second_cfg.parent().unwrap()).unwrap();
    fs::write(
        &second_cfg,
        r#"default_profile = "other"

[profiles.other]
api_url = "https://other.example.com"
token = "other-keep"

[profiles.default]
api_url = "https://old.example.com"
ca_cert = "/target/ca.pem"
"#,
    )
    .unwrap();

    let make_entry = |name: &str, token: &str| MachineEntry {
        name: name.into(),
        token_sha256: machines::hash_token(token),
    };
    let entries = vec![
        make_entry("one", MACHINE_TOKEN),
        make_entry("two", "other-fixture-token"),
    ];
    let hub = hub_at(tempfile::tempdir().unwrap(), entries, AuthMode::None, None).await;
    struct Machine(Child);
    impl Drop for Machine {
        fn drop(&mut self) {
            terminate(&mut self.0);
        }
    }
    let attach = |fx: &Fixture, token: &str| {
        let token_file = fx.root.join("connect-token");
        fs::write(&token_file, token).unwrap();
        let config = fx.root.join("selected.toml");
        fs::write(&config, "dashboard.providers = ['airlift']").unwrap();
        Machine(
            spawn_serve(
                fx,
                &[
                    "--hub",
                    &hub.connect,
                    "--hub-token-file",
                    token_file.to_str().unwrap(),
                    "--config",
                    config.to_str().unwrap(),
                ],
            )
            .0,
        )
    };

    let a = attach(&first, MACHINE_TOKEN);
    let b = attach(&second, "other-fixture-token");
    wait_machine(&hub.server, "one", |m| {
        m["state"] == "online"
            && provider(m, "airlift")["check"]["report"]["status"] == "authenticated"
            && provider(m, "airlift")["sync_mode"] == "portable"
    })
    .await;
    wait_machine(&hub.server, "two", |m| {
        m["state"] == "online"
            && provider(m, "airlift")["check"]["report"]["status"] == "unauthenticated"
    })
    .await;

    let request = json!({ "provider": "airlift", "source": "one", "targets": ["two"] });
    let original = fs::read(&second_cfg).unwrap();
    let reject = second.home.join("reject-import");
    fs::write(&reject, "").unwrap();
    let (status, body) = hub.server.post("/api/fleet/sync", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"]["two"]["status"], "failed");
    assert_eq!(fs::read(&second_cfg).unwrap(), original);
    fs::remove_file(reject).unwrap();

    let (status, body) = hub.server.post("/api/fleet/sync", request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "portable");
    assert_eq!(body["results"]["two"]["status"], "synced");

    let synced_text = fs::read_to_string(&second_cfg).unwrap();
    assert!(synced_text.contains(r#"token = "airlift-live-tok""#));
    assert!(synced_text.contains(r#"token = "other-keep""#));
    assert!(synced_text.contains(r#"ca_cert = "/target/ca.pem""#));
    wait_machine(&hub.server, "two", |m| {
        provider(m, "airlift")["check"]["report"]["status"] == "authenticated"
            && provider(m, "airlift")["sync_mode"] == "portable"
    })
    .await;

    drop((a, b));
    hub.server.stop().await;
}

#[tokio::test]
async fn github_fleet_sync_reconciles_a_failed_status_and_keeps_the_existing_lease() {
    let alice = Fixture::new();
    let bob = Fixture::new();
    let target = Fixture::new();
    for node in [&alice, &bob, &target] {
        write_executable(
            &node.root.join("gh"),
            br#"#!/bin/sh
case "$1 $2" in
  'auth status')
    if [ -f "$HOME/fail-status" ]; then rm "$HOME/fail-status"; exit 2; fi
    if [ ! -f "$HOME/token" ]; then echo '{"hosts":{}}'; exit; fi
    token=$(cat "$HOME/token")
    printf '{"hosts":{"github.com":[{"active":true,"login":"%s","state":"success"}]}}\n' "${token%%:*}";;
  'auth token')
    if [ "$7" != --no-refresh ] && [ -f "$HOME/next-token" ]; then
      if [ -f "$HOME/exported" ]; then mv "$HOME/next-token" "$HOME/token"
      else touch "$HOME/exported"; fi
    fi
    cat "$HOME/token";;
  'auth login')
    read -r token
    printf '%s\n' "$token" > "$HOME/token"
    if [ -f "$HOME/fail-first-login-check" ]; then
      rm "$HOME/fail-first-login-check"
      touch "$HOME/fail-status"
    fi;;
  'api --hostname') printf '%s\n' "${GH_TOKEN%%:*}";;
  *) exit 1;;
esac
"#,
        );
    }
    fs::write(alice.home.join("token"), "alice:initial\n").unwrap();
    fs::write(alice.home.join("next-token"), "alice:renewed\n").unwrap();
    fs::write(bob.home.join("token"), "bob:initial\n").unwrap();
    fs::write(target.home.join("fail-first-login-check"), "").unwrap();
    let hub = start_hub(
        vec![
            enrolled("alice", MACHINE_TOKEN),
            enrolled("bob", "fixture-bob-token"),
            enrolled("target", "fixture-target-token"),
        ],
        AuthMode::None,
        None,
    )
    .await;
    let mut nodes = Vec::new();
    for (node, name, token, state) in [
        (&alice, "alice", MACHINE_TOKEN, "authenticated"),
        (&bob, "bob", "fixture-bob-token", "authenticated"),
        (&target, "target", "fixture-target-token", "unauthenticated"),
    ] {
        nodes.push(
            node.start_selected(AuthMode::Token, Some(link(&hub, token)), vec!["gh".into()])
                .await,
        );
        wait_machine(&hub.server, name, |m| {
            m["state"] == "online" && provider(m, "gh")["check"]["report"]["status"] == state
        })
        .await;
    }

    let (status, partial) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({"provider":"gh","source":"alice","targets":["target"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{partial}");
    let group = partial["group"].as_str().expect("retained lease group");
    assert!(
        partial["results"]["target"]["error"]
            .as_str()
            .unwrap()
            .contains("Delivery unconfirmed")
    );
    assert_eq!(partial["results"]["target"]["confirmation_pending"], true);
    wait_machine(&hub.server, "target", |m| {
        provider(m, "gh")["fleet_managed"] == true
            && fs::read_to_string(target.home.join("token"))
                .is_ok_and(|token| token == "alice:renewed\n")
    })
    .await;

    let (status, denied) = hub
        .server
        .post(
            "/api/fleet/sync",
            json!({"provider":"gh","source":"bob","targets":["target"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert!(denied["group"].is_null());
    let reason = denied["results"]["target"]["error"].as_str().unwrap();
    assert!(reason.contains("already has a GitHub fleet lease"));
    assert_eq!(
        denied["results"]["target"]["recovery_command"],
        "GH_HOST=github.com agent-auth provider login gh --account=alice"
    );
    assert_eq!(
        fs::read_to_string(target.home.join("token")).unwrap(),
        "alice:renewed\n"
    );
    let original =
        fs::read_to_string(hub._tmp.path().join(format!("hub/leases/{group}.json"))).unwrap();
    assert!(original.contains("\"target\""));

    for node in nodes {
        node.stop().await;
    }
    hub.server.stop().await;
}

#[tokio::test]
async fn github_fleet_sync_checks_source_identity_and_recovers_unacknowledged_delivery() {
    use agent_auth_cli::dashboard::wire::{HubMessage, MachineMessage};
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpStream;
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };

    type MachineSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

    async fn next_request(ws: &mut MachineSocket) -> HubMessage {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let message = ws.next().await.unwrap().unwrap();
                if let Message::Text(text) = message {
                    break serde_json::from_str(&text).unwrap();
                }
            }
        })
        .await
        .expect("expected hub request")
    }

    let hub = start_hub(
        vec![
            enrolled("source", MACHINE_TOKEN),
            enrolled("target", "fixture-target-token"),
        ],
        AuthMode::None,
        None,
    )
    .await;
    let ws_url = format!("{}/connect", hub.connect.replace("http://", "ws://"));
    let connect = async |token: &str, login: Option<&str>, github_lease_confirmation: bool| {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (mut ws, _) = connect_async(req).await.unwrap();
        let mut hello = json!({
            "type": "hello", "protocol": 1, "version": "0.0.1", "providers": [{
                "schema_version": SCHEMA_VERSION,
                "descriptor": {
                    "id": "gh", "aliases": [], "binary": "gh", "available": true,
                    "default_method": "device", "supported_methods": ["device"], "supports_logout": true
                },
                "check": {
                    "state": "idle", "checked_at": null, "report": {
                        "schema_version": SCHEMA_VERSION, "provider": "gh",
                        "status": if login.is_some() {"authenticated"} else {"unauthenticated"},
                        "account": login.map(|login| json!({"login": login, "host": "github.com"})),
                        "error": null
                    }
                },
                "session": null, "logout": {"state": "idle", "error": null}, "sync_mode": "lease"
            }]
        });
        if github_lease_confirmation {
            hello["github_lease_confirmation"] = json!(true);
        }
        ws.send(Message::text(hello.to_string())).await.unwrap();
        assert!(matches!(
            next_request(&mut ws).await,
            HubMessage::Welcome { .. }
        ));
        ws
    };
    let answer_export = async |ws: &mut MachineSocket, login: Option<&str>| {
        let HubMessage::ExportCredential { id, provider } = next_request(ws).await else {
            panic!("expected an export request");
        };
        assert_eq!(provider, "gh");
        let reply = MachineMessage::Reply {
            id,
            status: 200,
            body: json!({
                "provider": "gh", "mode": "lease",
                "expires_at": time::OffsetDateTime::now_utc().unix_timestamp() + 3600,
                "payload": {"host": "github.com", "login": login, "token": "fixture-gh-token"}
            }),
        };
        ws.send(Message::text(serde_json::to_string(&reply).unwrap()))
            .await
            .unwrap();
    };
    let mut source = connect(MACHINE_TOKEN, Some("alice"), true).await;
    let mut legacy_target = connect("fixture-target-token", None, false).await;
    let request = json!({
        "provider": "gh", "source": "source", "targets": ["target"],
        "source_account": {"login": "alice", "host": "github.com"}
    });
    let mut stale_request = request.clone();
    stale_request["source_account"]["host"] = json!("other.example.test");
    let (status, error) = hub.server.post("/api/fleet/sync", stale_request).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "source_account_changed");

    // The hub still displays Alice, but the source reports a different live identity.
    let ((status, error), ()) = tokio::join!(
        hub.server.post("/api/fleet/sync", request.clone()),
        answer_export(&mut source, Some("charlie")),
    );
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "source_account_changed");

    // Older source nodes can return a credential without its login.
    let ((status, error), ()) = tokio::join!(
        hub.server.post("/api/fleet/sync", request.clone()),
        answer_export(&mut source, None),
    );
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["error"]["code"], "source_account_unverified");

    let ((status, response), ()) = tokio::join!(
        hub.server.post("/api/fleet/sync", request.clone()),
        answer_export(&mut source, Some("alice")),
    );
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(response["group"].is_null(), "{response}");
    assert!(response["results"]["target"]["confirmation_pending"].is_null());
    assert_eq!(
        response["results"]["target"]["error"],
        "Update agent-auth on the target machine before starting a GitHub fleet lease."
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), legacy_target.next())
            .await
            .is_err()
    );
    legacy_target.close(None).await.unwrap();
    let mut target = connect("fixture-target-token", None, true).await;

    let target_delivery = async {
        let HubMessage::ImportCredential {
            bundle,
            group: Some(group),
            renew: false,
            ..
        } = next_request(&mut target).await
        else {
            panic!("expected an initial lease");
        };
        assert_eq!(bundle.payload["login"], "alice");
        let lease_path = hub._tmp.path().join(format!("hub/leases/{group}.json"));
        let reservation = fs::read_to_string(&lease_path).expect("lease reserved before delivery");
        assert!(!reservation.contains("fixture-gh-token"));
        target.close(None).await.unwrap();
        group
    };
    let ((status, response), (), group) = tokio::join!(
        hub.server.post("/api/fleet/sync", request),
        answer_export(&mut source, Some("alice")),
        target_delivery,
    );
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["group"], group);
    assert_eq!(response["results"]["target"]["status"], "failed");
    assert!(
        response["results"]["target"]["error"]
            .as_str()
            .unwrap()
            .contains("Delivery unconfirmed")
    );
    assert_eq!(response["results"]["target"]["confirmation_pending"], true);

    let mut target = connect("fixture-target-token", Some("alice"), true).await;
    let accept_renewal = async {
        let HubMessage::ImportCredential {
            id,
            group: renewed,
            renew: true,
            ..
        } = next_request(&mut target).await
        else {
            panic!("expected a renewal of the initial group");
        };
        assert_eq!(renewed.as_deref(), Some(group.as_str()));
        target
            .send(Message::text(
                serde_json::to_string(&MachineMessage::Reply {
                    id,
                    status: 200,
                    body: Value::Null,
                })
                .unwrap(),
            ))
            .await
            .unwrap();
    };
    tokio::join!(answer_export(&mut source, Some("alice")), accept_renewal);
    target.close(None).await.unwrap();
    source.close(None).await.unwrap();
    hub.server.stop().await;
}
