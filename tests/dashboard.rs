use agent_auth_cli::{
    cli::{self, Environment},
    dashboard::{AuthMode, BoundDashboard, DashboardSettings, ServeOptions, runtime},
    protocol::SCHEMA_VERSION,
    session::{client, store},
};
use cli_command_kit::Mode;
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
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
    if os.path.exists(state):
        sys.stdout.write(open(state).read())
    else:
        sys.stdout.write('{"loggedIn":false,"authMethod":"none"}')
    sys.exit(0)

if args[:2] == ["auth", "logout"]:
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
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o755)
        .open(&path)
        .unwrap();
    f.write_all(script.as_bytes()).unwrap();
    path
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
        let bound = BoundDashboard::bind(ServeOptions {
            listen: "127.0.0.1:0".parse().unwrap(),
            public_url: Some("https://dash.example.test/".parse().unwrap()),
            token: None,
            settings: DashboardSettings {
                auth,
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
        let mut req = self
            .http
            .post(format!("{}{path}", self.base))
            .header(header::ORIGIN, &self.base)
            .json(&body);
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
    let html = page.text().await.unwrap();
    assert!(html.contains("agent-auth dashboard"));

    // Every font the page references is embedded, served without the access cookie, and allowed
    // by the page's font-src.
    let fonts: Vec<&str> = html
        .split("url(\"/fonts/")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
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
    assert_eq!(ids, ["codex", "claude", "agy"]);

    let (status, body) = server.get("/api/unknown").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");

    // Missing provider binaries surface as error reports, never as real CLI runs.
    let codex = server.wait_card("codex", idle_check).await;
    assert_eq!(codex["check"]["report"]["status"], "error");
    assert_eq!(
        codex["check"]["report"]["error"]["code"],
        "provider_not_found"
    );
    assert_eq!(codex["descriptor"]["available"], false);

    let (status, body) = server.post("/api/check", json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["schema_version"], SCHEMA_VERSION);
    assert_eq!(body["providers"].as_array().unwrap().len(), 3);

    let (status, body) = server
        .post("/api/providers/antigravity/check", json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["descriptor"]["id"], "agy");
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
    server.wait_card("claude", idle_check).await;
    let (mut events, sse) = server.events().await;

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
        settings: DashboardSettings {
            auth: AuthMode::Token,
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

fn spawn_serve(fx: &Fixture, extra: &[&str]) -> (Child, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-auth"))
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
