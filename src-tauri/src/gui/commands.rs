use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use super::state::{ConfigSnapshot, GuiCommand, SharedAppState};

/// A single speaker style returned by the VOICEVOX `/speakers` endpoint.
#[derive(Debug, Serialize)]
pub struct SpeakerStyle {
    pub id: i32,
    pub name: String,
    pub speaker_name: String,
}

/// Payload for `save_wakeword_params` — wakeword detection parameters.
#[derive(Debug, Deserialize)]
pub struct WakewordParamsPayload {
    pub threshold: f32,
    pub avg_threshold: f32,
    pub min_scores: usize,
}

/// Payload for `save_api_config` — all editable API fields.
#[derive(Debug, Deserialize)]
pub struct ApiConfigPayload {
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
}

/// Get current configuration for the settings panel
#[tauri::command]
pub fn get_config(state: State<'_, SharedAppState>) -> Result<ConfigSnapshot, String> {
    let state = state.lock().map_err(|e| e.to_string())?;
    Ok(state.config_snapshot.clone())
}

/// Send a text command to the core engine (bypass wakeword)
#[tauri::command]
pub fn send_text_command(
    text: String,
    app: AppHandle,
    state: State<'_, SharedAppState>,
) -> Result<(), String> {
    let state = state.lock().map_err(|e| e.to_string())?;
    let tx = state
        .gui_tx
        .as_ref()
        .ok_or("Engine is not running")?;
    tx.send(GuiCommand::TextCommand(text))
        .map_err(|e| e.to_string())?;

    // Emit event so frontend knows processing has started
    let _ = app.emit(
        "listening-state",
        serde_json::json!({"state": "processing", "text": "Processing text command..."}),
    );
    Ok(())
}

/// Set TTS speaker ID
#[tauri::command]
pub fn set_speaker(id: i32, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.tts_speaker_id = id;
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetSpeaker(id));
    }
    Ok(())
}

/// Set TTS speech speed
#[tauri::command]
pub fn set_speed(speed: f32, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.tts_speed = speed;
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetSpeed(speed));
    }
    Ok(())
}

/// Set music volume
#[tauri::command]
pub fn set_volume(volume: f32, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.music_volume = volume;
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetVolume(volume));
    }
    Ok(())
}

/// Set LLM model
#[tauri::command]
pub fn set_model(model: String, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.llm_model = model.clone();
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetModel(model));
    }
    Ok(())
}

/// Set character
#[tauri::command]
pub fn set_character(
    name: String,
    app: AppHandle,
    state: State<'_, SharedAppState>,
) -> Result<(), String> {
    let char_file = format!("config/characters/{}.toml", name);
    let display_name = crate::config::load_character_display_name(&char_file)
        .unwrap_or_else(|_| name.clone());

    {
        let mut state = state.lock().map_err(|e| e.to_string())?;
        state.config_snapshot.current_character = name.clone();
        state.config_snapshot.character_display_name = display_name.clone();
        if let Some(tx) = &state.gui_tx {
            let _ = tx.send(GuiCommand::SetCharacter(name));
        }
    }

    let _ = app.emit(
        "config-updated",
        serde_json::json!({ "character_display_name": display_name }),
    );
    Ok(())
}

/// Set LLM endpoint URL
#[tauri::command]
pub fn set_llm_endpoint(endpoint: String, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.llm_endpoint = endpoint.clone();
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetLlmEndpoint(endpoint));
    }
    Ok(())
}

/// Set TTS endpoint URL
#[tauri::command]
pub fn set_tts_endpoint(endpoint: String, state: State<'_, SharedAppState>) -> Result<(), String> {
    let mut state = state.lock().map_err(|e| e.to_string())?;
    state.config_snapshot.tts_endpoint = endpoint.clone();
    if let Some(tx) = &state.gui_tx {
        let _ = tx.send(GuiCommand::SetTtsEndpoint(endpoint));
    }
    Ok(())
}

