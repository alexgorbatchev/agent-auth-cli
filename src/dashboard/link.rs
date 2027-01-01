//! The machine side of the hub connection: dial out to the hub, report provider cards, and run the
//! requests the hub forwards against this machine's dashboard.

use crate::{
    dashboard::{
        state::Dashboard,
        wire::{
            CONNECT_PATH, HubMessage, IDLE_TIMEOUT, LINK_PROTOCOL, MAX_MESSAGE_BYTES,
            MachineMessage, PING_INTERVAL,
        },
    },
    error::{AuthError, Result},
};
use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{fmt, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc, watch},
    task::JoinSet,
    time::{Instant, interval_at, sleep},
};
use tokio_tungstenite::tungstenite::{
    self, Message, client::IntoClientRequest, protocol::WebSocketConfig,
};
use tower::ServiceExt;
use url::Url;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Where and how this machine connects to a hub.
#[derive(Clone)]
pub struct HubLink {
    base: String,
    connect_url: String,
    token: String,
    pub display_name: Option<String>,
}

impl fmt::Debug for HubLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubLink")
            .field("base", &self.base)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl HubLink {
    /// Accept an `https://` hub URL, or `http://` only on a loopback host (for example an SSH
    /// tunnel), because sign-in codes travel over this connection.
    pub fn new(url: &Url, token: String) -> Result<Self> {
        let loopback = match url.host() {
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
            Some(url::Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
            None => false,
        };
        let scheme = match url.scheme() {
            "https" => "wss",
            "http" if loopback => "ws",
            _ => {
                return Err(AuthError::Usage(format!(
                    "--hub must be an https:// URL (http:// only for a loopback host), got {url}"
                )));
            }
        };
        if url.query().is_some() || url.fragment().is_some() || !url.username().is_empty() {
            return Err(AuthError::Usage(format!(
                "--hub must not carry credentials, a query or a fragment, got {url}"
            )));
        }
        let base = url.as_str().trim_end_matches('/').to_owned();
        let rest = &base[url.scheme().len()..];
        Ok(Self {
            connect_url: format!("{scheme}{rest}{CONNECT_PATH}"),
            base,
            token,
            display_name: None,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }
}

/// Keep a connection to the hub open until shutdown, reconnecting with backoff.
pub async fn run(
    link: HubLink,
    dashboard: Arc<Dashboard>,
    api: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut backoff = MIN_BACKOFF;
    loop {
        if *shutdown.borrow() {
            return;
        }
        let mut welcomed = false;
        let outcome = tokio::select! {
            outcome = session(&link, &dashboard, &api, &mut welcomed) => outcome,
            _ = shutdown.wait_for(|stop| *stop) => return,
        };
        if welcomed {
            backoff = MIN_BACKOFF;
        }
        let reason = outcome.err().unwrap_or_else(|| "connection closed".into());
        eprintln!(
            "[hub] {}: {reason}; retrying in {}s",
            link.base,
            backoff.as_secs()
        );
        tokio::select! {
            _ = sleep(backoff) => {}
            _ = shutdown.wait_for(|stop| *stop) => return,
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

fn describe(err: &tungstenite::Error) -> String {
    match err {
        tungstenite::Error::Http(response) if response.status() == StatusCode::UNAUTHORIZED => {
            "the hub rejected this machine's token; check that the hub's machines file lists it"
                .into()
        }
        tungstenite::Error::Http(response) => {
            format!(
                "the hub refused the connection (HTTP {})",
                response.status()
            )
        }
        other => other.to_string(),
    }
}

fn frame(msg: &MachineMessage) -> Message {
    Message::text(serde_json::to_string(msg).unwrap_or_default())
}

/// One connection: hello, then forward card events and run hub requests until it drops.
async fn session(
    link: &HubLink,
    dashboard: &Arc<Dashboard>,
    api: &Router,
    welcomed: &mut bool,
) -> std::result::Result<(), String> {
    let mut request = link
        .connect_url
        .as_str()
        .into_client_request()
        .map_err(|err| describe(&err))?;
    let bearer = format!("Bearer {}", link.token)
        .parse()
        .map_err(|_| "the hub token contains characters a header cannot carry".to_owned())?;
    request.headers_mut().insert(header::AUTHORIZATION, bearer);
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let connect = tokio_tungstenite::connect_async_with_config(request, Some(config), false);
    let (socket, _) = tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| "timed out connecting".to_owned())?
        .map_err(|err| describe(&err))?;
    let (mut sink, mut stream) = socket.split();

    let (providers, mut events) = dashboard.subscribe_with_snapshot();
    let hello = MachineMessage::Hello {
        ssh_enabled: crate::ssh::Agent::open(true).is_ok(),
        github_lease_confirmation: true,
        protocol: LINK_PROTOCOL,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        display_name: link.display_name.clone(),
        providers,
    };
    sink.send(frame(&hello))
        .await
        .map_err(|err| describe(&err))?;

    let (replies_tx, mut replies) = mpsc::channel::<MachineMessage>(64);
    let mut requests = JoinSet::new();
    let mut ping = interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    let mut last_heard = Instant::now();
    let mut supports_github_lease_confirmation = false;
    loop {
        let outgoing = tokio::select! {
            incoming = stream.next() => {
                last_heard = Instant::now();
                match incoming {
                    None => return Err("the hub closed the connection".into()),
                    Some(Err(err)) => return Err(describe(&err)),
                    Some(Ok(Message::Close(close))) => {
                        let reason = close.map(|c| c.reason.to_string()).unwrap_or_default();
                        return Err(if reason.is_empty() {
                            "the hub closed the connection".into()
                        } else {
                            format!("the hub closed the connection: {reason}")
                        });
                    }
                    Some(Ok(Message::Text(text))) => match serde_json::from_str::<HubMessage>(&text) {
                        Ok(HubMessage::Welcome { name, github_lease_confirmation }) => {
                            *welcomed = true;
                            supports_github_lease_confirmation = github_lease_confirmation;
                            if let Some(dir) = supervisor_dir() {
                                let _ = std::fs::write(dir.join("connected"), env!("CARGO_PKG_VERSION"));
                            }
                            eprintln!("[hub] connected to {} as {name}", link.base);
                            None
                        }
                        Ok(HubMessage::CodexGrant { id, grant, renew }) => {
                            let dashboard = dashboard.clone();
                            let tx = replies_tx.clone();
                            requests.spawn(async move {
                                let status = dashboard.accept_grant(grant, renew).await;
                                let _ = tx.send(MachineMessage::Reply { id, status, body: Value::Null }).await;
                            });
                            None
                        }
                        Ok(HubMessage::ExportCredential { id, provider }) => {
                            let dashboard = dashboard.clone();
                            let tx = replies_tx.clone();
                            requests.spawn(async move {
                                let (status, body) = dashboard.export_credential(&provider).await;
                                let _ = tx.send(MachineMessage::Reply { id, status, body }).await;
                            });
                            None
                        }
                        Ok(HubMessage::ImportCredential { id, bundle, group, renew }) => {
                            let github = bundle.provider == "gh";
                            if github && !renew && !supports_github_lease_confirmation {
                                let (status, body) = super::wire::github_lease_upgrade_required("hub");
                                Some(MachineMessage::Reply { id, status, body })
                            } else {
                                let target = dashboard.clone();
                                let tx = replies_tx.clone();
                                let import = async move {
                                    let (status, body) = target.import_credential(bundle, group, renew).await;
                                    let _ = tx.send(MachineMessage::Reply { id, status, body }).await;
                                };
                                if github {
                                    // The native write can outlive this socket. Finish recording
                                    // ownership and restoring the selection after a disconnect.
                                    dashboard.spawn_job(import);
                                } else {
                                    requests.spawn(import);
                                }
                                None
                            }
                        }
                        Ok(HubMessage::Request { id, method, path, body }) => {
                            if method == "UPGRADE" && path.is_empty() {
                                let dir = supervisor_dir();
                                let status = queue_upgrade(dir.as_deref(), &body, &dashboard.cards());
                                let _ = replies_tx.try_send(MachineMessage::Reply { id, status, body: Value::Null });
                                continue;
                            }
                            let api = api.clone();
                            let tx = replies_tx.clone();
                            requests.spawn(async move {
                                let (status, body) = forward(api, &method, &path, body).await;
                                let _ = tx.send(MachineMessage::Reply { id, status, body }).await;
                            });
                            None
                        }
                        Err(_) => None,
                    },
                    Some(Ok(_)) => None,
                }
            }
            event = events.recv() => match event {
                Ok(card) => Some(MachineMessage::Card { card: Box::new(card) }),
                // Missed events: send every card again so the hub catches up.
                Err(RecvError::Lagged(_)) => {
                    let (providers, receiver) = dashboard.subscribe_with_snapshot();
                    events = receiver;
                    Some(MachineMessage::Hello {
                        ssh_enabled: crate::ssh::Agent::open(true).is_ok(),
                        github_lease_confirmation: true,
                        protocol: LINK_PROTOCOL,
                        version: env!("CARGO_PKG_VERSION").to_owned(),
                        display_name: link.display_name.clone(),
                        providers,
                    })
                }
                Err(RecvError::Closed) => return Ok(()),
            },
            Some(reply) = replies.recv() => Some(reply),
            _ = ping.tick() => {
                if last_heard.elapsed() > IDLE_TIMEOUT {
                    return Err("the hub stopped answering".into());
                }
                sink.send(Message::Ping(Vec::new().into()))
                    .await
                    .map_err(|err| describe(&err))?;
                None
            }
        };
        if let Some(msg) = outgoing {
            sink.send(frame(&msg)).await.map_err(|err| describe(&err))?;
        }
        while requests.try_join_next().is_some() {}
    }
}

/// Run one forwarded request against the dashboard's action routes.
async fn forward(api: Router, method: &str, path: &str, body: Value) -> (u16, Value) {
    let refuse = |status: StatusCode| {
        let err = crate::dashboard::api::ApiError::not_found();
        (
            status.as_u16(),
            serde_json::to_value(*err.body).unwrap_or(Value::Null),
        )
    };
    if method != Method::POST.as_str() || !path.starts_with("/api/") {
        return refuse(StatusCode::NOT_FOUND);
    }
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap_or_default()));
    let Ok(request) = request else {
        return refuse(StatusCode::NOT_FOUND);
    };
    let response = match api.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_MESSAGE_BYTES)
        .await
        .unwrap_or_default();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, body)
}

fn supervisor_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("AGENT_AUTH_UPGRADE_DIR")
        .map(std::path::PathBuf::from)
        .filter(|d| d.is_absolute())
}

