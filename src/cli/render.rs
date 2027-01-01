use crate::{
    dashboard::api::{DashboardStatusReport, DashboardUrlReport, EnrollReport, HubStatusReport},
    error::Result,
    protocol::{
        AccountInfo, ErrorDetail, ErrorEnvelope, ExtraUsageInfo, ProviderAuthState,
        ProviderListReport, ProviderLogoutReport, ProviderStatusListReport, ProviderStatusReport,
        ProviderUsageListReport, ProviderUsageReport, ProviderUsageState, SCHEMA_VERSION,
        SessionListReport, SessionSnapshot, SessionState, UsageBucket,
    },
};
use cli_command_kit::Mode;
use comfy_table::{ContentArrangement, Table};
use console::Term;
use std::{io::Write, path::Path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputFormat {
    Human,
    Agent,
    Json,
}

impl OutputFormat {
    pub fn resolve(mode: Mode, json: bool) -> Self {
        if json {
            Self::Json
        } else if mode == Mode::Agent {
            Self::Agent
        } else {
            Self::Human
        }
    }
}

pub fn fold_text(text: &str, home: Option<&Path>) -> String {
    match home {
        Some(h) => cli_command_kit::fold_message(text, h),
        None => text.to_owned(),
    }
}

pub fn fold_path(path: &Path, home: Option<&Path>) -> String {
    match home {
        Some(h) => cli_command_kit::fold_home(path, h),
        None => path.display().to_string(),
    }
}

pub fn write_folded(out: &mut dyn Write, text: &str, home: Option<&Path>) -> Result<()> {
    let folded = fold_text(text, home);
    out.write_all(folded.as_bytes())?;
    Ok(())
}

pub fn render_provider_list(
    out: &mut dyn Write,
    report: &ProviderListReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = String::new();
            for p in &report.providers {
                let methods: Vec<&str> = p.supported_methods.iter().map(|m| m.as_str()).collect();
                let aliases = if p.aliases.is_empty() {
                    "-".to_owned()
                } else {
                    p.aliases.join(",")
                };
                buf.push_str(&format!(
                    "provider:{} aliases:{} binary:{} available:{} default_method:{} methods:{} supports_logout:{} supports_usage:{} supports_accounts:{} supports_account_switch:{}\n",
                    p.id,
                    aliases,
                    p.binary,
                    p.available,
                    p.default_method,
                    methods.join(","),
                    p.supports_logout,
                    p.supports_usage,
                    p.supports_accounts,
                    p.supports_account_switch
                ));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let mut table = Table::new();
            table.set_header(vec![
                "Provider",
                "Aliases",
                "Binary",
                "Available",
                "Default Method",
                "Methods",
                "Logout",
                "Usage",
                "Accounts",
            ]);
            for p in &report.providers {
                let methods: Vec<&str> = p.supported_methods.iter().map(|m| m.as_str()).collect();
                let aliases = if p.aliases.is_empty() {
                    "-".to_owned()
                } else {
                    p.aliases.join(", ")
                };
                table.add_row(vec![
                    p.id.as_str(),
                    &aliases,
                    p.binary.as_str(),
                    if p.available { "yes" } else { "no" },
                    p.default_method.as_str(),
                    &methods.join(", "),
                    if p.supports_logout { "yes" } else { "no" },
                    if p.supports_usage { "yes" } else { "no" },
                    if p.supports_account_switch {
                        "switch"
                    } else if p.supports_accounts {
                        "select"
                    } else {
                        "no"
                    },
                ]);
            }
            write_folded(out, &format!("{table}\n"), home)
        }
    }
}

pub fn render_provider_status(
    out: &mut dyn Write,
    report: &ProviderStatusReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = format!("provider:{}\nstatus:{}\n", report.provider, report.status);
            if let Some(acct) = &report.account {
                append_account_kv(&mut buf, acct);
            }
            for account in &report.accounts {
                buf.push_str(&format!(
                    "account:{} active:{}\n",
                    account.id, account.active
                ));
            }
            if let Some(err) = &report.error {
                buf.push_str(&error_fields(err, "\n"));
                buf.push('\n');
                buf.push_str(&format!("error_message:{}\n", err.message));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let tag = match report.status {
                ProviderAuthState::Authenticated => "[OK]",
                ProviderAuthState::Unauthenticated => "[WARN]",
                ProviderAuthState::Error => "[ERR]",
            };
            let mut buf = format!("{tag} {}: {}\n", report.provider, report.status);
            if let Some(acct) = &report.account {
                append_account_human(&mut buf, acct);
            }
            if !report.accounts.is_empty() {
                buf.push_str("  Accounts:\n");
                for account in &report.accounts {
                    let marker = if account.active { "*" } else { " " };
                    let label = account
                        .account
                        .identity
                        .as_ref()
                        .map(|identity| identity.parts().1)
                        .or(account.account.profile.as_deref())
                        .unwrap_or(account.id.as_str());
                    buf.push_str(&format!("    {marker} {label} ({})\n", account.id));
                }
            }
            if let Some(err) = &report.error {
                buf.push_str(&format!("  error: {} ({})\n", err.message, err.code));
            }
            write_folded(out, &buf, home)
        }
    }
}

