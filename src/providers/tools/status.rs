use super::*;
use crate::protocol::{AccountIdentity, CredentialType, ErrorDetail};
use serde_json::Value;

pub(super) enum AccountStatus {
    Authenticated(AccountInfo),
    Unauthenticated(Option<ErrorDetail>),
}

fn identity(value: &str) -> Option<AccountIdentity> {
    let s = value.trim();
    if s.is_empty() || s.len() > 254 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if let Some((name, host)) = s.split_once('@') {
        if !name.is_empty() && host.contains('.') && !host.contains('@') {
            return Some(AccountIdentity::Email(s.into()));
        }
    } else if s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Some(AccountIdentity::Login(s.into()));
    }
    None
}

impl Tool {
    fn status_args(self) -> &'static [&'static str] {
        match self {
            Self::Gws => &["auth", "status"],
            Self::Gcloud => &["auth", "list", "--filter=status:ACTIVE", "--format=json"],
            Self::Docker => &["info"],
            Self::Npm => &["whoami", "--registry=https://registry.npmjs.org/"],
            Self::Vercel => &["whoami"],
            Self::Amp => &["account", "list", "--json"],
            Self::Fly => &["auth", "whoami"],
            Self::Aws => &["sts", "get-caller-identity", "--output", "json"],
            Self::Airlift | Self::AndroidFleet => &["whoami"],
        }
    }

    pub(super) async fn output(self, mut cmd: Command) -> Result<std::process::Output> {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd
            .spawn()
            .map_err(|e| super::super::launch_failed(self.id(), e))?;
        Ok(child.wait_with_output().await?)
    }

    pub(super) async fn account_status(self, ctx: &ProviderContext) -> Result<AccountStatus> {
        let mut cmd = self.command(ctx);
        cmd.args(self.status_args());
        let out = self.output(cmd).await?;
        let stdout = strip_ansi(&String::from_utf8_lossy(&out.stdout));
        let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
        if !out.status.success() {
            let signed_out: &[&str] = match self {
                Self::Npm => &["eneedauth", "e401"],
                Self::Vercel => &[
                    "logged out.",
                    "no existing credentials",
                    "not logged in",
                    "no credentials found",
                    "not authenticated",
                    "specified token is not valid",
                ],
                Self::Fly => &[
                    "not logged in",
                    "no access token",
                    "please login",
                    "please log in",
                    "not authenticated",
                    "you must be authenticated",
                    "no auth token",
                    "session has expired",
                ],
                Self::Aws => &[
                    "unable to locate credentials",
                    "nocredentials",
                    "expiredtoken",
                    "invalidclienttokenid",
                    "token has expired",
                    "sso session associated with this profile has expired",
                    "error loading sso token",
                    "failed to refresh cached credentials",
                ],
                Self::Airlift => &[
                    "no airlift api url configured",
                    "api error 401",
                    "unauthorized",
                    "not authenticated",
                    "invalid token",
                    "token revoked",
                    "token expired",
                    "not logged in",
                    "not found. run `airlift login",
                ],
                Self::AndroidFleet => &["is not signed in", "(signed_out)"],
                _ => &[],
            };
            if signed_out.iter().any(|s| stderr.contains(s)) {
                return Ok(AccountStatus::Unauthenticated(None));
            }
            return Err(self.fail(
                FailureReason::CommandFailed,
                "Account check failed. Check the CLI setup, credential store and connectivity.",
            ));
        }
        let bad = || {
            self.fail(
                FailureReason::InvalidResponse,
                "The CLI did not return a recognizable account status.",
            )
        };
        let json = || serde_json::from_str::<Value>(&stdout).map_err(|_| bad());
        let mut account = AccountInfo {
            credential_type: if self.overrides() {
                CredentialType::EnvironmentToken
            } else {
                CredentialType::StoredToken
            },
            ..Default::default()
        };
        let id = match self {
            Self::Gws => {
                let v = json()?;
                if self.overrides() || v["token_env_var"] == true {
                    return Err(self.fail(
                        FailureReason::CredentialConflict,
                        "Workspace status cannot verify an external credential override.",
                    ));
                }
                if v["token_valid"] == false || v["auth_method"] == "none" {
                    return Ok(AccountStatus::Unauthenticated(None));
                }
                if v["token_valid"] != true {
                    return Err(self.fail(
                        FailureReason::VerificationFailed,
                        "Workspace could not validate the saved grant. Check connectivity and the native keyring.",
                    ));
                }
                account.credential_type = CredentialType::Oauth;
                v["user"].as_str().and_then(identity)
            }
            Self::Gcloud => {
                if self.overrides() {
                    return Err(self.fail(
                        FailureReason::CredentialConflict,
                        "Google Cloud account selection is overridden by environment credentials.",
                    ));
                }
                let list = json()?;
                let rows = list.as_array().ok_or_else(bad)?;
                if rows.is_empty() {
                    return Ok(AccountStatus::Unauthenticated(None));
                }
                let Some(row) = rows.iter().find(|v| v["status"] == "ACTIVE") else {
                    return Err(bad());
                };
                Some(row["account"].as_str().and_then(identity).ok_or_else(bad)?)
            }
            Self::Docker => {
                account.host = Some("hub.docker.com".into());
                if let Some(user) = stdout
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("Username: "))
                {
                    identity(user)
                } else {
                    // Docker info omits accounts held by a credential helper.
                    // Only request the helper's registry-to-username list, never a credential.
                    let Some(user) = self.docker_user(ctx).await? else {
                        return Ok(AccountStatus::Unauthenticated(None));
                    };
                    identity(&user)
                }
            }
            Self::Amp => {
                if self.overrides() {
                    return Err(self.fail(
                        FailureReason::CredentialConflict,
                        "Amp account list cannot verify an API key override.",
                    ));
                }
                let v = json()?;
                let accounts = v["accounts"].as_array().ok_or_else(bad)?;
                if accounts.is_empty() {
                    return Ok(AccountStatus::Unauthenticated(None));
                }
                let active = accounts
                    .iter()
                    .find(|a| a["active"] == true || a["isActive"] == true || a["current"] == true)
                    .or_else(|| {
                        accounts.first().filter(|a| {
                            accounts.len() == 1
                                && a["active"] != false
                                && a["isActive"] != false
                                && a["current"] != false
                        })
                    });
                let Some(a) = active else {
                    return Ok(AccountStatus::Unauthenticated(None));
                };
                ["email", "username", "name"]
                    .iter()
                    .find_map(|k| a[k].as_str().and_then(identity))
            }
            Self::Npm | Self::Vercel | Self::Fly => Some(identity(&stdout).ok_or_else(bad)?),
            Self::Aws => {
                let v = json()?;
                let acct_id = v["Account"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(bad)?;
                let caller_arn = v["Arn"].as_str();
                if !self.overrides()
                    && let Some(err) = aws::check_session_freshness(
                        ctx,
                        caller_arn,
                        time::OffsetDateTime::now_utc().unix_timestamp(),
                    )
                {
                    return Ok(AccountStatus::Unauthenticated(Some(err)));
                }
                account.workspace = Some(acct_id.to_owned());
                account.profile = aws::active_profile(ctx);
                if !self.overrides() {
                    account.credential_type = CredentialType::Oauth;
                }
                let arn_id = caller_arn
                    .and_then(|arn| arn.rsplit('/').next())
                    .and_then(identity);
                Some(arn_id.unwrap_or_else(|| AccountIdentity::AccountId(acct_id.to_owned())))
            }
            Self::Airlift => {
                let mut email = None;
                for line in stdout.lines() {
                    let Some((k, v)) = line.trim().split_once('=') else {
                        continue;
                    };
                    let val = v.trim();
                    if val.is_empty() {
                        continue;
                    }
                    match k.trim() {
                        "email" => email = identity(val),
                        "profile" => account.profile = Some(val.to_owned()),
                        "org" => account.workspace = Some(val.to_owned()),
                        "api_url" => {
                            account.host = url::Url::parse(val)
                                .ok()
                                .and_then(|u| u.host_str().map(str::to_owned));
                        }
                        _ => {}
                    }
                }
                Some(email.ok_or_else(bad)?)
            }
            Self::AndroidFleet => {
                let value = |key: &str| {
                    stdout
                        .lines()
                        .find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                };
                // The account is the name the owner approved, not a person.
                account.profile = Some(value("name").ok_or_else(bad)?.to_owned());
                account.host = Some(
                    value("server")
                        .and_then(|v| url::Url::parse(v).ok())
                        .and_then(|u| u.host_str().map(str::to_owned))
                        .ok_or_else(bad)?,
                );
                None
            }
        };
        if let Some(id) = id {
            account = account.with_identity(id)
        }
        Ok(AccountStatus::Authenticated(account))
    }

    async fn docker_user(self, ctx: &ProviderContext) -> Result<Option<String>> {
        #[derive(Default, serde::Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Stores {
            creds_store: String,
            cred_helpers: std::collections::HashMap<String, String>,
        }
        let dir = std::env::var_os("DOCKER_CONFIG")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                ctx.home
                    .clone()
                    .or_else(dirs::home_dir)
                    .map(|p| p.join(".docker"))
            });
        let Some(dir) = dir else { return Ok(None) };
        let file = match std::fs::File::open(dir.join("config.json")) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let bad = || {
            self.fail(
                FailureReason::Configuration,
                "Cannot determine Docker Hub status from the configured credential store.",
            )
        };
        let stores: Stores =
            serde_json::from_reader(std::io::BufReader::new(file)).map_err(|_| bad())?;
        const INDEX: &str = "https://index.docker.io/v1/";
        let store = stores
            .cred_helpers
            .get(INDEX)
            .unwrap_or(&stores.creds_store);
        if store.is_empty() {
            return Ok(None);
        }
        if !store
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(bad());
        }
        let mut cmd = Command::new(format!("docker-credential-{store}"));
        ctx.apply_env(&mut cmd);
        cmd.kill_on_drop(true).arg("list");
        let out = self.output(cmd).await?;
        if !out.status.success() {
            return Err(bad());
        }
        let users: std::collections::HashMap<String, String> =
            serde_json::from_slice(&out.stdout).map_err(|_| bad())?;
        Ok(users.get(INDEX).cloned())
    }
}