fn queue_upgrade(
    dir: Option<&std::path::Path>,
    body: &Value,
    cards: &[super::api::ProviderCard],
) -> u16 {
    use super::hub::upgrades::{busy, version};
    let Some(dir) = dir.filter(|d| d.is_absolute()) else {
        return 404;
    };
    let Some(target) = body
        .as_str()
        .filter(|s| version(s) > version(env!("CARGO_PKG_VERSION")))
    else {
        return 400;
    };
    if busy(cards) {
        return 423;
    }
    let result = std::fs::read_to_string(dir.join("result")).unwrap_or_default();
    if result == format!("rolled_back {target}") {
        let _ = std::fs::remove_file(dir.join("result"));
        return 409;
    }
    // Staging can take minutes. Require a fresh idle check and unchanged policy before swapping.
    let staged = std::fs::read_to_string(dir.join("staged")).unwrap_or_default();
    let message = if staged == target {
        "install"
    } else {
        "request"
    };
    if super::tokens::save(&dir.join(message), body).is_err()
        || result == format!("failed {target}")
    {
        return 422;
    }
    202
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn github_renewal_restores_selection_after_the_hub_disconnects() {
        use crate::dashboard::{
            api::ProviderCard,
            runtime::AuthMode,
            state::DashboardSettings,
            sync::{CredentialBundle, SyncMode},
        };
        use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};
        use tokio::net::TcpListener;
        use tokio::sync::broadcast;

        let temp = tempfile::Builder::new()
            .prefix("aa-link-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = temp.path();
        let gh = home.join("gh");
        fs::write(&gh, r#"#!/bin/sh
case "$1 $2" in
  "auth status")
    if [ ! -f "$HOME/token" ]; then echo '{"hosts":{}}'; exit 0; fi
    if [ "$(cat "$HOME/active")" = octo ]; then octo=true; bob=false; else octo=false; bob=true; fi
    printf '{"hosts":{"github.com":[{"login":"octo","state":"success","scopes":"project","active":%s},{"login":"bob","state":"success","scopes":"project","active":%s}]}}\n' "$octo" "$bob" ;;
  "auth token")
    if [ "$6" = bob ]; then echo fixture-bob; else cat "$HOME/token"; fi ;;
  "api --hostname") echo octo ;;
  "auth login")
    read -r token
    printf '%s' "$token" > "$HOME/token"
    printf octo > "$HOME/active"
    if [ "$token" = fixture-new ]; then
      touch "$HOME/written"
      while [ ! -f "$HOME/release" ]; do sleep 0.02; done
    fi ;;
  "auth switch")
    if [ -f "$HOME/fail-restore" ]; then rm "$HOME/fail-restore"; exit 1; fi
    printf '%s' "$6" > "$HOME/active" ;;
  *) exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        let dashboard = Dashboard::new(DashboardSettings {
            auth: AuthMode::None,
            providers: vec!["gh".into(), "issue-tracker".into()],
            runtime_dir: home.join("rt"),
            worker_exe: "/bin/true".into(),
            provider_home: Some(home.to_owned()),
            provider_bins: BTreeMap::from([
                ("gh".into(), gh.clone()),
                ("issue-tracker".into(), gh),
            ]),
            fold_home: None,
        })
        .unwrap();
        let bundle = |token| CredentialBundle {
            provider: "gh".into(),
            mode: SyncMode::Lease,
            expires_at: None,
            payload: serde_json::json!({"host":"github.com","token":token}),
        };
        let group = Some("fixture-group".to_owned());
        assert_eq!(
            dashboard
                .import_credential(bundle("fixture-old"), group.clone(), false)
                .await
                .0,
            200
        );
        fs::write(home.join("active"), "bob").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let link = HubLink::new(&url, "fixture-link".into()).unwrap();
        let mut welcomed = false;
        let api = Router::new();
        let disconnect = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            assert!(matches!(socket.next().await, Some(Ok(Message::Text(_)))));
            socket
                .send(Message::text(r#"{"type":"welcome","name":"target"}"#))
                .await
                .unwrap();
            let initial = HubMessage::ImportCredential {
                id: 0,
                bundle: bundle("fixture-initial"),
                group: Some("other-fixture-group".into()),
                renew: false,
            };
            socket
                .send(Message::text(serde_json::to_string(&initial).unwrap()))
                .await
                .unwrap();
            loop {
                let received = socket.next().await.unwrap().unwrap();
                let Ok(MachineMessage::Reply { id, status, body }) =
                    serde_json::from_str(received.to_text().unwrap())
                else {
                    continue;
                };
                assert_eq!(id, 0);
                assert_eq!(status, 409);
                assert_eq!(body["error"]["code"], "github_lease_update_required");
                assert_eq!(
                    fs::read_to_string(home.join("token")).unwrap(),
                    "fixture-old"
                );
                break;
            }
            let renew = HubMessage::ImportCredential {
                id: 1,
                bundle: bundle("fixture-new"),
                group: group.clone(),
                renew: true,
            };
            socket
                .send(Message::text(serde_json::to_string(&renew).unwrap()))
                .await
                .unwrap();
            while !home.join("written").exists() {
                sleep(Duration::from_millis(10)).await;
            }
            socket.close(None).await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            let (outcome, ()) =
                tokio::join!(session(&link, &dashboard, &api, &mut welcomed), disconnect);
            assert!(outcome.is_err());
        })
        .await
        .unwrap();

        fs::write(home.join("release"), "").unwrap();
        let mut events = dashboard.subscribe();
        let wait_for_tracker =
            |login: &'static str, mut events: broadcast::Receiver<ProviderCard>| async move {
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        let card = events.recv().await.unwrap();
                        if card.descriptor.id == "issue-tracker"
                            && card
                                .check
                                .report
                                .and_then(|report| report.account)
                                .and_then(|account| account.login)
                                .as_deref()
                                == Some(login)
                        {
                            break;
                        }
                    }
                })
                .await
                .unwrap();
                events
            };
        events = wait_for_tracker("bob", events).await;
        assert_eq!(fs::read_to_string(home.join("active")).unwrap(), "bob");
        fs::write(home.join("fail-restore"), "").unwrap();
        assert_eq!(
            dashboard
                .import_credential(bundle("fixture-retry"), group.clone(), true)
                .await
                .0,
            422
        );
        events = wait_for_tracker("octo", events).await;
        assert_eq!(
            dashboard
                .import_credential(bundle("fixture-retry"), group, true)
                .await
                .0,
            200
        );
        wait_for_tracker("bob", events).await;
        dashboard.stop().await;
    }

    #[test]
    fn supervisor_queue_requires_fresh_version_and_handles_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let send = |v| queue_upgrade(Some(path), &serde_json::json!(v), &[]);
        assert_eq!(queue_upgrade(None, &Value::Null, &[]), 404);
        for v in ["0.0.1", "9.2.3.4", "9.01.0", "9.1.2-beta", "9.1.2/abc"] {
            assert_eq!(send(v), 400);
        }
        assert_eq!(send("9.1.2"), 202);
        assert_eq!(
            std::fs::read_to_string(path.join("request"))
                .unwrap()
                .trim(),
            "\"9.1.2\""
        );
        for (result, code) in [("failed", 422), ("rolled_back", 409)] {
            std::fs::write(path.join("result"), format!("{result} 9.1.2")).unwrap();
            assert_eq!(send("9.1.2"), code);
        }
        assert_eq!(send("9.1.2"), 202);
    }

    #[test]
    fn hub_urls_need_tls_unless_loopback() {
        let link = |s: &str| HubLink::new(&Url::parse(s).unwrap(), "t".into());
        let ok = link("https://hub.example.test/").unwrap();
        assert_eq!(ok.base_url(), "https://hub.example.test");
        assert_eq!(ok.connect_url, "wss://hub.example.test/connect");
        let nested = link("https://example.test/agent-auth/").unwrap();
        assert_eq!(nested.connect_url, "wss://example.test/agent-auth/connect");
        for loopback in [
            "http://127.0.0.1:7881",
            "http://localhost:7881",
            "http://[::1]:7881",
        ] {
            assert!(
                link(loopback).unwrap().connect_url.starts_with("ws://"),
                "{loopback}"
            );
        }
        for bad in [
            "http://hub.example.test",
            "ftp://hub.example.test",
            "https://hub.example.test/?a=1",
            "https://user@hub.example.test",
        ] {
            assert_eq!(link(bad).unwrap_err().code(), "invalid_arguments", "{bad}");
        }
        assert!(!format!("{ok:?}").contains("\"t\""));
    }
}
