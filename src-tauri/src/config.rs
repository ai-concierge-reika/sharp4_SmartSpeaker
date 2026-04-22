use anyhow::{Context, Result};
use log::{info, warn};
use serde::Deserialize;
use std::fs;
use std::path::Path;

use crate::secrets;

/// Application configuration
#[derive(Debug, Deserialize)]
pub struct Config {
    pub audio: AudioConfig,
    pub wakeword: WakewordConfig,
    pub stt: SttConfig,
    pub llm: LlmConfig,
    pub tts: TtsConfig,
    #[serde(default)]
    pub music: MusicConfig,
    #[serde(default)]
    pub apps: AppsConfig,
    #[serde(default)]
    pub rag: RagConfig,
    #[serde(default)]
    pub gui: GuiConfig,
}

/// GUI display config
#[derive(Debug, Deserialize)]
pub struct GuiConfig {
    /// Display name for the user's messages in the conversation panel
    #[serde(default = "default_user_name")]
    pub user_name: String,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            user_name: default_user_name(),
        }
    }
}

fn default_user_name() -> String {
    "You".to_string()
}

/// Escape a string value as a TOML basic string literal (quoted, with escapes).
pub fn toml_string_literal(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", escaped)
}

/// Line-level replacement of a single `key = value` under `[section]` in a TOML
/// document. Preserves comments and formatting. Returns the updated content.
/// If the section or key is missing, returns the original content unchanged.
pub fn update_settings_field(content: &str, section: &str, key: &str, value_toml: &str) -> String {
    let mut lines: Vec<String> = content.lines().map(String::from).collect();
    let mut in_section = false;
    let mut done = false;

    for line in lines.iter_mut() {
        if done {
            break;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            if let Some(end) = trimmed.find(']') {
                let name = &trimmed[1..end];
                in_section = name == section;
                continue;
            }
        }
        if in_section {
            if let Some(eq_pos) = trimmed.find('=') {
                let k = trimmed[..eq_pos].trim();
                if k == key {
                    let indent: String =
                        line.chars().take_while(|c| c.is_whitespace()).collect();
                    *line = format!("{}{} = {}", indent, key, value_toml);
                    done = true;
                }
            }
        }
    }

    let mut new_content = lines.join("\n");
    if content.ends_with('\n') && !new_content.ends_with('\n') {
        new_content.push('\n');
    }
    new_content
}

/// Load character display name from a character TOML file
pub fn load_character_display_name(path: &str) -> Result<String> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read character file: {}", path))?;
    let character: CharacterConfig = toml::from_str(&content)
        .with_context(|| format!("Failed to parse character file: {}", path))?;
    Ok(character.name)
}

/// Wakeword detection config (Rustpotter)
#[derive(Debug, Deserialize)]
pub struct WakewordConfig {
    /// Path to wakeword file (.rpw)
    pub wakeword_path: String,
    /// Detection threshold (0.0-1.0, default 0.35)
    #[serde(default = "default_threshold")]
    pub threshold: f32,
    /// Average score threshold (0.0-1.0, default 0.15)
    #[serde(default = "default_avg_threshold")]
    pub avg_threshold: f32,
    /// Minimum consecutive detections to prevent false positives (default 3)
    #[serde(default = "default_min_scores")]
    pub min_scores: usize,
}

fn default_threshold() -> f32 {
    0.35
}

fn default_avg_threshold() -> f32 {
    0.15
}

fn default_min_scores() -> usize {
    3
}

/// Audio I/O config
#[derive(Debug, Deserialize)]
pub struct AudioConfig {
    /// Sample rate (typically 16000Hz)
    pub sample_rate: u32,
    /// Max recording duration (seconds)
    pub max_record_seconds: f32,
    /// Silence detection threshold (0.0-1.0)
    pub silence_threshold: f32,
    /// Silence duration to stop recording (seconds)
    pub silence_duration: f32,
    /// Input gain (1.0 = no change, default 1.0)
    #[serde(default = "default_input_gain")]
    pub input_gain: f32,
    /// RMS smoothing alpha (0.0-1.0, default 0.1). Lower = smoother, ignores transient noise.
    #[serde(default = "default_smoothing_alpha")]
    pub smoothing_alpha: f32,
    /// Relative threshold multiplier (default 3.0). Speech must be this many times above noise floor.
    #[serde(default = "default_relative_threshold_multiplier")]
    pub relative_threshold_multiplier: f32,
    /// Noise floor calibration duration (seconds, default 0.5)
    #[serde(default = "default_calibration_duration")]
    pub calibration_duration: f32,
    /// Silence debounce frame count (default 3). Consecutive silent frames needed before counting as silence.
    #[serde(default = "default_debounce_frames")]
    pub debounce_frames: usize,
}