pub fn render_provider_status_list(
    out: &mut dyn Write,
    report: &ProviderStatusListReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = String::new();
            for item in &report.providers {
                buf.push_str(&format!(
                    "provider:{} status:{}",
                    item.provider, item.status
                ));
                if let Some(acct) = &item.account {
                    buf.push(' ');
                    buf.push_str(&normalized_account(acct, " "));
                    if let Some(login) = &acct.login {
                        buf.push_str(&format!(" login:{login}"));
                    }
                    if let Some(host) = &acct.host {
                        buf.push_str(&format!(" host:{host}"));
                    }
                    if let Some(email) = &acct.email {
                        buf.push_str(&format!(" email:{email}"));
                    }
                    if let Some(plan) = &acct.plan {
                        buf.push_str(&format!(" plan:{plan}"));
                    }
                    if !acct.usage_buckets.is_empty() {
                        buf.push_str(&format!(" usage_buckets:{}", acct.usage_buckets.len()));
                    }
                }
                if let Some(err) = &item.error {
                    buf.push(' ');
                    buf.push_str(&error_fields(err, " "));
                }
                if !item.accounts.is_empty() {
                    let accounts: Vec<_> = item
                        .accounts
                        .iter()
                        .map(|account| {
                            serde_json::json!({ "id": account.id, "active": account.active })
                        })
                        .collect();
                    buf.push_str(" accounts:");
                    buf.push_str(&serde_json::to_string(&accounts)?);
                }
                buf.push('\n');
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let terminal = Term::stdout();
            let width = terminal.is_term().then(|| terminal.size().1);
            let table = provider_status_table(report, width);
            write_folded(out, &format!("{table}\n"), home)
        }
    }
}

fn provider_status_table(report: &ProviderStatusListReport, width: Option<u16>) -> Table {
    let mut table = Table::new();
    if let Some(width) = width {
        table
            .set_width(width)
            .set_content_arrangement(ContentArrangement::Dynamic);
    }
    table.set_header(vec!["Provider", "Status", "Account", "Details"]);
    for item in &report.providers {
        let mut account_col = item
            .account
            .as_ref()
            .and_then(|a| a.identity.as_ref())
            .map(|identity| identity.parts().1)
            .unwrap_or("-")
            .to_owned();
        if !item.accounts.is_empty() {
            account_col.push_str("\nSaved:");
            for account in &item.accounts {
                let marker = if account.active { "*" } else { " " };
                account_col.push_str(&format!("\n  {marker} {}", account.id));
            }
        }
        let details = if let Some(err) = &item.error {
            err.message.clone()
        } else if let Some(acct) = &item.account {
            summarize_account_details(acct)
        } else {
            "-".into()
        };
        table.add_row(vec![
            item.provider.as_str(),
            item.status.as_str(),
            &account_col,
            &details,
        ]);
    }
    table
}

#[cfg(test)]
#[test]
fn provider_status_table_wraps_long_saved_selectors_without_truncating() {
    let id = "selector-abcdefghijklmnopqrstuvwxyz-0123456789";
    let report = ProviderStatusListReport {
        schema_version: SCHEMA_VERSION,
        providers: vec![ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: "amp".into(),
            status: ProviderAuthState::Authenticated,
            account: None,
            accounts: vec![crate::protocol::ProviderAccount {
                id: id.into(),
                account: AccountInfo::default(),
                active: true,
            }],
            error: None,
        }],
    };
    let unrestricted = provider_status_table(&report, None).to_string();
    assert!(unrestricted.lines().any(|line| line.len() > 80));
    for width in [48, 80] {
        let wrapped = provider_status_table(&report, Some(width)).to_string();
        assert!(
            wrapped.lines().all(|line| line.len() <= usize::from(width)),
            "{wrapped}"
        );
        let saved: String = wrapped
            .lines()
            .filter_map(|line| line.split('|').nth(3).map(str::trim))
            .skip_while(|cell| *cell != "Saved:")
            .skip(1)
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect();
        assert_eq!(saved, format!("*{id}"), "{wrapped}");
    }
}

