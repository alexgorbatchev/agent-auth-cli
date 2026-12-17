//! Per-machine policy, read once when the dashboard starts.
use crate::error::{AuthError, Result};
use serde::Deserialize;
use std::{fs, io::ErrorKind, path::Path};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    dashboard: DashboardConfig,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DashboardConfig {
    providers: Option<Vec<String>>,
}

pub(crate) fn providers(
    explicit: Option<&Path>,
    home: Option<&Path>,
) -> Result<Option<Vec<String>>> {
    let default = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.map(|h| h.join(".config")))
        .map(|dir| dir.join("agent-auth/config.toml"));
    let Some(path) = explicit.or(default.as_deref()) else {
        return Ok(None);
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound && explicit.is_none() => {
            return Ok(None);
        }
        Err(err) => {
            return Err(AuthError::InvalidInput(format!(
                "cannot read {}: {err}",
                path.display()
            )));
        }
    };
    // TOML diagnostics can echo arbitrary lines from a mistakenly selected file.
    let config: Config = toml::from_str(&text).map_err(|_| {
        AuthError::InvalidInput(format!(
            "invalid configuration in {}: expected [dashboard] with a providers array of names",
            path.display()
        ))
    })?;
    Ok(config.dashboard.providers)
}