fn default_input_gain() -> f32 {
    1.0
}

fn default_smoothing_alpha() -> f32 {
    0.1
}

fn default_relative_threshold_multiplier() -> f32 {
    3.0
}

fn default_calibration_duration() -> f32 {
    0.5
}

fn default_debounce_frames() -> usize {
    3
}

/// Speech-to-text (STT) config
#[derive(Debug, Deserialize)]
pub struct SttConfig {
    /// Path to Whisper model file
    pub model_path: String,
    /// Recognition language (e.g., "ja", "en")
    pub language: String,
    /// Use GPU (CUDA) (default: true)
    #[serde(default = "default_use_gpu")]
    pub use_gpu: bool,
    /// Use Flash Attention (default: true). Set to false if IM2COL failed error occurs.
    #[serde(default = "default_flash_attn")]
    pub flash_attn: bool,
}

fn default_use_gpu() -> bool {
    true
}

fn default_flash_attn() -> bool {
    true
}

/// LLM (Large Language Model) config
#[derive(Debug, Deserialize)]
pub struct LlmConfig {
    /// Ollama endpoint URL
    pub endpoint: String,
    /// Model name to use
    pub model: String,
    /// Base system prompt (character-independent rules)
    #[serde(default = "default_base_prompt")]
    pub base_prompt: String,
    /// Character file path (e.g., "config/characters/sakura.toml")
    #[serde(default = "default_character_file")]
    pub character_file: String,
    /// Assembled system prompt (generated after deserialization)
    #[serde(skip)]
    pub system_prompt: String,
}

/// Character definition file structure
#[derive(Debug, Deserialize)]
pub struct CharacterConfig {
    /// Character name
    pub name: String,
    /// Personality description
    pub personality: String,
    /// Response rules
    pub response_rules: String,
}

fn default_base_prompt() -> String {
    String::new()
}

fn default_character_file() -> String {
    "config/characters/sakura.toml".to_string()
}

impl LlmConfig {
    /// Load character file and build system prompt
    fn build_system_prompt(&self) -> Result<String> {
        let character_content = fs::read_to_string(&self.character_file)
            .with_context(|| format!(
                "Failed to read character file: {}. Check that the file exists in config/characters/",
                self.character_file
            ))?;

        let character: CharacterConfig = toml::from_str(&character_content)
            .with_context(|| format!("Failed to parse character file: {}", self.character_file))?;

        let mut prompt = format!(
            "あなたは「{}」という名前の音声アシスタントです。\n性格: {}\n回答ルール:\n{}",
            character.name,
            character.personality.trim(),
            character.response_rules.trim()
        );

        if !self.base_prompt.is_empty() {
            prompt.push_str(&format!("\n\n{}", self.base_prompt.trim()));
        }

        Ok(prompt)
    }
}

/// Text-to-speech (TTS) config
#[derive(Debug, Deserialize)]
pub struct TtsConfig {
    /// VOICEVOX endpoint URL
    pub endpoint: String,
    /// Speaker ID
    pub speaker_id: i32,
    /// Speech speed (0.5-2.0)
    pub speed: f32,
}

/// Music playback config
#[derive(Debug, Deserialize)]
pub struct MusicConfig {
    /// Spotify Client ID (for PKCE)
    #[serde(default)]
    pub spotify_client_id: String,
    /// OAuth redirect URI
    #[serde(default = "default_redirect_uri")]
    pub spotify_redirect_uri: String,
    /// Local music directory
    #[serde(default = "default_local_music_dir")]
    pub local_music_dir: String,
    /// Default volume (0.0-1.0)
    #[serde(default = "default_music_volume")]
    pub default_volume: f32,
    /// Volume adjustment step
    #[serde(default = "default_volume_step")]
    pub volume_step: f32,
    /// Duck volume on wakeword detection (false = pause instead)
    #[serde(default = "default_duck_on_wakeword")]
    pub duck_on_wakeword: bool,
    /// Volume level when ducked
    #[serde(default = "default_duck_volume")]
    pub duck_volume: f32,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            spotify_client_id: String::new(),
            spotify_redirect_uri: default_redirect_uri(),
            local_music_dir: default_local_music_dir(),
            default_volume: default_music_volume(),
            volume_step: default_volume_step(),
            duck_on_wakeword: default_duck_on_wakeword(),
            duck_volume: default_duck_volume(),
        }
    }
}

fn default_redirect_uri() -> String {
    "http://localhost:8765/callback".to_string()
}

fn default_local_music_dir() -> String {
    "music".to_string()
}

fn default_music_volume() -> f32 {
    0.7
}