pub fn render_provider_usage(
    out: &mut dyn Write,
    report: &ProviderUsageReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = format!("provider:{} status:{}", report.provider, report.status);
            if let Some(plan) = &report.plan {
                buf.push_str(&format!(" plan:{plan}"));
            }
            buf.push('\n');
            for b in &report.buckets {
                buf.push_str(&format_bucket_agent(None, b));
            }
            if let Some(ex) = &report.extra_usage {
                buf.push_str(&format_extra_usage_agent(None, ex));
            }
            if let Some(err) = &report.error {
                buf.push_str(&error_fields(err, "\n"));
                buf.push('\n');
                buf.push_str(&format!("error_message:{}\n", err.message));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let tag = usage_status_tag(report.status);
            let plan_suffix = report
                .plan
                .as_deref()
                .map(|p| format!(" ({p})"))
                .unwrap_or_default();
            let mut buf = format!(
                "{tag} {}{plan_suffix}: {}\n",
                report.provider, report.status
            );
            if !report.buckets.is_empty() {
                let mut table = Table::new();
                table.set_header(vec!["Bucket", "Window", "Used", "Remaining", "Resets At"]);
                for b in &report.buckets {
                    table.add_row(vec![
                        b.id.as_str(),
                        b.window.as_deref().unwrap_or("-"),
                        &format_pct(b.used_fraction),
                        &format_pct(b.remaining_fraction),
                        b.reset_time.as_deref().unwrap_or("-"),
                    ]);
                }
                buf.push_str(&format!("{table}\n"));
            }
            if let Some(ex) = &report.extra_usage {
                buf.push_str(&format!(
                    "  Extra usage: {}\n",
                    format_extra_usage_human(ex)
                ));
            }
            if let Some(err) = &report.error {
                buf.push_str(&format!("  Error: {} ({})\n", err.message, err.code));
            }
            write_folded(out, &buf, home)
        }
    }
}

pub fn render_provider_usage_list(
    out: &mut dyn Write,
    report: &ProviderUsageListReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = String::new();
            for item in &report.providers {
                buf.push_str(&format!(
                    "provider:{} status:{}",
                    item.provider, item.status
                ));
                if let Some(plan) = &item.plan {
                    buf.push_str(&format!(" plan:{plan}"));
                }
                if let Some(err) = &item.error {
                    buf.push(' ');
                    buf.push_str(&error_fields(err, " "));
                }
                buf.push('\n');
                for b in &item.buckets {
                    buf.push_str(&format_bucket_agent(Some(&item.provider), b));
                }
                if let Some(ex) = &item.extra_usage {
                    buf.push_str(&format_extra_usage_agent(Some(&item.provider), ex));
                }
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let mut table = Table::new();
            table.set_header(vec![
                "Provider",
                "Status",
                "Bucket",
                "Window",
                "Used",
                "Remaining",
                "Resets At",
            ]);
            for item in &report.providers {
                if item.buckets.is_empty() {
                    let detail = item
                        .error
                        .as_ref()
                        .map(|e| e.message.as_str())
                        .unwrap_or("-");
                    table.add_row(vec![
                        item.provider.as_str(),
                        item.status.as_str(),
                        detail,
                        "-",
                        "-",
                        "-",
                        "-",
                    ]);
                } else {
                    for b in &item.buckets {
                        table.add_row(vec![
                            item.provider.as_str(),
                            item.status.as_str(),
                            b.id.as_str(),
                            b.window.as_deref().unwrap_or("-"),
                            &format_pct(b.used_fraction),
                            &format_pct(b.remaining_fraction),
                            b.reset_time.as_deref().unwrap_or("-"),
                        ]);
                    }
                }
            }
            write_folded(out, &format!("{table}\n"), home)
        }
    }
}

fn usage_status_tag(status: ProviderUsageState) -> &'static str {
    match status {
        ProviderUsageState::Available => "[OK]",
        ProviderUsageState::Unauthenticated => "[WARN]",
        ProviderUsageState::Unavailable => "[INFO]",
        ProviderUsageState::Error => "[ERR]",
    }
}

fn format_pct(fraction: Option<f64>) -> String {
    match fraction {
        Some(f) => format!("{:.0}%", f * 100.0),
        None => "-".into(),
    }
}

fn format_bucket_agent(provider: Option<&str>, b: &UsageBucket) -> String {
    let mut line = String::from("bucket:");
    if let Some(p) = provider {
        line.push_str(&format!("provider={p} "));
    }
    line.push_str(&format!("id={}", b.id));
    if let Some(w) = &b.window {
        line.push_str(&format!(" window={w}"));
    }
    if let Some(u) = b.used_fraction {
        line.push_str(&format!(" used_pct={:.1}", u * 100.0));
    }
    if let Some(r) = b.remaining_fraction {
        line.push_str(&format!(" remaining_pct={:.1}", r * 100.0));
    }
    if let Some(rt) = &b.reset_time {
        line.push_str(&format!(" reset_time={rt}"));
    }
    line.push('\n');
    line
}

