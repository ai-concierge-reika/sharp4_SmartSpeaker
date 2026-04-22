use anyhow::{Context, Result};
use log::info;
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;

use crate::config::WebSearchConfig;

const REQUEST_TIMEOUT_SECS: u64 = 15;
const CONNECT_TIMEOUT_SECS: u64 = 5;
const BRAVE_SEARCH_URL: &str = "https://api.search.brave.com/res/v1/web/search";

/// Brave Search API client
pub struct WebSearchClient {
    client: Client,
    api_key: String,
    max_results: usize,
}

#[derive(Debug, Deserialize)]
struct BraveSearchResponse {
    #[serde(default)]
    web: Option<BraveWebResults>,
}

#[derive(Debug, Deserialize)]
struct BraveWebResults {
    #[serde(default)]
    results: Vec<BraveWebResult>,
}

#[derive(Debug, Deserialize)]
struct BraveWebResult {
    title: String,
    #[serde(default)]
    description: String,
    url: String,
}

impl WebSearchClient {
    pub fn new(config: &WebSearchConfig) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .with_context(|| "Failed to build web search HTTP client")?;

        Ok(Self {
            client,
            api_key: config.api_key.clone(),
            max_results: config.max_results,
        })
    }

    /// Execute a web search and return formatted text to pass to the LLM
    pub fn search(&self, query: &str) -> Result<String> {
        info!("Executing web search: \"{}\"", query);

        let response = self
            .client
            .get(BRAVE_SEARCH_URL)
            .header("X-Subscription-Token", &self.api_key)
            .header("Accept", "application/json")
            .query(&[
                ("q", query),
                ("count", &self.max_results.to_string()),
                ("search_lang", "jp"),
                ("ui_lang", "ja-JP"),
            ])
            .send()
            .with_context(|| "Failed to send Brave Search API request")?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            anyhow::bail!("Brave Search API error: status {} — {}", status, body);
        }

        let search_result: BraveSearchResponse = response
            .json()
            .with_context(|| "Failed to parse Brave Search response")?;

        let results = search_result.web.map(|w| w.results).unwrap_or_default();

        if results.is_empty() {
            info!("Web search: no results");
            return Ok("検索結果が見つかりませんでした。".to_string());
        }

        let formatted = results
            .iter()
            .enumerate()
            .map(|(i, r)| {
                format!(
                    "{}. {} — {} (出典: {})",
                    i + 1,
                    r.title,
                    r.description,
                    r.url
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let output = format!("「{}」の検索結果:\n{}", query, formatted);

        info!("Web search complete: {} results", results.len());
        Ok(output)
    }

    /// API connectivity check (performs a lightweight search)
    pub fn health_check(&self) -> bool {
        self.client
            .get(BRAVE_SEARCH_URL)
            .header("X-Subscription-Token", &self.api_key)
            .header("Accept", "application/json")
            .query(&[("q", "test"), ("count", "1")])
            .send()
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }
}
