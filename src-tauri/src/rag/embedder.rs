use anyhow::{Context, Result};
use log::{debug, warn};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Embedding API request timeout (seconds)
const REQUEST_TIMEOUT_SECS: u64 = 60;
/// Embedding API connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 10;
/// Maximum allowed embedding vector dimensions
const MAX_EMBEDDING_DIMENSIONS: usize = 8192;

/// Ollama Embedding API client
pub struct OllamaEmbedder {
    client: Client,
    endpoint: String,
    model: String,
    expected_dimensions: Option<usize>,
}

#[derive(Debug, Serialize)]
struct EmbedRequest {
    model: String,
    input: String,
}

#[derive(Debug, Deserialize)]
struct EmbedResponse {
    embeddings: Vec<Vec<f32>>,
}

impl OllamaEmbedder {
    pub fn new(endpoint: &str, model: &str) -> Self {
        // Warn if endpoint is not localhost
        warn_if_non_localhost(endpoint, "Ollama Embedding");

        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            client,
            endpoint: endpoint.to_string(),
            model: model.to_string(),
            expected_dimensions: None,
        }
    }

    /// Convert text to an embedding vector
    pub fn embed(&mut self, text: &str) -> Result<Vec<f32>> {
        let url = format!("{}/api/embed", self.endpoint);

        let request = EmbedRequest {
            model: self.model.clone(),
            input: text.to_string(),
        };

        debug!(
            "Generating embedding: \"{}...\"",
            &text.chars().take(50).collect::<String>()
        );

        let response = self
            .client
            .post(&url)
            .json(&request)
            .send()
            .with_context(|| "Failed to connect to Ollama Embedding API")?;

        if !response.status().is_success() {
            anyhow::bail!(
                "Ollama Embedding API error: status code {}",
                response.status()
            );
        }

        let result: EmbedResponse = response
            .json()
            .with_context(|| "Failed to parse Embedding API response")?;

        let embedding = result
            .embeddings
            .into_iter()
            .next()
            .with_context(|| "Empty response returned from Embedding API")?;

        // Validate vector dimensions
        if embedding.len() > MAX_EMBEDDING_DIMENSIONS {
            anyhow::bail!(
                "Embedding vector dimensions exceed limit: {} (limit: {})",
                embedding.len(),
                MAX_EMBEDDING_DIMENSIONS
            );
        }

        // Record dimensions on first retrieval, then verify consistency
        match self.expected_dimensions {
            None => {
                debug!("Recorded embedding dimensions: {}", embedding.len());
                self.expected_dimensions = Some(embedding.len());
            }
            Some(expected) if embedding.len() != expected => {
                anyhow::bail!(
                    "Embedding vector dimension mismatch: {} (expected: {})",
                    embedding.len(),
                    expected
                );
            }
            _ => {}
        }

        Ok(embedding)
    }
}

/// Warn if the endpoint is not localhost
fn warn_if_non_localhost(endpoint: &str, service_name: &str) {
    if let Ok(url) = reqwest::Url::parse(endpoint) {
        let host = url.host_str().unwrap_or("");
        let is_local = host == "localhost"
            || host == "127.0.0.1"
            || host == "::1"
            || host == "[::1]"
            || host == "0.0.0.0";
        if !is_local {
            warn!(
                "Security warning: {} endpoint ({}) is not localhost. \
                 Using plaintext HTTP, which is vulnerable to man-in-the-middle attacks and eavesdropping.",
                service_name, endpoint
            );
        }
    }
}