fn format_extra_usage_agent(provider: Option<&str>, ex: &ExtraUsageInfo) -> String {
    let mut line = String::from("extra_usage:");
    if let Some(p) = provider {
        line.push_str(&format!("provider={p} "));
    }
    line.push_str(&format!(
        "enabled={} unlimited={}",
        ex.enabled, ex.unlimited
    ));
    if let Some(bal) = &ex.balance {
        line.push_str(&format!(" balance={bal}"));
    }
    if let Some(used) = ex.used_credits {
        line.push_str(&format!(" used_credits={used:.2}"));
    }
    if let Some(limit) = ex.monthly_limit {
        line.push_str(&format!(" monthly_limit={limit:.2}"));
    }
    if let Some(cur) = &ex.currency {
        line.push_str(&format!(" currency={cur}"));
    }
    line.push('\n');
    line
}

fn format_extra_usage_human(ex: &ExtraUsageInfo) -> String {
    if ex.unlimited {
        return "unlimited".into();
    }
    if !ex.enabled {
        return "disabled".into();
    }
    if let Some(bal) = &ex.balance {
        return format!("balance {bal}");
    }
    if let (Some(used), Some(limit)) = (ex.used_credits, ex.monthly_limit) {
        let cur = ex.currency.as_deref().unwrap_or("");
        return format!("{used:.0}/{limit:.0} {cur}").trim().to_owned();
    }
    "enabled".into()
}

pub fn render_provider_logout(
    out: &mut dyn Write,
    report: &ProviderLogoutReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let text = format!("provider:{}\nstatus:{}\n", report.provider, report.status);
            write_folded(out, &text, home)
        }
        OutputFormat::Human => {
            let text = format!("[OK] {}: {}\n", report.provider, report.status);
            write_folded(out, &text, home)
        }
    }
}

pub fn render_session_snapshot(
    out: &mut dyn Write,
    snap: &SessionSnapshot,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(snap)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = format!(
                "session_id:{}\nprovider:{}\nmethod:{}\nstatus:{}\n",
                snap.session_id, snap.provider, snap.method, snap.status
            );
            if let Some(url) = &snap.auth_url {
                buf.push_str(&format!("auth_url:{url}\n"));
            }
            if let Some(code) = &snap.user_code {
                buf.push_str(&format!("user_code:{code}\n"));
            }
            if let Some(account) = &snap.target_account {
                buf.push_str(&format!("target_account:{account}\n"));
            }
            if let Some(expected) = &snap.expected_input {
                buf.push_str(&format!(
                    "expected_input:{}\ninput_required:{}\nprompt:{}\n",
                    expected.kind, expected.required, expected.prompt
                ));
            }
            if let Some(acct) = &snap.account {
                append_account_kv(&mut buf, acct);
            }
            buf.push_str(&format!("expires_at:{}\n", snap.expires_at));
            if let Some(err) = &snap.error {
                buf.push_str(&error_fields(err, "\n"));
                buf.push('\n');
                buf.push_str(&format!("error_message:{}\n", err.message));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let tag = match snap.status {
                SessionState::Authenticated => "[OK]",
                SessionState::AwaitingInput | SessionState::Starting | SessionState::Exchanging => {
                    "[PENDING]"
                }
                SessionState::Cancelled => "[INFO]",
                SessionState::Failed | SessionState::Expired => "[ERR]",
            };
            let mut buf = format!(
                "{tag} Session {} ({}, {}): {}\n",
                snap.session_id, snap.provider, snap.method, snap.status
            );
            if let Some(url) = &snap.auth_url {
                buf.push_str(&format!("  Auth URL:  {url}\n"));
            }
            if let Some(code) = &snap.user_code {
                buf.push_str(&format!("  User Code: {code}\n"));
            }
            if let Some(account) = &snap.target_account {
                buf.push_str(&format!("  Account:   {account}\n"));
            }
            if let Some(expected) = &snap.expected_input
                && !snap.status.is_terminal()
            {
                buf.push_str(&format!("  Next:      {}\n", expected.prompt));
            }
            if let Some(acct) = &snap.account {
                append_account_human(&mut buf, acct);
            }
            buf.push_str(&format!("  Expires:   {}\n", snap.expires_at));
            if let Some(err) = &snap.error {
                buf.push_str(&format!("  Error:     {} ({})\n", err.message, err.code));
            }
            write_folded(out, &buf, home)
        }
    }
}

