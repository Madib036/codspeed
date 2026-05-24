use std::{collections::BTreeMap, env, fs, path::PathBuf};

use crate::executor::config::DEFAULT_UPLOAD_URL;
use crate::prelude::*;
use crate::shell_session;
use serde::{Deserialize, Serialize};

pub const DEFAULT_API_URL: &str = "https://gql.codspeed.io/";
pub const DEFAULT_PROFILE_NAME: &str = "default";

const SHELL_SESSION_PROFILE_KIND: &str = "codspeed_profile";

/// Persist `profile_name` as the active profile for the current shell session.
pub fn register_shell_session_profile(profile_name: &str) -> Result<()> {
    shell_session::register(SHELL_SESSION_PROFILE_KIND, &profile_name.to_owned())
}

/// Look up the active profile for the current shell session, if any.
pub fn load_shell_session_profile() -> Result<Option<String>> {
    shell_session::load::<String>(SHELL_SESSION_PROFILE_KIND)
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct AuthConfig {
    pub token: Option<String>,
}

impl AuthConfig {
    fn is_empty(&self) -> bool {
        self.token.is_none()
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub struct ProfileConfig {
    #[serde(default, skip_serializing_if = "AuthConfig::is_empty")]
    pub auth: AuthConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
/// Persistent configuration for CodSpeed CLI.
///
/// Stored at `~/.config/codspeed/config.yaml` by default. The `auth` field is
/// kept for backward compatibility with older config files and is migrated into
/// `profiles.default` when the config is loaded.
pub struct CodSpeedConfig {
    #[serde(default, skip_serializing_if = "AuthConfig::is_empty")]
    pub auth: AuthConfig,
    #[serde(skip, default = "default_api_url")]
    pub api_url: String,
    #[serde(skip, default = "default_upload_url")]
    pub upload_url: String,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
    #[serde(skip, default = "default_profile_name")]
    selected_profile: String,
}

fn default_profile_name() -> String {
    DEFAULT_PROFILE_NAME.to_owned()
}

fn default_api_url() -> String {
    DEFAULT_API_URL.to_owned()
}

fn default_upload_url() -> String {
    DEFAULT_UPLOAD_URL.to_owned()
}

/// Get the path to the configuration file, following the XDG Base Directory Specification
/// at https://specifications.freedesktop.org/basedir-spec/basedir-spec-latest.html
///
/// If config_name is None, returns ~/.config/codspeed/config.yaml (default)
/// If config_name is Some, returns ~/.config/codspeed/{config_name}.yaml
fn get_configuration_file_path(config_name: Option<&str>) -> PathBuf {
    let config_dir = env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = env::var("HOME").expect("HOME env variable not set");
            PathBuf::from(home).join(".config")
        });
    let config_dir = config_dir.join("codspeed");

    match config_name {
        Some(name) => config_dir.join(format!("{name}.yaml")),
        None => config_dir.join("config.yaml"),
    }
}

impl Default for CodSpeedConfig {
    fn default() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(DEFAULT_PROFILE_NAME.to_owned(), ProfileConfig::default());

        Self {
            auth: AuthConfig::default(),
            api_url: default_api_url(),
            upload_url: default_upload_url(),
            profiles,
            selected_profile: default_profile_name(),
        }
    }
}

impl CodSpeedConfig {
    /// Load the configuration. If it does not exist, return a default configuration.
    ///
    /// If oauth_token_override is provided, the token from the selected profile will be
    /// ignored when resolving the effective configuration.
    pub fn load_with_override(
        config_name: Option<&str>,
        oauth_token_override: Option<&str>,
    ) -> Result<Self> {
        Self::load_with_profile(config_name, None, oauth_token_override, None, None, false)
    }

    pub fn load_with_profile(
        config_name: Option<&str>,
        profile_name: Option<&str>,
        oauth_token_override: Option<&str>,
        api_url_override: Option<&str>,
        upload_url_override: Option<&str>,
        allow_missing_profile: bool,
    ) -> Result<Self> {
        let config_path = get_configuration_file_path(config_name);

        let mut config = match fs::read(&config_path) {
            Ok(config_str) => {
                let config: CodSpeedConfig =
                    serde_yaml::from_slice(&config_str).context(format!(
                        "Failed to parse CodSpeed config at {}",
                        config_path.display()
                    ))?;
                debug!("Config loaded from {}", config_path.display());
                config
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                debug!("Config file not found at {}", config_path.display());
                CodSpeedConfig::default()
            }
            Err(e) => bail!("Failed to load config: {e}"),
        };

        config.migrate_legacy_auth();
        config.ensure_default_profile();
        config.resolve_selected_profile(
            profile_name,
            oauth_token_override,
            api_url_override,
            upload_url_override,
            allow_missing_profile,
        )?;

        Ok(config)
    }

    /// Persist changes to the configuration
    pub fn persist(&mut self, config_name: Option<&str>) -> Result<()> {
        self.sync_effective_profile();

        let config_path = get_configuration_file_path(config_name);
        fs::create_dir_all(config_path.parent().unwrap())?;

        let mut persisted = self.clone();
        persisted.auth = AuthConfig::default();

        let config_str = serde_yaml::to_string(&persisted)?;
        fs::write(&config_path, config_str)?;
        debug!("Config written to {}", config_path.display());

        Ok(())
    }

    pub fn selected_profile_name(&self) -> &str {
        &self.selected_profile
    }

    pub fn profile(&self, profile_name: &str) -> Option<&ProfileConfig> {
        self.profiles.get(profile_name)
    }

    pub fn profile_mut(&mut self, profile_name: &str) -> &mut ProfileConfig {
        self.profiles.entry(profile_name.to_owned()).or_default()
    }

    fn resolve_selected_profile(
        &mut self,
        profile_name: Option<&str>,
        oauth_token_override: Option<&str>,
        api_url_override: Option<&str>,
        upload_url_override: Option<&str>,
        allow_missing_profile: bool,
    ) -> Result<()> {
        let selected_profile_name = match profile_name {
            Some(name) => name.to_owned(),
            None => load_shell_session_profile()
                .unwrap_or_default()
                .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_owned()),
        };
        let profile = match self.profile(&selected_profile_name) {
            Some(profile) => profile.clone(),
            None if allow_missing_profile => ProfileConfig::default(),
            None => {
                bail!(
                    "CodSpeed profile `{selected_profile_name}` does not exist. Run `codspeed profile set {selected_profile_name}` to create it."
                );
            }
        };

        self.selected_profile = selected_profile_name;
        self.auth = AuthConfig {
            token: oauth_token_override
                .map(ToOwned::to_owned)
                .or(profile.auth.token),
        };
        self.api_url = api_url_override
            .map(ToOwned::to_owned)
            .or(profile.api_url)
            .unwrap_or_else(default_api_url);
        self.upload_url = upload_url_override
            .map(ToOwned::to_owned)
            .or(profile.upload_url)
            .unwrap_or_else(default_upload_url);

        Ok(())
    }

    fn migrate_legacy_auth(&mut self) {
        if self.auth.token.is_none() {
            return;
        }

        let token = self.auth.token.take();
        let profile = self.profile_mut(DEFAULT_PROFILE_NAME);
        if profile.auth.token.is_none() {
            profile.auth.token = token;
        }
    }

    fn ensure_default_profile(&mut self) {
        self.profiles
            .entry(DEFAULT_PROFILE_NAME.to_owned())
            .or_default();
    }

    fn sync_effective_profile(&mut self) {
        let auth = self.auth.clone();
        let api_url = self.api_url.clone();
        let upload_url = self.upload_url.clone();
        let selected_profile = self.selected_profile.clone();
        let profile = self.profile_mut(&selected_profile);

        profile.auth = auth;
        profile.api_url = (api_url != DEFAULT_API_URL).then_some(api_url);
        profile.upload_url = (upload_url != DEFAULT_UPLOAD_URL).then_some(upload_url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_auth_into_default_profile() {
        let mut config: CodSpeedConfig = serde_yaml::from_str(
            r#"
auth:
  token: old-token
"#,
        )
        .unwrap();

        config.migrate_legacy_auth();

        assert_eq!(config.auth.token, None);
        assert_eq!(
            config.profiles[DEFAULT_PROFILE_NAME].auth.token.as_deref(),
            Some("old-token")
        );
    }

    #[test]
    fn resolves_profile_values_with_overrides() {
        let mut config = CodSpeedConfig::default();
        let profile = config.profile_mut("staging");
        profile.auth.token = Some("profile-token".into());
        profile.api_url = Some("https://gql.staging.example/".into());
        profile.upload_url = Some("https://api.staging.example/upload".into());

        config
            .resolve_selected_profile(
                Some("staging"),
                Some("override-token"),
                Some("https://gql.override.example/"),
                None,
                false,
            )
            .unwrap();

        assert_eq!(config.selected_profile_name(), "staging");
        assert_eq!(config.auth.token.as_deref(), Some("override-token"));
        assert_eq!(config.api_url, "https://gql.override.example/");
        assert_eq!(config.upload_url, "https://api.staging.example/upload");
    }
}
