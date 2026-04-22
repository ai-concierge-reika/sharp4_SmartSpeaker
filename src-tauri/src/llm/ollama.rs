use anyhow::Result;
use log::{info, warn};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;
use thiserror::Error;

use crate::config::LlmConfig;

/// Non-streaming request timeout (seconds)
/// Extra time allowed for initial VRAM model loading
const REQUEST_TIMEOUT_SECS: u64 = 300;
/// Streaming connection timeout (seconds) - wait time until response starts
/// Accounts for GPU environments where initial model loading takes time
const STREAM_CONNECT_TIMEOUT_SECS: u64 = 120;

/// Errors related to LLM processing
#[derive(Debug, Error)]
pub enum LlmError {
    #[error("Failed to connect to Ollama API: {0}")]
    ConnectionError(String),
}

/// Single chunk of /api/chat streaming response
#[derive(Debug, Deserialize)]
pub struct ChatStreamChunk {
    pub message: ChatStreamMessage,
    pub done: bool,
}

/// Message part within /api/chat streaming response
#[derive(Debug, Deserialize)]
pub struct ChatStreamMessage {
    #[serde(default)]
    pub content: String,
}

/// Message for /api/chat request
#[derive(Debug, Clone, serde::Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// LLM engine using Ollama
pub struct OllamaLlm {
    client: Client,
    endpoint: String,
    model: String,
    system_prompt: String,
}

impl OllamaLlm {
    /// Create an OllamaLlm instance from configuration
    ///
    /// # Arguments
    /// * `config` - LLM configuration
    ///
    /// # Returns
    /// Initialized OllamaLlm instance
    pub fn new(config: &LlmConfig) -> Result<Self> {
        info!(
            "Ollama LLM initialization: endpoint={}, model={}",
            config.endpoint, config.model
        );

        // Warning for non-localhost endpoints
        warn_if_non_localhost(&config.endpoint, "Ollama");

        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(STREAM_CONNECT_TIMEOUT_SECS))
            .build()
            .map_err(|e| {
                LlmError::ConnectionError(format!("Failed to build HTTP client: {}", e))
            })?;

        Ok(Self {
            client,
            endpoint: config.endpoint.clone(),
            model: config.model.clone(),
            system_prompt: config.system_prompt.clone(),
        })
    }

    /// Check Ollama server connection
    pub fn health_check(&self) -> Result<bool> {
        let url = format!("{}/api/tags", self.endpoint);

        match self.client.get(&url).send() {
            Ok(response) => Ok(response.status().is_success()),
            Err(_) => Ok(false),
        }
    }

    /// Get endpoint URL
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Get model name
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Get system prompt
    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    /// Update model name at runtime
    #[allow(dead_code)]
    pub fn set_model(&mut self, model: &str) {
        self.model = model.to_string();
    }

    /// Update system prompt at runtime
    #[allow(dead_code)]
    pub fn set_system_prompt(&mut self, prompt: &str) {
        self.system_prompt = prompt.to_string();
    }

    /// Update endpoint URL at runtime
    #[allow(dead_code)]
    pub fn set_endpoint(&mut self, endpoint: &str) {
        self.endpoint = endpoint.to_string();
    }
}

/// Warn if endpoint is not localhost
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
                 Plain HTTP communication poses risk of man-in-the-middle attacks and eavesdropping. \
                 HTTPS is strongly recommended.",
                service_name, endpoint
            );
            if url.scheme() != "https" {
                warn!(
                    "Security warning: {} endpoint is not using HTTPS.",
                    service_name
                );
            }
        }
    }
}
