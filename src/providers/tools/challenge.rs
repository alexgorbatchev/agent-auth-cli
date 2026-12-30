use super::*;
use crate::protocol::ExpectedInput;
use crate::providers::{codex, extract_https_url};
use url::Url;

fn param(url: &Url, key: &str) -> Option<String> {
    let mut matches = url.query_pairs().filter(|(k, _)| k == key);
    let value = matches.next()?.1.into_owned();
    (!value.is_empty() && matches.next().is_none()).then_some(value)
}

fn npm_login(url: &Url) -> bool {
    let next = param(url, "next");
    let path = match url.path() {
        "/login" if url.query_pairs().count() == 1 => next.as_deref().unwrap_or_default(),
        path if url.query().is_none() => path,
        _ => return false,
    };
    path.strip_prefix("/login/cli/").is_some_and(|id| {
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    })
}

fn valid_code(s: &str) -> bool {
    (6..=16).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

fn aws_signin_host(host: &str) -> bool {
    host == "signin.aws.amazon.com"
        || host
            .strip_suffix(".signin.aws.amazon.com")
            .is_some_and(|region| {
                !region.is_empty()
                    && region
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
}

impl Tool {
    pub(super) async fn challenge(self, term: &Terminal) -> Result<AuthChallenge> {
        let mut text = String::new();
        while term.read(&mut text).await? {
            let plain = strip_ansi(&text);
            if let Some(err) = super::super::authorization_error(self.id(), &plain) {
                return Err(err);
            }
            if plain.contains("Username:")
                || plain.contains("Password:")
                || plain.contains("Enter password")
            {
                return Err(self.fail(
                    FailureReason::Configuration,
                    "The CLI requested a password. Use a CLI version supporting web sign-in.",
                ));
            }
            // Never return a partially read URL, even when its prefix is already valid.
            for line in plain
                .split_inclusive(['\n', '\r'])
                .filter(|l| l.ends_with(['\n', '\r']))
            {
                if let Some(url) = extract_https_url(line).and_then(|s| Url::parse(&s).ok())
                    && let Some(challenge) = self.parse(&url, &plain)
                {
                    return Ok(challenge);
                }
            }
        }
        let message = match self {
            Self::Gws => {
                "No Google Workspace sign-in link. Configure the OAuth client with gws auth setup first."
            }
            Self::Docker => {
                "No Docker Hub device code. Check existing credentials and Docker CLI support."
            }
            _ => {
                "The CLI did not provide a supported authorization link. Check the installed version and native sign-in status."
            }
        };
        Err(self.fail(FailureReason::AuthorizationFailed, message))
    }

    fn parse(self, url: &Url, text: &str) -> Option<AuthChallenge> {
        if url.scheme() != "https"
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let host = url.host_str()?;
        let path = url.path();
        let mut user_code = None;
        let mut callback_origin = None;
        let (kind, prompt) = match self {
            Self::Gws | Self::Gcloud
                if host == "accounts.google.com"
                    && matches!(path, "/o/oauth2/auth" | "/o/oauth2/v2/auth")
                    && param(url, "response_type")? == "code" =>
            {
                if self == Self::Gws {
                    let target = Url::parse(&param(url, "redirect_uri")?).ok()?;
                    if url.query_pairs().any(|(k, _)| k == "state") && param(url, "state").is_none()
                    {
                        return None;
                    }
                    if target.scheme() != "http"
                        || !matches!(target.host_str()?, "localhost" | "127.0.0.1")
                        || target.port()? < 1024
                        || !target.username().is_empty()
                        || target.password().is_some()
                        || target.query().is_some()
                        || target.fragment().is_some()
                        || !matches!(target.path(), "/" | "/callback" | "/oauth2callback")
                    {
                        return None;
                    }
                    callback_origin = Some(target.into());
                    (
                        ExpectedInputKind::CallbackUrlOptional,
                        "Approve Google Workspace access. If the local page cannot load, paste its full callback URL.",
                    )
                } else {
                    (
                        ExpectedInputKind::Code,
                        "Approve Google Cloud access, then submit the verification code.",
                    )
                }
            }
            Self::Docker
                if matches!(
                    (host, path),
                    ("login.docker.com", "/activate") | ("hub.docker.com", "/login/device")
                ) =>
            {
                let code = text
                    .lines()
                    .find_map(|l| l.split_once("confirmation code is:").map(|(_, s)| s.trim()))?;
                if !valid_code(code) {
                    return None;
                }
                user_code = Some(code.into());
                (
                    ExpectedInputKind::None,
                    "Enter the device code on Docker Hub and approve access.",
                )
            }
            Self::Vercel | Self::Amp
                if matches!(
                    (self, host, path),
                    (Self::Vercel, "vercel.com", "/oauth/device" | "/device")
                        | (Self::Amp, "ampcode.com", "/auth/cli/device")
                ) =>
            {
                let code = param(url, "user_code")?;
                if !valid_code(&code) {
                    return None;
                }
                user_code = Some(code);
                (
                    ExpectedInputKind::None,
                    "Check the device code and approve sign-in in your browser.",
                )
            }
            Self::Npm if matches!(host, "www.npmjs.com" | "npmjs.com") && npm_login(url) => (
                ExpectedInputKind::None,
                "Approve npm sign-in in your browser, then wait.",
            ),
            Self::Fly if host == "fly.io" && path.starts_with("/app/auth/") => (
                ExpectedInputKind::Code,
                "Fly.io clears saved WireGuard peers and per-login settings on sign-in. Approve and paste the one-time code to continue.",
            ),
            Self::Aws
                if aws_signin_host(host)
                    && path == "/v1/authorize"
                    && param(url, "response_type")? == "code" =>
            {
                (
                    ExpectedInputKind::Code,
                    "Approve AWS sign-in in your browser, then paste the authorization code.",
                )
            }
            Self::AndroidFleet if host.contains('.') && path == "/" => {
                let code = param(url, "code").filter(|c| valid_code(c))?;
                user_code = Some(code);
                (
                    ExpectedInputKind::None,
                    "Check the device code and approve the android-fleet sign-in in your browser.",
                )
            }
            Self::Airlift if host.contains('.') && path == "/device" => {
                let code = param(url, "code")?;
                if !valid_code(&code) {
                    return None;
                }
                if let Some(expected) = text
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("user_code=").map(str::trim))
                    && expected != code
                {
                    return None;
                }
                user_code = Some(code);
                (
                    ExpectedInputKind::None,
                    "Check the device code and approve Airlift sign-in in your browser.",
                )
            }
            _ => return None,
        };
        Some(AuthChallenge {
            auth_url: url.to_string(),
            user_code,
            callback_origin,
            expected_input: ExpectedInput {
                kind,
                required: kind == ExpectedInputKind::Code,
                prompt: prompt.into(),
            },
        })
    }
}

pub(super) async fn callback(challenge: &AuthChallenge, input: &str) -> Result<()> {
    let invalid = || {
        AuthError::InvalidInput(
            "Paste the complete Google Workspace loopback callback for this session.".into(),
        )
    };
    let origin = challenge.callback_origin.as_deref().ok_or_else(invalid)?;
    let url = codex::validate_codex_callback_url(input, origin).map_err(|_| invalid())?;
    let auth = Url::parse(&challenge.auth_url).map_err(|_| invalid())?;
    if url.fragment().is_some()
        || param(&url, "code").is_none()
        || url.query_pairs().any(|(k, _)| k == "error")
        || param(&auth, "state") != param(&url, "state")
        || url.query_pairs().filter(|(k, _)| k == "state").count() > 1
    {
        return Err(invalid());
    }
    codex::replay_local_callback(&url, "gws").await
}