/// Persist API config fields to `config/settings.toml` and update in-memory
/// state. Endpoint changes are also applied live via the core engine channel.
#[tauri::command]
pub fn save_api_config(
    payload: ApiConfigPayload,
    state: State<'_, SharedAppState>,
) -> Result<(), String> {
    use crate::config::{toml_string_literal as ts, update_settings_field as upd};
    use crate::secrets;

    let settings_path = "config/settings.toml";
    let content = std::fs::read_to_string(settings_path)
        .map_err(|e| format!("Failed to read settings.toml: {}", e))?;

    // Secrets go to the OS keyring, not settings.toml.
    secrets::set(secrets::keys::WEB_SEARCH_API_KEY, &payload.web_search_api_key)
        .map_err(|e| format!("Failed to store web_search api_key: {}", e))?;
    secrets::set(
        secrets::keys::CALENDAR_CLIENT_SECRET,
        &payload.calendar_client_secret,
    )
    .map_err(|e| format!("Failed to store calendar client_secret: {}", e))?;
    secrets::set(secrets::keys::RECIPE_APP_ID, &payload.recipe_app_id)
        .map_err(|e| format!("Failed to store recipe app_id: {}", e))?;

    let mut updated = content;
    updated = upd(&updated, "llm", "endpoint", &ts(&payload.llm_endpoint));
    updated = upd(&updated, "tts", "endpoint", &ts(&payload.tts_endpoint));
    updated = upd(
        &updated,
        "apps.web_search",
        "enabled",
        &payload.web_search_enabled.to_string(),
    );
    updated = upd(
        &updated,
        "apps.calendar",
        "enabled",
        &payload.calendar_enabled.to_string(),
    );
    updated = upd(
        &updated,
        "apps.calendar",
        "client_id",
        &ts(&payload.calendar_client_id),
    );
    updated = upd(
        &updated,
        "music",
        "spotify_client_id",
        &ts(&payload.spotify_client_id),
    );
    updated = upd(
        &updated,
        "apps.recipe",
        "enabled",
        &payload.recipe_enabled.to_string(),
    );

    std::fs::write(settings_path, updated)
        .map_err(|e| format!("Failed to write settings.toml: {}", e))?;

    let mut s = state.lock().map_err(|e| e.to_string())?;
    s.config_snapshot.llm_endpoint = payload.llm_endpoint.clone();
    s.config_snapshot.tts_endpoint = payload.tts_endpoint.clone();
    s.config_snapshot.web_search_enabled = payload.web_search_enabled;
    s.config_snapshot.web_search_api_key = payload.web_search_api_key;
    s.config_snapshot.calendar_enabled = payload.calendar_enabled;
    s.config_snapshot.calendar_client_id = payload.calendar_client_id;
    s.config_snapshot.calendar_client_secret = payload.calendar_client_secret;
    s.config_snapshot.spotify_client_id = payload.spotify_client_id;
    s.config_snapshot.recipe_enabled = payload.recipe_enabled;
    s.config_snapshot.recipe_app_id = payload.recipe_app_id;

    // Apply endpoint changes live; apps clients (web search, calendar, etc.)
    // are rebuilt by `ReloadAppsConfig`.
    if let Some(tx) = &s.gui_tx {
        let _ = tx.send(GuiCommand::SetLlmEndpoint(s.config_snapshot.llm_endpoint.clone()));
        let _ = tx.send(GuiCommand::SetTtsEndpoint(s.config_snapshot.tts_endpoint.clone()));
        let _ = tx.send(GuiCommand::ReloadAppsConfig);
    }

    Ok(())
}

/// Persist wakeword detection parameters to `config/settings.toml` and
/// apply them live to the running detector via the core engine channel.
#[tauri::command]
pub fn save_wakeword_params(
    payload: WakewordParamsPayload,
    state: State<'_, SharedAppState>,
) -> Result<(), String> {
    // Validate ranges
    if !(0.0..=1.0).contains(&payload.threshold) {
        return Err("threshold must be in range 0.0-1.0".into());
    }
    if !(0.0..=1.0).contains(&payload.avg_threshold) {
        return Err("avg_threshold must be in range 0.0-1.0".into());
    }
    if payload.min_scores == 0 {
        return Err("min_scores must be at least 1".into());
    }

    // Persist to settings.toml
    let settings_path = "config/settings.toml";
    let content = std::fs::read_to_string(settings_path)
        .map_err(|e| format!("Failed to read settings.toml: {}", e))?;

    use crate::config::update_settings_field as upd;
    let mut updated = content;
    updated = upd(&updated, "wakeword", "threshold", &payload.threshold.to_string());
    updated = upd(&updated, "wakeword", "avg_threshold", &payload.avg_threshold.to_string());
    updated = upd(&updated, "wakeword", "min_scores", &payload.min_scores.to_string());

    std::fs::write(settings_path, updated)
        .map_err(|e| format!("Failed to write settings.toml: {}", e))?;

    // Update in-memory snapshot and forward to core engine
    let mut s = state.lock().map_err(|e| e.to_string())?;
    s.config_snapshot.wakeword_threshold = payload.threshold;
    s.config_snapshot.wakeword_avg_threshold = payload.avg_threshold;
    s.config_snapshot.wakeword_min_scores = payload.min_scores;
    if let Some(tx) = &s.gui_tx {
        let _ = tx.send(GuiCommand::SetWakewordParams {
            threshold: payload.threshold,
            avg_threshold: payload.avg_threshold,
            min_scores: payload.min_scores,
        });
    }

    Ok(())
}