fn default_volume_step() -> f32 {
    0.1
}

fn default_duck_on_wakeword() -> bool {
    true
}

fn default_duck_volume() -> f32 {
    0.15
}

/// External app integration config
#[derive(Debug, Deserialize)]
pub struct AppsConfig {
    #[serde(default)]
    pub household_budget: AppEndpoint,
    #[serde(default)]
    pub news_feeder: AppEndpoint,
    #[serde(default)]
    pub web_search: WebSearchConfig,
    #[serde(default)]
    pub weather: WeatherConfig,
    #[serde(default)]
    pub calendar: CalendarConfig,
    #[serde(default)]
    pub recipe: RecipeConfig,
}

/// Rakuten Recipe API config
#[derive(Debug, Deserialize)]
pub struct RecipeConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Rakuten application ID (stored in OS keyring, not settings.toml)
    #[serde(default)]
    pub app_id: String,
}

impl Default for RecipeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            app_id: String::new(),
        }
    }
}

impl Default for AppsConfig {
    fn default() -> Self {
        Self {
            household_budget: AppEndpoint::default(),
            news_feeder: AppEndpoint {
                enabled: false,
                endpoint: "http://localhost:5000".to_string(),
            },
            web_search: WebSearchConfig::default(),
            weather: WeatherConfig::default(),
            calendar: CalendarConfig::default(),
            recipe: RecipeConfig::default(),
        }
    }
}

/// Web search config
#[derive(Debug, Deserialize)]
pub struct WebSearchConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_max_search_results")]
    pub max_results: usize,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            api_key: String::new(),
            max_results: default_max_search_results(),
        }
    }
}

fn default_max_search_results() -> usize {
    3
}

/// Weather (JMA) config
#[derive(Debug, Deserialize)]
pub struct WeatherConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_area_code")]
    pub area_code: String,
}

impl Default for WeatherConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            area_code: default_area_code(),
        }
    }
}

fn default_area_code() -> String {
    "130000".to_string()
}

/// Google Calendar config
#[derive(Debug, Deserialize)]
pub struct CalendarConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default = "default_calendar_redirect_uri")]
    pub redirect_uri: String,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: default_calendar_redirect_uri(),
        }
    }
}

fn default_calendar_redirect_uri() -> String {
    "http://localhost:8766/callback".to_string()
}

/// External app endpoint config
#[derive(Debug, Deserialize)]
pub struct AppEndpoint {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_budget_endpoint")]
    pub endpoint: String,
}

impl Default for AppEndpoint {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: default_budget_endpoint(),
        }
    }
}

fn default_budget_endpoint() -> String {
    "http://localhost:8000".to_string()
}

/// RAG (Retrieval-Augmented Generation) config
#[derive(Debug, Deserialize)]
pub struct RagConfig {
    #[serde(default = "default_rag_enabled")]
    pub enabled: bool,
    #[serde(default = "default_data_dir")]
    pub data_dir: String,
    #[serde(default = "default_embedding_model")]
    pub embedding_model: String,
    #[serde(default = "default_top_k")]
    pub top_k: usize,
    #[serde(default = "default_similarity_threshold")]
    pub similarity_threshold: f32,
}

impl Default for RagConfig {
    fn default() -> Self {
        Self {
            enabled: default_rag_enabled(),
            data_dir: default_data_dir(),
            embedding_model: default_embedding_model(),
            top_k: default_top_k(),
            similarity_threshold: default_similarity_threshold(),
        }
    }
}

fn default_rag_enabled() -> bool {
    false
}

fn default_data_dir() -> String {
    "data".to_string()
}

fn default_embedding_model() -> String {
    "nomic-embed-text".to_string()
}

fn default_top_k() -> usize {
    3
}

fn default_similarity_threshold() -> f32 {
    0.3
}

impl Config {
    /// Load configuration file
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let content = fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;

        let mut config: Config = toml::from_str(&content)
            .with_context(|| format!("Failed to parse config file: {}", path.display()))?;

        // Load character file and build system prompt
        config.llm.system_prompt = config.llm.build_system_prompt()?;

        // Resolve secrets from the OS keyring. If plaintext values still live
        // in settings.toml from an older install, migrate them into the
        // keyring and scrub the file so they are not re-persisted.
        Self::hydrate_secrets(&mut config, path, &content)?;

