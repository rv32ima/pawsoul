use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub soulseek: SoulseekConfig,
    #[serde(default)]
    pub directories: DirectoriesConfig,
    #[serde(default)]
    pub shares: SharesConfig,
    #[serde(default)]
    pub alerts: AlertsConfig,
    #[serde(default)]
    pub chat: ChatConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ChatConfig {
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_file: Option<PathBuf>,
    #[serde(default = "default_data_dir")]
    pub data_dir: PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            api_key: None,
            api_key_file: None,
            data_dir: default_data_dir(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SoulseekConfig {
    #[serde(default = "default_slsk_host")]
    pub host: String,
    #[serde(default = "default_slsk_port")]
    pub port: u16,
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    #[serde(default = "default_true")]
    pub enable_listen: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub username_file: Option<PathBuf>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub password_file: Option<PathBuf>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub picture_file: Option<PathBuf>,
    #[serde(default = "default_upload_slots")]
    pub upload_slots: usize,
    #[serde(default)]
    pub accept_children: bool,
}

impl Default for SoulseekConfig {
    fn default() -> Self {
        Self {
            host: default_slsk_host(),
            port: default_slsk_port(),
            listen_port: default_listen_port(),
            enable_listen: true,
            username: None,
            username_file: None,
            password: None,
            password_file: None,
            description: String::new(),
            picture_file: None,
            upload_slots: default_upload_slots(),
            accept_children: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DirectoriesConfig {
    #[serde(default = "default_downloads_dir")]
    pub downloads: PathBuf,
    #[serde(default = "default_incomplete_dir")]
    pub incomplete: PathBuf,
}

impl Default for DirectoriesConfig {
    fn default() -> Self {
        Self {
            downloads: default_downloads_dir(),
            incomplete: default_incomplete_dir(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SharesConfig {
    #[serde(default)]
    pub directories: Vec<PathBuf>,
    #[serde(default = "default_debounce_ms")]
    pub watch_debounce_ms: u64,
    #[serde(default = "default_true")]
    pub watch: bool,
}

impl Default for SharesConfig {
    fn default() -> Self {
        Self {
            directories: Vec::new(),
            watch_debounce_ms: default_debounce_ms(),
            watch: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AlertsConfig {
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default = "default_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default)]
    pub discord_webhook_url: Option<String>,
    #[serde(default)]
    pub discord_webhook_url_file: Option<PathBuf>,
    /// Fire a suspected silent search-ban alert after this many consecutive
    /// completed searches return zero responses.
    #[serde(default = "default_empty_search_threshold")]
    pub empty_search_ban_threshold: u32,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        Self {
            hostname: None,
            cooldown_secs: default_cooldown_secs(),
            discord_webhook_url: None,
            discord_webhook_url_file: None,
            empty_search_ban_threshold: default_empty_search_threshold(),
        }
    }
}

fn default_listen() -> String {
    "127.0.0.1:5030".to_string()
}
fn default_data_dir() -> PathBuf {
    PathBuf::from("/var/lib/pawsoul")
}
fn default_slsk_host() -> String {
    "server.slsknet.org".to_string()
}
fn default_slsk_port() -> u16 {
    2416
}
fn default_listen_port() -> u16 {
    50300
}
fn default_upload_slots() -> usize {
    10
}
fn default_downloads_dir() -> PathBuf {
    PathBuf::from("/media/downloads/slskd/complete")
}
fn default_incomplete_dir() -> PathBuf {
    PathBuf::from("/media/downloads/slskd/incomplete")
}
fn default_debounce_ms() -> u64 {
    2000
}
fn default_cooldown_secs() -> u64 {
    900
}
fn default_empty_search_threshold() -> u32 {
    8
}
fn default_true() -> bool {
    true
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("failed to parse config {}", path.display()))?;
        Ok(cfg)
    }

    pub fn resolve_username(&self) -> Result<String> {
        resolve_secret(
            &["PAWSOUL_USERNAME", "SLSKD_SLSK_USERNAME"],
            self.soulseek.username.as_deref(),
            self.soulseek.username_file.as_deref(),
        )?
        .context("soulseek username not configured (set soulseek.username, username_file, PAWSOUL_USERNAME, or SLSKD_SLSK_USERNAME)")
    }

    pub fn resolve_password(&self) -> Result<String> {
        resolve_secret(
            &["PAWSOUL_PASSWORD", "SLSKD_SLSK_PASSWORD"],
            self.soulseek.password.as_deref(),
            self.soulseek.password_file.as_deref(),
        )?
        .context("soulseek password not configured (set soulseek.password, password_file, PAWSOUL_PASSWORD, or SLSKD_SLSK_PASSWORD)")
    }

    pub fn resolve_api_key(&self) -> Result<Option<String>> {
        let raw = resolve_secret(
            &["PAWSOUL_API_KEY", "SLSKD_API_KEY"],
            self.server.api_key.as_deref(),
            self.server.api_key_file.as_deref(),
        )?;
        Ok(raw.and_then(|v| extract_api_key(&v)))
    }

    pub fn resolve_discord_webhook(&self) -> Result<Option<String>> {
        resolve_secret(
            &["PAWSOUL_DISCORD_WEBHOOK_URL"],
            self.alerts.discord_webhook_url.as_deref(),
            self.alerts.discord_webhook_url_file.as_deref(),
        )
    }

    pub fn load_picture(&self) -> Result<Option<Vec<u8>>> {
        let Some(path) = &self.soulseek.picture_file else {
            return Ok(None);
        };
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read profile picture {}", path.display()))?;
        Ok(Some(bytes))
    }
}

fn resolve_secret(
    env_names: &[&str],
    inline: Option<&str>,
    file: Option<&Path>,
) -> Result<Option<String>> {
    for env_name in env_names {
        if let Ok(val) = std::env::var(env_name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_string()));
            }
        }
    }
    if let Some(p) = file {
        let contents = std::fs::read_to_string(p)
            .with_context(|| format!("failed to read secret file {}", p.display()))?;
        let trimmed = contents.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }
    if let Some(val) = inline {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }
    Ok(None)
}

/// Extracts the bare API key from either a plain key string or slskd's
/// `SLSKD_API_KEY` syntax (`role=administrator;cidr=127.0.0.1/32,::1/128;<key>`).
fn extract_api_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains(';') {
        return Some(trimmed.to_string());
    }
    let key = trimmed
        .split(';')
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .find(|seg| {
            !seg.split_once('=').is_some_and(|(k, v)| {
                !v.is_empty()
                    && matches!(
                        k.trim().to_ascii_lowercase().as_str(),
                        "role" | "cidr" | "name" | "key"
                    )
            })
        })
        .or_else(|| {
            trimmed.split(';').map(str::trim).find_map(|seg| {
                let (k, v) = seg.split_once('=')?;
                (k.trim().eq_ignore_ascii_case("key") && !v.trim().is_empty()).then(|| v.trim())
            })
        });
    key.map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_api_key_handles_plain_and_slskd_format() {
        assert_eq!(
            extract_api_key("mysecretkey123").as_deref(),
            Some("mysecretkey123")
        );
        assert_eq!(
            extract_api_key("role=administrator;cidr=127.0.0.1/32,::1/128;abc123def456").as_deref(),
            Some("abc123def456")
        );
        assert_eq!(
            extract_api_key("role=readonly;key=explicitkey").as_deref(),
            Some("explicitkey")
        );
        assert_eq!(extract_api_key("   "), None);
    }
}