pub fn render_session_list(
    out: &mut dyn Write,
    report: &SessionListReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            if report.sessions.is_empty() {
                return write_folded(out, "sessions:0\n", home);
            }
            let mut buf = String::new();
            for s in &report.sessions {
                buf.push_str(&format!(
                    "session_id:{} provider:{} method:{} status:{} expires_at:{}\n",
                    s.session_id, s.provider, s.method, s.status, s.expires_at
                ));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            if report.sessions.is_empty() {
                return write_folded(out, "[INFO] No active sessions.\n", home);
            }
            let mut table = Table::new();
            table.set_header(vec![
                "Session ID",
                "Provider",
                "Method",
                "Status",
                "Expires",
            ]);
            for s in &report.sessions {
                table.add_row(vec![
                    s.session_id.as_str(),
                    s.provider.as_str(),
                    s.method.as_str(),
                    s.status.as_str(),
                    s.expires_at.as_str(),
                ]);
            }
            write_folded(out, &format!("{table}\n"), home)
        }
    }
}

pub fn render_dashboard_status(
    out: &mut dyn Write,
    report: &DashboardStatusReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = format!("status:{}\n", report.status);
            if report.status == "running" {
                buf.push_str(&format!(
                    "listen:{}\npublic_url:{}\nauth:{}\npid:{}\nstarted_at:{}\n",
                    opt(&report.listen),
                    opt(&report.public_url),
                    report.auth.map_or("-", |a| a.as_str()),
                    report.pid.unwrap_or_default(),
                    opt(&report.started_at),
                ));
            }
            if let Some(hub) = &report.hub {
                buf.push_str(&format!("hub:{hub}\n"));
            }
            if let Some(url) = &report.url {
                buf.push_str(&format!("url:{url}\n"));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            if report.status != "running" {
                return write_folded(out, "[INFO] Dashboard is not running.\n", home);
            }
            let mut buf = format!(
                "[OK] Dashboard running (pid {})\n  Listen:     {}\n  Public URL: {}\n  Auth:       {}\n  Started:    {}\n",
                report.pid.unwrap_or_default(),
                opt(&report.listen),
                opt(&report.public_url),
                report.auth.map_or("-", |a| a.as_str()),
                opt(&report.started_at),
            );
            if let Some(hub) = &report.hub {
                buf.push_str(&format!("  Hub:        {hub}\n"));
            }
            if let Some(url) = &report.url {
                buf.push_str(&format!("  Open:       {url}\n"));
            }
            write_folded(out, &buf, home)
        }
    }
}

pub fn render_hub_status(
    out: &mut dyn Write,
    report: &HubStatusReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    let public = report.public_url.as_deref().unwrap_or("-");
    let machines = report.machines.join(", ");
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => write_folded(
            out,
            &format!(
                "status:{}\npid:{}\nlisten:{}\nconnect_listen:{}\npublic_url:{public}\nauth:{}\nmachines:{machines}\nurl:{}\n",
                report.status,
                report.pid,
                report.listen,
                report.connect_listen,
                report.auth.as_str(),
                report.url,
            ),
            home,
        ),
        OutputFormat::Human => write_folded(
            out,
            &format!(
                "[OK] Hub running (pid {})\n  Listen:     {}\n  Connect:    {}\n  Public URL: {public}\n  Auth:       {}\n  Machines:   {machines}\n  Open:       {}\n",
                report.pid,
                report.listen,
                report.connect_listen,
                report.auth.as_str(),
                report.url,
            ),
            home,
        ),
    }
}

pub fn render_enroll(
    out: &mut dyn Write,
    report: &EnrollReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => write_folded(
            out,
            &format!(
                "name:{}\ntoken_file:{}\nmachines_line:{}\nmachine_flag:{}\n",
                report.name, report.token_file, report.machines_line, report.machine_flag
            ),
            home,
        ),
        OutputFormat::Human => write_folded(
            out,
            &format!(
                "[OK] Hub token for {} is in {}\n  Add this line to the hub's machines file:\n  {}\n  or pass it to the hub as:\n  --machine {}\n",
                report.name, report.token_file, report.machines_line, report.machine_flag
            ),
            home,
        ),
    }
}

pub fn render_probe(
    out: &mut dyn Write,
    url: &str,
    status: u16,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::json!({
                "schema_version": SCHEMA_VERSION,
                "url": url,
                "http_status": status,
            });
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            write_folded(out, &format!("url:{url}\nhttp_status:{status}\n"), home)
        }
        OutputFormat::Human => write_folded(out, &format!("[OK] {url} answered {status}\n"), home),
    }
}

pub fn render_dashboard_url(
    out: &mut dyn Write,
    report: &DashboardUrlReport,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let line = serde_json::to_string(report)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => write_folded(out, &format!("url:{}\n", report.url), home),
        OutputFormat::Human => write_folded(out, &format!("{}\n", report.url), home),
    }
}