        Ok(config)
    }

    /// Populate secret fields from the OS keyring, migrating any plaintext
    /// values that remain in `settings.toml` on first load.
    fn hydrate_secrets(config: &mut Config, path: &Path, original: &str) -> Result<()> {
        let mut updated = original.to_string();
        let mut migrated = false;

        // apps.web_search.api_key
        match secrets::get(secrets::keys::WEB_SEARCH_API_KEY)? {
            Some(v) => config.apps.web_search.api_key = v,
            None if !config.apps.web_search.api_key.is_empty() => {
                secrets::set(
                    secrets::keys::WEB_SEARCH_API_KEY,
                    &config.apps.web_search.api_key,
                )?;
                updated = update_settings_field(
                    &updated,
                    "apps.web_search",
                    "api_key",
                    &toml_string_literal(""),
                );
                migrated = true;
                info!("Migrated apps.web_search.api_key from settings.toml to OS keyring");
            }
            None => {}
        }

        // apps.recipe.app_id
        match secrets::get(secrets::keys::RECIPE_APP_ID)? {
            Some(v) => config.apps.recipe.app_id = v,
            None if !config.apps.recipe.app_id.is_empty() => {
                secrets::set(secrets::keys::RECIPE_APP_ID, &config.apps.recipe.app_id)?;
                updated = update_settings_field(
                    &updated,
                    "apps.recipe",
                    "app_id",
                    &toml_string_literal(""),
                );
                migrated = true;
                info!("Migrated apps.recipe.app_id from settings.toml to OS keyring");
            }
            None => {}
        }

        // apps.calendar.client_secret
        match secrets::get(secrets::keys::CALENDAR_CLIENT_SECRET)? {
            Some(v) => config.apps.calendar.client_secret = v,
            None if !config.apps.calendar.client_secret.is_empty() => {
                secrets::set(
                    secrets::keys::CALENDAR_CLIENT_SECRET,
                    &config.apps.calendar.client_secret,
                )?;
                updated = update_settings_field(
                    &updated,
                    "apps.calendar",
                    "client_secret",
                    &toml_string_literal(""),
                );
                migrated = true;
                info!("Migrated apps.calendar.client_secret from settings.toml to OS keyring");
            }
            None => {}
        }

        if migrated {
            if let Err(e) = fs::write(path, &updated) {
                warn!(
                    "Secrets were migrated to the keyring but {} could not be scrubbed: {}",
                    path.display(),
                    e
                );
            }
        }

        Ok(())
    }

    /// Validate configuration values
    pub fn validate(&self) -> Result<()> {
        // audio
        anyhow::ensure!(
            self.audio.sample_rate > 0,
            "audio.sample_rate must be positive (got: {})",
            self.audio.sample_rate
        );
        anyhow::ensure!(
            self.audio.silence_threshold >= 0.0 && self.audio.silence_threshold <= 1.0,
            "audio.silence_threshold must be in range 0.0-1.0 (got: {})",
            self.audio.silence_threshold
        );
        anyhow::ensure!(
            self.audio.silence_duration > 0.0,
            "audio.silence_duration must be positive (got: {})",
            self.audio.silence_duration
        );
        anyhow::ensure!(
            self.audio.max_record_seconds > 0.0,
            "audio.max_record_seconds must be positive (got: {})",
            self.audio.max_record_seconds
        );
        anyhow::ensure!(
            self.audio.input_gain > 0.0,
            "audio.input_gain must be positive (got: {})",
            self.audio.input_gain
        );
        anyhow::ensure!(
            self.audio.smoothing_alpha > 0.0 && self.audio.smoothing_alpha <= 1.0,
            "audio.smoothing_alpha must be in range 0.0-1.0 (got: {})",
            self.audio.smoothing_alpha
        );

        // wakeword
        anyhow::ensure!(
            self.wakeword.threshold >= 0.0 && self.wakeword.threshold <= 1.0,
            "wakeword.threshold must be in range 0.0-1.0 (got: {})",
            self.wakeword.threshold
        );
        anyhow::ensure!(
            self.wakeword.avg_threshold >= 0.0 && self.wakeword.avg_threshold <= 1.0,
            "wakeword.avg_threshold must be in range 0.0-1.0 (got: {})",
            self.wakeword.avg_threshold
        );

        // tts
        anyhow::ensure!(
            self.tts.speed >= 0.5 && self.tts.speed <= 2.0,
            "tts.speed must be in range 0.5-2.0 (got: {})",
            self.tts.speed
        );

        // rag
        if self.rag.enabled {
            anyhow::ensure!(
                self.rag.similarity_threshold >= 0.0 && self.rag.similarity_threshold <= 1.0,
                "rag.similarity_threshold must be in range 0.0-1.0 (got: {})",
                self.rag.similarity_threshold
            );
            anyhow::ensure!(
                self.rag.top_k > 0,
                "rag.top_k must be positive (got: {})",
                self.rag.top_k
            );
        }

        Ok(())
    }
}
