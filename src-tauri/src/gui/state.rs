use serde::Serialize;
use std::sync::{mpsc, Arc, Mutex};

/// Listening state of the core engine
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)]
pub enum ListeningState {
    Initializing,
    Listening,
    Recording,
    Processing,
    Speaking,
    Error,
}

/// A conversation entry displayed in the GUI
#[derive(Debug, Clone, Serialize)]
pub struct ConversationEntry {
    pub role: String,
    pub text: String,
}

/// Commands sent from the GUI to the core engine thread
pub enum GuiCommand {
    /// Process a text command (bypass wakeword)
    TextCommand(String),
    /// Update TTS speaker ID
    SetSpeaker(i32),
    /// Update TTS speed
    SetSpeed(f32),
    /// Update music volume
    SetVolume(f32),
    /// Update LLM model
    SetModel(String),
    /// Switch character file
    SetCharacter(String),
    /// Update LLM endpoint URL
    SetLlmEndpoint(String),
    /// Update TTS endpoint URL
    SetTtsEndpoint(String),
    /// Re-read `config/settings.toml` and rebuild apps-dependent clients
    /// (web search, calendar, etc.). Used by `save_api_config`.
    ReloadAppsConfig,
    /// Update wakeword detection parameters at runtime
    SetWakewordParams {
        threshold: f32,
        avg_threshold: f32,
        min_scores: usize,
    },
}

/// Configuration snapshot sent to the frontend
#[derive(Debug, Clone, Serialize)]
pub struct ConfigSnapshot {
    pub tts_speaker_id: i32,
    pub tts_speed: f32,
    pub music_volume: f32,
    pub llm_model: String,
    pub current_character: String,
    pub character_display_name: String,
    pub characters: Vec<String>,
    pub user_name: String,
    pub llm_endpoint: String,
    pub tts_endpoint: String,
    pub web_search_enabled: bool,
    pub web_search_api_key: String,
    pub calendar_enabled: bool,
    pub calendar_client_id: String,
    pub calendar_client_secret: String,
    pub spotify_client_id: String,
    pub recipe_enabled: bool,
    pub recipe_app_id: String,
    // Wakeword detection parameters
    pub wakeword_threshold: f32,
    pub wakeword_avg_threshold: f32,
    pub wakeword_min_scores: usize,
}

/// Shared state between Tauri and the core engine thread
#[allow(dead_code)]
pub struct AppState {
    pub listening_state: ListeningState,
    pub ollama_ok: bool,
    pub voicevox_ok: bool,
    pub whisper_ok: bool,
    pub conversations: Vec<ConversationEntry>,
    pub config_snapshot: ConfigSnapshot,
    /// Channel to send commands from GUI to core engine (None when engine is stopped)
    pub gui_tx: Option<mpsc::Sender<GuiCommand>>,
    /// Whether the core engine is currently running
    pub engine_running: bool,
}

/// Thread-safe wrapper for AppState
pub type SharedAppState = Arc<Mutex<AppState>>;

impl AppState {
    pub fn new(config_snapshot: ConfigSnapshot) -> Self {
        Self {
            listening_state: ListeningState::Initializing,
            ollama_ok: false,
            voicevox_ok: false,
            whisper_ok: false,
            conversations: Vec::new(),
            config_snapshot,
            gui_tx: None,
            engine_running: false,
        }
    }
}
