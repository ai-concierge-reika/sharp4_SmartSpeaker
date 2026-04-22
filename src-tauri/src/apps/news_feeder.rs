use anyhow::Result;
use log::{info, warn};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;

/// API response timeout (seconds)
/// Longer timeout because news refresh involves scraping + LLM summarization
const REQUEST_TIMEOUT_SECS: u64 = 120;
/// API connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 5;
/// Timeout for normal requests (e.g., status retrieval)
const SHORT_TIMEOUT_SECS: u64 = 10;

/// News feeder API client
pub struct NewsFeederClient {
    /// For refresh requests (longer timeout)
    client: Client,
    /// For status retrieval (shorter timeout)
    short_client: Client,
    endpoint: String,
}

#[derive(Debug, Deserialize)]
struct StatusResponse {
    #[allow(dead_code)]
    status: String,
    article_count: Option<u32>,
    last_updated: Option<String>,
    has_data: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RefreshResponse {
    success: bool,
    message: String,
    article_count: u32,
}

impl NewsFeederClient {
    pub fn new(endpoint: &str) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()?;

        let short_client = Client::builder()
            .timeout(Duration::from_secs(SHORT_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()?;

        if !endpoint.contains("localhost") && !endpoint.contains("127.0.0.1") {
            warn!("News feeder endpoint is not localhost: {}", endpoint);
        }

        Ok(Self {
            client,
            short_client,
            endpoint: endpoint.trim_end_matches('/').to_string(),
        })
    }

    /// Health check
    pub fn health_check(&self) -> bool {
        match self
            .short_client
            .get(format!("{}/api/status", self.endpoint))
            .send()
        {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    /// Retrieve the latest news summary
    pub fn get_latest_news(&self) -> Result<String> {
        let url = format!("{}/api/status", self.endpoint);
        info!("Calling news API: {}", url);

        let resp = self.short_client.get(&url).send()?;
        if !resp.status().is_success() {
            anyhow::bail!("News API error: status {}", resp.status());
        }

        let status: StatusResponse = resp.json()?;

        if status.has_data != Some(true) {
            return Ok(
                "まだニュースデータがありません。「ニュース更新して」と言ってください。"
                    .to_string(),
            );
        }

        // Generate text from status information
        let article_count = status.article_count.unwrap_or(0);
        let last_updated = status.last_updated.as_deref().unwrap_or("不明");

        Ok(format!(
            "最新のニュースは{}件の記事があります。最終更新は{}です。詳しい内容はニュースアプリで確認できます。",
            article_count, last_updated
        ))
    }

    /// Refresh news (may take a while)
    pub fn refresh_news(&self, topic: Option<&str>) -> Result<String> {
        let url = format!("{}/api/refresh", self.endpoint);
        info!("Calling news refresh API: {}", url);

        let mut body = serde_json::json!({});
        if let Some(t) = topic {
            body["topic"] = serde_json::Value::String(t.to_string());
        }

        let resp = self.client.post(&url).json(&body).send()?;

        if !resp.status().is_success() {
            anyhow::bail!("News refresh API error: status {}", resp.status());
        }

        let result: RefreshResponse = resp.json()?;

        if result.success {
            Ok(format!(
                "ニュースを更新しました。{}件の記事を収集しました。",
                result.article_count
            ))
        } else {
            Ok(format!("ニュースの更新に失敗しました。{}", result.message))
        }
    }

    /// Determine and execute the appropriate API call based on the query string
    pub fn handle_query(&self, query: &str) -> Result<String> {
        if query.contains("更新") || query.contains("リフレッシュ") {
            self.refresh_news(None)
        } else {
            self.get_latest_news()
        }
    }
}