pub fn render_error(
    out: &mut dyn Write,
    detail: &ErrorDetail,
    format: OutputFormat,
    home: Option<&Path>,
) -> Result<()> {
    match format {
        OutputFormat::Json => {
            let env = ErrorEnvelope {
                schema_version: SCHEMA_VERSION,
                error: detail.clone(),
            };
            let line = serde_json::to_string(&env)?;
            write_folded(out, &format!("{line}\n"), home)
        }
        OutputFormat::Agent => {
            let mut buf = format!("ERR: {} ({})\n", detail.message, detail.code);
            buf.push_str(&error_fields(detail, "\n"));
            buf.push('\n');
            if let Some(hint) = &detail.hint {
                buf.push_str(&format!("hint:{hint}\n"));
            }
            write_folded(out, &buf, home)
        }
        OutputFormat::Human => {
            let mut buf = format!("[ERROR] {}\n", detail.message);
            if let Some(hint) = &detail.hint {
                buf.push_str(&format!("  Hint: {hint}\n"));
            }
            write_folded(out, &buf, home)
        }
    }
}

fn error_fields(err: &ErrorDetail, separator: &str) -> String {
    let mut fields = format!(
        "error_code:{}{separator}retryable:{}",
        err.code, err.retryable
    );
    if let Some(reason) = &err.reason {
        fields.push_str(&format!("{separator}error_reason:{reason}"));
    }
    fields
}

fn normalized_account(acct: &AccountInfo, separator: &str) -> String {
    let mut fields = Vec::new();
    if let Some(identity) = &acct.identity {
        let (kind, value) = identity.parts();
        fields.push(format!("identity_kind:{kind}"));
        fields.push(format!("identity:{value}"));
    } else {
        fields.push("identity_kind:unknown".into());
    }
    fields.push(format!("credential_type:{}", acct.credential_type.as_str()));
    if let Some(profile) = &acct.profile {
        fields.push(format!("profile:{profile}"));
    }
    fields.join(separator)
}

fn append_account_kv(buf: &mut String, acct: &AccountInfo) {
    buf.push_str(&normalized_account(acct, "\n"));
    buf.push('\n');
    if let Some(login) = &acct.login {
        buf.push_str(&format!("login:{login}\n"));
    }
    if let Some(host) = &acct.host {
        buf.push_str(&format!("host:{host}\n"));
    }
    if let Some(email) = &acct.email {
        buf.push_str(&format!("email:{email}\n"));
    }
    if let Some(plan) = &acct.plan {
        buf.push_str(&format!("plan:{plan}\n"));
    }
    if let Some(method) = &acct.auth_method {
        buf.push_str(&format!("auth_method:{method}\n"));
    }
    if let Some(ws) = &acct.workspace {
        buf.push_str(&format!("workspace:{ws}\n"));
    }
    for b in &acct.usage_buckets {
        buf.push_str(&format!(
            "usage_bucket:id={} remaining_fraction={} reset_time={}\n",
            b.id,
            b.remaining_fraction
                .map(|v| format!("{v:.4}"))
                .unwrap_or_else(|| "null".into()),
            b.reset_time.as_deref().unwrap_or("null")
        ));
    }
}

fn append_account_human(buf: &mut String, acct: &AccountInfo) {
    if let Some(login) = &acct.login {
        buf.push_str(&format!("  Account:   {login}\n"));
    }
    if let Some(host) = &acct.host {
        buf.push_str(&format!("  Host:      {host}\n"));
    }
    if let Some(email) = &acct.email {
        buf.push_str(&format!("  Account:   {email}\n"));
    }
    if let Some(plan) = &acct.plan {
        buf.push_str(&format!("  Plan:      {plan}\n"));
    }
    if let Some(method) = &acct.auth_method {
        buf.push_str(&format!("  Method:    {method}\n"));
    }
    if let Some(profile) = &acct.profile {
        buf.push_str(&format!("  Profile:   {profile}\n"));
    }
    if let Some(ws) = &acct.workspace {
        buf.push_str(&format!("  Workspace: {ws}\n"));
    }
    for b in &acct.usage_buckets {
        let pct = b
            .remaining_fraction
            .map(|v| format!("{:.0}%", v * 100.0))
            .unwrap_or_else(|| "unknown".into());
        let reset = b.reset_time.as_deref().unwrap_or("unknown");
        buf.push_str(&format!(
            "  Quota {}: {pct} remaining (resets {reset})\n",
            b.id
        ));
    }
}

