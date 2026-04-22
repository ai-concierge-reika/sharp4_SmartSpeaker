mod sentence_splitter;
mod streaming;

pub use streaming::{
    parse_timer_with_llm, play_fixed_response, process_command_streaming, GuiNotifier,
    PipelineClients,
};

/// Intent detected from user utterance.
///
/// Prefix-based intent detection has been removed; `detect_intent` now
/// unconditionally returns `Intent::Query` so every command flows through the
/// LLM + tool-calling path. The remaining variants are kept only so that the
/// existing handler match arms in `main.rs` / `streaming.rs` continue to
/// compile — they are currently unreachable at runtime.
#[allow(dead_code)]
pub enum Intent {
    /// Save a fact (includes body text)
    SaveFact(String),
    /// Household budget app invocation (includes query part)
    HouseholdBudget(String),
    /// News feeder invocation (includes query part)
    NewsFeed(String),
    /// Weather forecast query
    Weather(String),
    /// Timer set command (body to be parsed by LLM)
    TimerSet(String),
    /// List active timers
    TimerList,
    /// Cancel a timer by label
    TimerCancel(String),
    /// Calendar query
    Calendar(String),
    /// Normal question (standard flow)
    Query,
    // --- Music ---
    /// Play music (search query, Spotify preferred)
    MusicPlay(String),
    /// Play local music
    MusicPlayLocal(String),
    /// Stop
    MusicStop,
    /// Pause
    MusicPause,
    /// Resume
    MusicResume,
    /// Next track
    MusicNext,
    /// Previous track
    MusicPrev,
    /// Volume up
    MusicVolumeUp,
    /// Volume down
    MusicVolumeDown,
}

/// Intent detection (disabled).
///
/// Always returns `Intent::Query`. All commands now flow through the LLM and
/// are resolved via Ollama tool calling instead of keyword prefixes.
pub fn detect_intent(_text: &str) -> Intent {
    Intent::Query
}
