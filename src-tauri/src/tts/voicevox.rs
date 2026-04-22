use anyhow::Result;
use log::{info, warn};
use reqwest::blocking::Client;
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

use crate::config::TtsConfig;

/// TTS API request timeout (seconds)
const REQUEST_TIMEOUT_SECS: u64 = 60;
/// TTS API connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 10;
/// Maximum audio data size (50MB - upper limit for long text synthesis)
const MAX_AUDIO_SIZE: usize = 50 * 1024 * 1024;

/// Errors related to TTS processing
#[derive(Debug, Error)]
#[allow(clippy::enum_variant_names)]
pub enum TtsError {
    #[error("Failed to connect to VOICEVOX API: {0}")]
    ConnectionError(String),

    #[error("Failed to create audio query: {0}")]
    AudioQueryError(String),

    #[error("Speech synthesis failed: {0}")]
    SynthesisError(String),
}

/// Speech synthesis engine using VOICEVOX
pub struct VoicevoxTts {
    client: Client,
    endpoint: String,
    speaker_id: i32,
    speed: f32,
}

impl VoicevoxTts {
    /// Create a VoicevoxTts instance from configuration
    ///
    /// # Arguments
    /// * `config` - TTS configuration
    ///
    /// # Returns
    /// Initialized VoicevoxTts instance
    pub fn new(config: &TtsConfig) -> Result<Self> {
        info!(
            "VOICEVOX TTS initialization: endpoint={}, speaker_id={}",
            config.endpoint, config.speaker_id
        );

        // Warning for non-localhost endpoints
        warn_if_non_localhost(&config.endpoint, "VOICEVOX");

        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .map_err(|e| {
                TtsError::ConnectionError(format!("Failed to build HTTP client: {}", e))
            })?;

        Ok(Self {
            client,
            endpoint: config.endpoint.clone(),
            speaker_id: config.speaker_id,
            speed: config.speed,
        })
    }

    /// Get endpoint URL
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Get speaker ID
    pub fn speaker_id(&self) -> i32 {
        self.speaker_id
    }

    /// Get speech speed
    pub fn speed(&self) -> f32 {
        self.speed
    }

    /// Update speaker ID at runtime
    #[allow(dead_code)]
    pub fn set_speaker_id(&mut self, id: i32) {
        self.speaker_id = id;
    }

    /// Update speech speed at runtime
    #[allow(dead_code)]
    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed;
    }

    /// Update endpoint URL at runtime
    #[allow(dead_code)]
    pub fn set_endpoint(&mut self, endpoint: &str) {
        self.endpoint = endpoint.to_string();
    }

    /// Check VOICEVOX server connection
    pub fn health_check(&self) -> Result<bool> {
        let url = format!("{}/version", self.endpoint);

        match self.client.get(&url).send() {
            Ok(response) => Ok(response.status().is_success()),
            Err(_) => Ok(false),
        }
    }
}

/// Standalone TTS synthesis function (to avoid Send constraint)
///
/// Accepts required parameters and HTTP client directly for calling
/// from threads that cannot hold a `VoicevoxTts` instance.
pub fn synthesize_with_client(
    client: &Client,
    endpoint: &str,
    speaker_id: i32,
    speed: f32,
    text: &str,
) -> Result<Vec<u8>> {
    // 1. Create audio_query
    let query_url = format!(
        "{}/audio_query?text={}&speaker={}",
        endpoint,
        urlencoding::encode(text),
        speaker_id
    );

    let response = client
        .post(&query_url)
        .send()
        .map_err(|e| TtsError::ConnectionError(e.to_string()))?;

    if !response.status().is_success() {
        return Err(
            TtsError::AudioQueryError(format!("Status code: {}", response.status())).into(),
        );
    }

    let mut query: Value = response
        .json()
        .map_err(|e| TtsError::AudioQueryError(e.to_string()))?;

    // Set speech speed
    if let Some(obj) = query.as_object_mut() {
        obj.insert("speedScale".to_string(), Value::from(speed));
    }

    // 2. Execute synthesis
    let synth_url = format!("{}/synthesis?speaker={}", endpoint, speaker_id);

    let response = client
        .post(&synth_url)
        .header("Content-Type", "application/json")
        .json(&query)
        .send()
        .map_err(|e| TtsError::ConnectionError(e.to_string()))?;

    if !response.status().is_success() {
        return Err(TtsError::SynthesisError(format!("Status code: {}", response.status())).into());
    }

    let audio = response
        .bytes()
        .map_err(|e| TtsError::SynthesisError(e.to_string()))?
        .to_vec();

    if audio.len() > MAX_AUDIO_SIZE {
        return Err(TtsError::SynthesisError(format!(
            "Audio data exceeds maximum size: {} bytes (limit: {} bytes)",
            audio.len(),
            MAX_AUDIO_SIZE
        ))
        .into());
    }

    Ok(audio)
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