fn summarize_account_details(acct: &AccountInfo) -> String {
    let mut parts = Vec::new();
    if let Some(host) = &acct.host {
        parts.push(format!("host={host}"));
    }
    if let Some(plan) = &acct.plan {
        parts.push(format!("plan={plan}"));
    }
    if acct.identity.is_none()
        && let Some(method) = &acct.auth_method
    {
        parts.push(format!("method={method}"));
    }
    if let Some(profile) = &acct.profile {
        parts.push(format!("profile={profile}"));
    }
    if let Some(ws) = &acct.workspace {
        parts.push(format!("workspace={ws}"));
    }
    if !acct.usage_buckets.is_empty() {
        parts.push(format!("{} quota buckets", acct.usage_buckets.len()));
    }
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::UsageBucket;

    #[test]
    fn home_folding_preserves_segment_boundaries() {
        let home = Path::new("/home/dev");
        assert_eq!(fold_path(Path::new("/home/dev"), Some(home)), "~");
        assert_eq!(
            fold_path(Path::new("/home/dev/projects/app"), Some(home)),
            "~/projects/app"
        );
        assert_eq!(
            fold_path(Path::new("/home/developer/app"), Some(home)),
            "/home/developer/app"
        );
        assert_eq!(fold_path(Path::new("/tmp/other"), Some(home)), "/tmp/other");
        assert_eq!(
            fold_text("path=/home/dev/foo sibling=/home/developer/bar", Some(home)),
            "path=~/foo sibling=/home/developer/bar"
        );
    }

    #[test]
    fn renders_all_formats_without_emojis_or_tables_in_agent_mode() {
        let report = ProviderStatusReport {
            schema_version: SCHEMA_VERSION,
            provider: "agy".into(),
            status: ProviderAuthState::Authenticated,
            account: Some(AccountInfo {
                email: None,
                plan: None,
                auth_method: Some("google_oauth".into()),
                workspace: None,
                login: None,
                host: None,
                usage_buckets: vec![
                    UsageBucket {
                        id: "gemini-weekly".into(),
                        group: Some("Gemini Models".into()),
                        label: Some("Weekly Limit".into()),
                        window: Some("weekly".into()),
                        used_fraction: Some(0.05),
                        remaining_fraction: Some(0.95),
                        reset_time: Some("2026-11-28T14:08:15Z".into()),
                    },
                    UsageBucket {
                        id: "gemini-5h".into(),
                        group: None,
                        label: None,
                        window: None,
                        used_fraction: None,
                        remaining_fraction: None,
                        reset_time: None,
                    },
                ],
                ..Default::default()
            }),
            accounts: Vec::new(),
            error: None,
        };
        let mut agent = Vec::new();
        render_provider_status(&mut agent, &report, OutputFormat::Agent, None).unwrap();
        let agent_s = String::from_utf8(agent).unwrap();
        assert!(agent_s.contains("provider:agy"));
        assert!(agent_s.contains("usage_bucket:id=gemini-weekly"));
        assert!(!agent_s.contains("┌"));

        let mut human = Vec::new();
        render_provider_status(&mut human, &report, OutputFormat::Human, None).unwrap();
        let human_s = String::from_utf8(human).unwrap();
        assert!(human_s.contains("[OK] agy: authenticated"));
        assert!(human_s.contains("95% remaining"));

        let mut json = Vec::new();
        render_provider_status(&mut json, &report, OutputFormat::Json, None).unwrap();
        let val: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(val["schema_version"], 1);
        assert_eq!(val["provider"], "agy");

        // Cover status list, logout, session snapshot states, empty agent list, and error rendering
        let err_detail = ErrorDetail {
            reason: None,
            code: "provider_failed".into(),
            message: "boom".into(),
            retryable: true,
            hint: Some("retry".into()),
        };
        let list_report = ProviderStatusListReport {
            schema_version: SCHEMA_VERSION,
            providers: vec![
                report.clone(),
                ProviderStatusReport {
                    schema_version: SCHEMA_VERSION,
                    provider: "codex".into(),
                    status: ProviderAuthState::Authenticated,
                    account: Some(AccountInfo {
                        email: Some("a@b.com".into()),
                        plan: Some("pro".into()),
                        auth_method: Some("chatgpt".into()),
                        workspace: Some("Org".into()),
                        usage_buckets: Vec::new(),
                        ..AccountInfo::default()
                    }),
                    accounts: Vec::new(),
                    error: None,
                },
                ProviderStatusReport {
                    schema_version: SCHEMA_VERSION,
                    provider: "claude".into(),
                    status: ProviderAuthState::Error,
                    account: None,
                    accounts: Vec::new(),
                    error: Some(err_detail.clone()),
                },
            ],
        };
        for fmt in [OutputFormat::Human, OutputFormat::Agent, OutputFormat::Json] {
            let mut b = Vec::new();
            render_provider_status_list(&mut b, &list_report, fmt, None).unwrap();
            assert!(!b.is_empty());

            let mut b2 = Vec::new();
            render_provider_status(&mut b2, &list_report.providers[2], fmt, None).unwrap();
            assert!(!b2.is_empty());

            let mut b3 = Vec::new();
            render_provider_logout(
                &mut b3,
                &ProviderLogoutReport {
                    schema_version: SCHEMA_VERSION,
                    provider: "codex".into(),
                    status: "logged_out".into(),
                },
                fmt,
                None,
            )
            .unwrap();
            assert!(!b3.is_empty());

            let mut b4 = Vec::new();
            render_error(&mut b4, &err_detail, fmt, None).unwrap();
            assert!(!b4.is_empty());

            let mut b5 = Vec::new();
            render_session_list(
                &mut b5,
                &SessionListReport {
                    schema_version: SCHEMA_VERSION,
                    sessions: Vec::new(),
                },
                fmt,
                None,
            )
            .unwrap();
            assert!(!b5.is_empty());

            for state in [
                SessionState::AwaitingInput,
                SessionState::Authenticated,
                SessionState::Cancelled,
                SessionState::Failed,
                SessionState::Expired,
            ] {
                let mut b6 = Vec::new();
                render_session_snapshot(
                    &mut b6,
                    &SessionSnapshot {
                        schema_version: SCHEMA_VERSION,
                        session_id: "0123456789abcdef".into(),
                        provider: "codex".into(),
                        method: crate::protocol::AuthMethod::Device,
                        status: state,
                        auth_url: Some("https://example.com".into()),
                        user_code: Some("ABCD-1234".into()),
                        expected_input: Some(crate::protocol::ExpectedInput {
                            kind: crate::protocol::ExpectedInputKind::None,
                            required: false,
                            prompt: "Open URL".into(),
                        }),
                        account: list_report.providers[1].account.clone(),
                        target_account: None,
                        expires_at: "2026-11-28T00:00:00Z".into(),
                        error: (state == SessionState::Failed).then(|| err_detail.clone()),
                    },
                    fmt,
                    None,
                )
                .unwrap();
                assert!(!b6.is_empty());
            }
        }
        assert_eq!(fold_path(Path::new("/tmp/x"), None), "/tmp/x");

        let usage_avail = ProviderUsageReport {
            schema_version: SCHEMA_VERSION,
            provider: "codex".into(),
            status: ProviderUsageState::Available,
            plan: Some("promax".into()),
            buckets: report.account.as_ref().unwrap().usage_buckets.clone(),
            extra_usage: Some(ExtraUsageInfo {
                enabled: true,
                unlimited: false,
                used_credits: Some(1200.0),
                monthly_limit: Some(5000.0),
                balance: None,
                currency: Some("USD".into()),
                used_fraction: Some(0.24),
            }),
            error: None,
        };
        let usage_list = ProviderUsageListReport {
            schema_version: SCHEMA_VERSION,
            providers: vec![
                usage_avail.clone(),
                ProviderUsageReport {
                    schema_version: SCHEMA_VERSION,
                    provider: "claude".into(),
                    status: ProviderUsageState::Unauthenticated,
                    plan: None,
                    buckets: Vec::new(),
                    extra_usage: None,
                    error: None,
                },
                ProviderUsageReport {
                    schema_version: SCHEMA_VERSION,
                    provider: "agy".into(),
                    status: ProviderUsageState::Error,
                    plan: None,
                    buckets: Vec::new(),
                    extra_usage: None,
                    error: Some(err_detail.clone()),
                },
            ],
        };
        for fmt in [OutputFormat::Human, OutputFormat::Agent, OutputFormat::Json] {
            let mut u1 = Vec::new();
            render_provider_usage(&mut u1, &usage_avail, fmt, None).unwrap();
            assert!(!u1.is_empty());

            let mut u2 = Vec::new();
            render_provider_usage(&mut u2, &usage_list.providers[2], fmt, None).unwrap();
            assert!(!u2.is_empty());

            let mut ul = Vec::new();
            render_provider_usage_list(&mut ul, &usage_list, fmt, None).unwrap();
            assert!(!ul.is_empty());
        }
        assert_eq!(usage_status_tag(ProviderUsageState::Unavailable), "[INFO]");
        assert_eq!(
            format_extra_usage_human(&ExtraUsageInfo {
                enabled: true,
                unlimited: true,
                used_credits: None,
                monthly_limit: None,
                balance: None,
                currency: None,
                used_fraction: None,
            }),
            "unlimited"
        );
        assert_eq!(
            format_extra_usage_human(&ExtraUsageInfo {
                enabled: false,
                unlimited: false,
                used_credits: None,
                monthly_limit: None,
                balance: None,
                currency: None,
                used_fraction: None,
            }),
            "disabled"
        );
        assert_eq!(
            format_extra_usage_human(&ExtraUsageInfo {
                enabled: true,
                unlimited: false,
                used_credits: None,
                monthly_limit: None,
                balance: Some("10".into()),
                currency: None,
                used_fraction: None,
            }),
            "balance 10"
        );
    }
}
