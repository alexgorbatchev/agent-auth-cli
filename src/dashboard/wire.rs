//! Messages exchanged over the WebSocket between a machine's dashboard and the hub.
//!
//! The machine dials out; the hub never connects to machines. Every message is one JSON text frame.

use crate::dashboard::api::ProviderCard;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

/// Version of this message set. The hub refuses machines that speak a different one.
pub const LINK_PROTOCOL: u32 = 1;
/// Path of the machine connection on the hub's connector listener.
pub const CONNECT_PATH: &str = "/connect";
/// Largest frame either side accepts.
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;
/// How often the machine pings the hub. Proxies close WebSockets that stay idle for long.
pub const PING_INTERVAL: Duration = Duration::from_secs(30);
/// How long either side waits without receiving anything before dropping the connection.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(75);
/// How long the hub waits for a machine to answer a forwarded request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);

/// Machine to hub.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MachineMessage {
    /// First message after connecting: the machine's version and every provider card.
    Hello {
        protocol: u32,
        #[serde(default)]
        ssh_enabled: bool,
        #[serde(default)]
        github_lease_confirmation: bool,
        version: String,
        #[serde(default)]
        display_name: Option<String>,
        providers: Vec<ProviderCard>,
    },
    /// One provider card changed.
    Card { card: Box<ProviderCard> },
    /// The answer to a forwarded request.
    Reply { id: u64, status: u16, body: Value },
}

/// Hub to machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubMessage {
    /// Private delivery over the enrolled connection. Never an HTTP action.
    CodexGrant {
        id: u64,
        grant: super::lease::Grant,
        renew: bool,
    },
    /// Export credentials for a portable or owner-leased provider. Never an HTTP action.
    ExportCredential { id: u64, provider: String },
    /// Import credentials pushed over the enrolled connection. Never an HTTP action.
    ImportCredential {
        id: u64,
        bundle: super::sync::CredentialBundle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
        #[serde(default)]
        renew: bool,
    },
    /// The hub accepted the machine under this name.
    Welcome {
        name: String,
        #[serde(default)]
        github_lease_confirmation: bool,
    },
    /// Run one dashboard API request on the machine, for example `POST /api/providers/codex/login`.
    Request {
        id: u64,
        method: String,
        path: String,
        body: Value,
    },
}

/// Both peers must understand interrupted GitHub delivery before an initial native write.
pub(super) fn github_lease_upgrade_required(peer: &str) -> (u16, Value) {
    let err = super::api::ApiError::new(
        axum::http::StatusCode::CONFLICT,
        "github_lease_update_required",
        format!("Update agent-auth on the {peer} before starting a GitHub fleet lease."),
    );
    (err.status.as_u16(), serde_json::json!(err.body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_use_a_type_tag() {
        let msg = HubMessage::Request {
            id: 7,
            method: "POST".into(),
            path: "/api/check".into(),
            body: serde_json::json!({}),
        };
        let text = serde_json::to_string(&msg).unwrap();
        assert!(text.starts_with(r#"{"type":"request","id":7"#), "{text}");
        assert_eq!(serde_json::from_str::<HubMessage>(&text).unwrap(), msg);

        let reply: MachineMessage =
            serde_json::from_str(r#"{"type":"reply","id":7,"status":202,"body":null}"#).unwrap();
        assert_eq!(
            reply,
            MachineMessage::Reply {
                id: 7,
                status: 202,
                body: Value::Null
            }
        );
        assert!(serde_json::from_str::<MachineMessage>(r#"{"type":"bogus"}"#).is_err());
    }
}
