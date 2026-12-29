use crate::config::AlertsConfig;
use chrono::{DateTime, Duration, Utc};
use reqwest::Client;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tracing::{debug, warn};

#[derive(Clone, Copy)]
pub enum AlertSeverity {
    Error,
    Warn,
    Info,
}

impl AlertSeverity {
    fn color(self) -> u32 {
        match self {
            AlertSeverity::Error => 0xf38ba8,
            AlertSeverity::Warn => 0xf9e2af,
            AlertSeverity::Info => 0xa6e3a1,
        }
    }
}

#[derive(Clone)]
pub struct DiscordNotifier {
    webhook_url: Option<String>,
    hostname: String,
    cooldown_secs: i64,
    http: Client,
    last_sent: Arc<Mutex<HashMap<String, DateTime<Utc>>>>,
}

impl DiscordNotifier {
    pub fn new(cfg: &AlertsConfig, webhook_url: Option<String>) -> Self {
        let hostname = cfg
            .hostname
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("HOSTNAME").ok())
            .unwrap_or_else(|| "pawsoul".to_string());
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();

        Self {
            webhook_url,
            hostname,
            cooldown_secs: cfg.cooldown_secs as i64,
            http,
            last_sent: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_configured(&self) -> bool {
        self.webhook_url.is_some()
    }

    pub fn notify(&self, key: &str, severity: AlertSeverity, title: &str, description: &str) {
        let Some(url) = self.webhook_url.clone() else {
            return;
        };

        let now = Utc::now();
        {
            let mut map = self.last_sent.lock().unwrap();
            if let Some(prev) = map.get(key)
                && now < *prev + Duration::seconds(self.cooldown_secs)
            {
                debug!(key, "suppressing duplicate discord alert within cooldown");
                return;
            }
            map.insert(key.to_string(), now);
        }

        let payload = self.build_payload(severity, title, description);
        let http = self.http.clone();
        let key_owned = key.to_string();
        tokio::spawn(async move {
            match http.post(&url).json(&payload).send().await {
                Ok(resp) if !resp.status().is_success() => {
                    warn!(
                        key = %key_owned,
                        status = %resp.status(),
                        "discord webhook returned non-success status"
                    );
                }
                Err(e) => {
                    warn!(key = %key_owned, error = %e.without_url(), "discord webhook request failed");
                }
                _ => {}
            }
        });
    }

    pub async fn send_test(&self) -> anyhow::Result<()> {
        let Some(url) = &self.webhook_url else {
            anyhow::bail!("discord_webhook_url is not configured");
        };
        let now = Utc::now();
        {
            let mut map = self.last_sent.lock().unwrap();
            if let Some(prev) = map.get("__test__")
                && now < *prev + Duration::seconds(30)
            {
                anyhow::bail!("test webhook rate-limited (try again in 30s)");
            }
            map.insert("__test__".to_string(), now);
        }
        let payload = self.build_payload(
            AlertSeverity::Info,
            "pawsoul webhook test",
            "discord alerts are wired up and working!",
        );
        let resp = self
            .http
            .post(url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("discord webhook request failed: {}", e.without_url()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            anyhow::bail!("discord webhook returned {status}: {text}");
        }
        Ok(())
    }

    fn build_payload(
        &self,
        severity: AlertSeverity,
        title: &str,
        description: &str,
    ) -> serde_json::Value {
        serde_json::json!({
            "username": "pawsoul",
            "allowed_mentions": { "parse": [] },
            "embeds": [
                {
                    "title": format!("[{}] {}", self.hostname, title),
                    "description": description,
                    "color": severity.color(),
                    "timestamp": Utc::now().to_rfc3339(),
                }
            ]
        })
    }
}