/// Fetch all speaker styles from the running VOICEVOX instance.
///
/// Calls `GET {tts_endpoint}/speakers` and flattens each character's style list
/// into a flat `Vec<SpeakerStyle>` so the frontend can populate a `<select>`.
#[tauri::command]
pub fn get_speakers(state: State<'_, SharedAppState>) -> Result<Vec<SpeakerStyle>, String> {
    let endpoint = {
        let s = state.lock().map_err(|e| e.to_string())?;
        s.config_snapshot.tts_endpoint.clone()
    };

    let url = format!("{}/speakers", endpoint);
    let response = reqwest::blocking::get(&url)
        .map_err(|e| format!("Failed to reach VOICEVOX: {}", e))?;

    if !response.status().is_success() {
        return Err(format!("VOICEVOX returned status {}", response.status()));
    }

    let json: serde_json::Value = response
        .json()
        .map_err(|e| format!("Failed to parse VOICEVOX response: {}", e))?;

    let mut styles = Vec::new();
    if let Some(speakers) = json.as_array() {
        for speaker in speakers {
            let speaker_name = speaker["name"].as_str().unwrap_or("Unknown").to_string();
            if let Some(style_list) = speaker["styles"].as_array() {
                for style in style_list {
                    let id = style["id"].as_i64().unwrap_or(0) as i32;
                    let style_name = style["name"].as_str().unwrap_or("").to_string();
                    styles.push(SpeakerStyle {
                        id,
                        name: style_name,
                        speaker_name: speaker_name.clone(),
                    });
                }
            }
        }
    }

    Ok(styles)
}

/// Get current engine + service status (called from frontend on init)
#[tauri::command]
pub fn start_core(app: AppHandle, state: State<'_, SharedAppState>) -> Result<(), String> {
    let s = state.lock().map_err(|e| e.to_string())?;
    let _ = app.emit(
        "engine-status",
        serde_json::json!({"running": s.engine_running}),
    );
    let _ = app.emit(
        "service-status",
        serde_json::json!({"service": "ollama", "ok": s.ollama_ok}),
    );
    let _ = app.emit(
        "service-status",
        serde_json::json!({"service": "voicevox", "ok": s.voicevox_ok}),
    );
    let _ = app.emit(
        "service-status",
        serde_json::json!({"service": "whisper", "ok": s.whisper_ok}),
    );
    Ok(())
}

/// Start the core engine from the GUI
#[tauri::command]
pub fn start_engine(app: AppHandle, state: State<'_, SharedAppState>) -> Result<(), String> {
    {
        let s = state.lock().map_err(|e| e.to_string())?;
        if s.engine_running {
            return Err("Engine is already running".into());
        }
    }

    // Load fresh config (settings may have been updated via UI)
    let config = crate::Config::load("config/settings.toml")
        .map_err(|e| format!("Failed to load config: {}", e))?;
    config
        .validate()
        .map_err(|e| format!("Invalid config: {}", e))?;

    // Create new channel pair for this engine session
    let (tx, rx) = std::sync::mpsc::channel::<super::state::GuiCommand>();

    {
        let mut s = state.lock().map_err(|e| e.to_string())?;
        s.gui_tx = Some(tx);
        s.engine_running = true;
        s.ollama_ok = false;
        s.voicevox_ok = false;
        s.whisper_ok = false;
    }

    let _ = app.emit("engine-status", serde_json::json!({"running": true}));

    let state_for_thread = state.inner().clone();
    let app_handle = app.clone();

    std::thread::spawn(move || {
        if let Err(e) =
            crate::run_core_with_gui(config, rx, state_for_thread.clone(), app_handle.clone())
        {
            log::error!("Core engine stopped with error: {}", e);
            let _ = app_handle.emit(
                "engine-stopped",
                serde_json::json!({"error": e.to_string()}),
            );
        } else {
            let _ = app_handle.emit("engine-stopped", serde_json::json!({}));
        }

        // Reset engine state when thread exits
        if let Ok(mut s) = state_for_thread.lock() {
            s.engine_running = false;
            s.gui_tx = None;
        }
        let _ = app_handle.emit("engine-status", serde_json::json!({"running": false}));
    });

    Ok(())
}
