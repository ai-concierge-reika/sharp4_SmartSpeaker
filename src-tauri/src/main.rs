mod apps;
mod audio;
mod config;
#[cfg(feature = "gui")]
mod gui;
mod llm;
mod music;
mod pipeline;
mod rag;
mod secrets;
mod stt;
mod timer;
mod tts;
mod wakeword;

use anyhow::Result;
use log::{error, info, warn};

use audio::{AudioCapture, AudioPlayback};
use config::Config;
use llm::OllamaLlm;
use music::{LocalMusicLibrary, MusicPlayerHandle, SpotifyClient};
use pipeline::{
    detect_intent, parse_timer_with_llm, play_fixed_response, GuiNotifier, Intent, PipelineClients,
};
use rag::RagEngine;
use stt::WhisperStt;
use timer::TimerManager;
use tts::VoicevoxTts;
use wakeword::WakewordDetector;

// ============================================================
// GUI mode (Tauri)
// ============================================================
#[cfg(feature = "gui")]
fn main() {
    use gui::commands;
    use gui::state::{AppState, ConfigSnapshot};
    use std::sync::{Arc, Mutex};

    // Initialize logging
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    info!("Smart Speaker starting (GUI mode)");

    // In GUI mode, keep the caller's working directory (project root)
    // instead of switching to the exe's directory, because config/ and
    // other assets live in the project root, not in target/release/.

    // Load config to build initial snapshot
    let config = Config::load("config/settings.toml").expect("Failed to load config");
    config.validate().expect("Invalid config");
    let characters = list_characters();
    let current_character = extract_character_name(&config.llm.character_file);
    let character_display_name = config::load_character_display_name(&config.llm.character_file)
        .unwrap_or_else(|_| current_character.clone());
    let user_name = config.gui.user_name.clone();

    let config_snapshot = ConfigSnapshot {
        tts_speaker_id: config.tts.speaker_id,
        tts_speed: config.tts.speed,
        music_volume: config.music.default_volume,
        llm_model: config.llm.model.clone(),
        current_character,
        character_display_name,
        characters,
        user_name,
        llm_endpoint: config.llm.endpoint.clone(),
        tts_endpoint: config.tts.endpoint.clone(),
        web_search_enabled: config.apps.web_search.enabled,
        web_search_api_key: config.apps.web_search.api_key.clone(),
        calendar_enabled: config.apps.calendar.enabled,
        calendar_client_id: config.apps.calendar.client_id.clone(),
        calendar_client_secret: config.apps.calendar.client_secret.clone(),
        spotify_client_id: config.music.spotify_client_id.clone(),
        recipe_enabled: config.apps.recipe.enabled,
        recipe_app_id: config.apps.recipe.app_id.clone(),
        wakeword_threshold: config.wakeword.threshold,
        wakeword_avg_threshold: config.wakeword.avg_threshold,
        wakeword_min_scores: config.wakeword.min_scores,
    };

    let shared_state: gui::state::SharedAppState =
        Arc::new(Mutex::new(AppState::new(config_snapshot)));

    tauri::Builder::default()
        .manage(shared_state)
        .invoke_handler(tauri::generate_handler![
            commands::get_config,
            commands::send_text_command,
            commands::set_speaker,
            commands::set_speed,
            commands::set_volume,
            commands::set_model,
            commands::set_character,
            commands::set_llm_endpoint,
            commands::set_tts_endpoint,
            commands::save_api_config,
            commands::save_wakeword_params,
            commands::start_core,
            commands::start_engine,
            commands::get_speakers,
        ])
        .setup(|_app| Ok(()))
        .run(tauri::generate_context!())
        .expect("Failed to launch Tauri application");
}

/// Run the core engine with GUI integration
#[cfg(feature = "gui")]
pub fn run_core_with_gui(
    config: Config,
    gui_rx: std::sync::mpsc::Receiver<gui::state::GuiCommand>,
    shared_state: gui::state::SharedAppState,
    app: tauri::AppHandle,
) -> Result<()> {
    use gui::state::GuiCommand;
    use tauri::Emitter;

    let emit_state = |state: &str, text: &str| {
        let _ = app.emit(
            "listening-state",
            serde_json::json!({"state": state, "text": text}),
        );
    };

    let emit_service = |service: &str, ok: bool| {
        let _ = app.emit(
            "service-status",
            serde_json::json!({"service": service, "ok": ok}),
        );
    };

    let emit_conversation = |role: &str, text: &str, streaming: bool| {
        let _ = app.emit(
            "conversation-update",
            serde_json::json!({"role": role, "text": text, "streaming": streaming}),
        );
    };

    // Create a GuiNotifier for streaming pipeline updates
    let gui_app = app.clone();
    let gui_notifier: GuiNotifier = std::sync::Arc::new(move |text: &str, streaming: bool| {
        let _ = gui_app.emit(
            "conversation-update",
            serde_json::json!({"role": "assistant", "text": text, "streaming": streaming}),
        );
    });

    // Initialize components
    emit_state("", "Initializing Ollama...");
    let mut llm = OllamaLlm::new(&config.llm)?;
    let ollama_ok = llm.health_check().unwrap_or(false);
    emit_service("ollama", ollama_ok);
    if !ollama_ok {
        emit_state("", "Ollama not available");
        anyhow::bail!("Cannot connect to Ollama");
    }
    info!("Ollama connection OK");

    emit_state("", "Initializing VOICEVOX...");
    let mut tts = VoicevoxTts::new(&config.tts)?;
    let voicevox_ok = tts.health_check().unwrap_or(false);
    emit_service("voicevox", voicevox_ok);
    if !voicevox_ok {
        emit_state("", "VOICEVOX not available");
        anyhow::bail!("Cannot connect to VOICEVOX");
    }
    info!("VOICEVOX connection OK");

    emit_state("", "Initializing Whisper...");
    let actual_model_path = stt::model_downloader::ensure_model_exists(&config.stt.model_path)?;
    if actual_model_path != config.stt.model_path {
        info!(
            "Selected model: {} (config: {})",
            actual_model_path, config.stt.model_path
        );
        update_settings_model_path("config/settings.toml", &actual_model_path);
    }
    let stt_config = config::SttConfig {
        model_path: actual_model_path,
        language: config.stt.language.clone(),
        use_gpu: config.stt.use_gpu,
        flash_attn: config.stt.flash_attn,
    };
    let stt = WhisperStt::new(&stt_config)?;
    emit_service("whisper", true);
    info!("Whisper initialized OK");

    // Update shared state with service status
    {
        let mut state = shared_state.lock().unwrap();
        state.ollama_ok = true;
        state.voicevox_ok = true;
        state.whisper_ok = true;
    }

    emit_state("", "Initializing audio...");
    let mut wakeword_detector = WakewordDetector::new(&config.wakeword)?;
    let capture = AudioCapture::new(
        config.audio.sample_rate,
        config.audio.input_gain,
        config.audio.smoothing_alpha,
        config.audio.relative_threshold_multiplier,
        config.audio.calibration_duration,
        config.audio.debounce_frames,
    )?;
    let playback = AudioPlayback::new()?;
    info!("Audio devices initialized OK");

    // Initialize RAG
    let mut rag_engine = if config.rag.enabled {
        match RagEngine::new(&config.rag, &config.llm.endpoint, &config.llm.model) {
            Ok(mut engine) => {
                match engine.index_knowledge() {
                    Ok(count) => info!("RAG initialized OK: {} knowledge entries indexed", count),
                    Err(e) => warn!("Failed to index knowledge: {}", e),
                }
                Some(engine)
            }
            Err(e) => {
                warn!("Failed to initialize RAG engine: {}", e);
                None
            }
        }
    } else {
        info!("RAG: disabled");
        None
    };

    let mut pipeline_clients = PipelineClients::new(&config.apps)?;
    info!("Pipeline HTTP clients initialized OK");

    // Health checks for external apps
    if let Some(ref client) = pipeline_clients.budget_client {
        if client.health_check() {
            info!("Budget app connection OK");
        }
    }
    if let Some(ref client) = pipeline_clients.news_client {
        if client.health_check() {
            info!("News feeder connection OK");
        }
    }
    if let Some(ref client) = pipeline_clients.web_search_client {
        if client.health_check() {
            info!("Web search (Brave Search) connection OK");
        }
    }
    if let Some(ref client) = pipeline_clients.weather_client {
        if client.health_check() {
            info!("Weather (JMA) connection OK");
        }
    }

    // Music player
    let music_player = MusicPlayerHandle::spawn(config.music.default_volume)?;
    info!("Music player initialized OK");

    let local_music = LocalMusicLibrary::new(&config.music.local_music_dir)?;
    let local_count = local_music.scan().len();
    info!("Local music: {} tracks found", local_count);

    let mut spotify = if !config.music.spotify_client_id.is_empty() {
        match SpotifyClient::new(
            &config.music.spotify_client_id,
            &config.music.spotify_redirect_uri,
        ) {
            Ok(mut client) => {
                if client.is_authenticated() {
                    if let Err(e) = client.try_refresh() {
                        warn!("Failed to refresh Spotify token: {}", e);
                    }
                }
                Some(client)
            }
            Err(e) => {
                warn!("Failed to initialize Spotify client: {}", e);
                None
            }
        }
    } else {
        None
    };

    // Timer manager
    let mut timer_manager = TimerManager::new();

    // Calendar client
    let mut calendar_client = init_calendar_client(&config);

    emit_state("listening", "Waiting for wakeword...");
    info!("Smart Speaker ready (GUI mode)");

    // Initialize listening session: reset stream position and warmup once
    capture.reset_stream_position();
    wakeword_detector.reset_warmup();

    // Main loop: check for GUI commands or wakeword
    loop {
        // Check for expired timers
        for expired in timer_manager.check_expired() {
            let msg = format!("{}のタイマーが終了しました", expired.label);
            info!("{}", msg);
            let _ = app.emit("timer-expired", serde_json::json!({"label": expired.label}));
            let _ = play_fixed_response(&msg, &tts, &playback, &pipeline_clients.tts_client, Some(&gui_notifier));
        }

        // Check for GUI commands (non-blocking)
        while let Ok(cmd) = gui_rx.try_recv() {
            match cmd {
                GuiCommand::TextCommand(text) => {
                    emit_state("processing", "Processing...");
                    emit_conversation("user", &text, false);

                    let stt_duration = std::time::Duration::from_millis(0);
                    if let Err(e) = pipeline::process_command_streaming(
                        &text,
                        &llm,
                        &tts,
                        &playback,
                        &mut rag_engine,
                        stt_duration,
                        &pipeline_clients,
                        Some(gui_notifier.clone()),
                    ) {
                        error!("Processing error: {}", e);
                        emit_conversation("assistant", &format!("Error: {}", e), false);
                    }

                    emit_state("listening", "Waiting for wakeword...");
                }
                GuiCommand::SetSpeaker(id) => {
                    tts.set_speaker_id(id);
                    info!("Speaker ID changed to {}", id);
                }
                GuiCommand::SetSpeed(speed) => {
                    tts.set_speed(speed);
                    info!("Speech speed changed to {}", speed);
                }
                GuiCommand::SetVolume(vol) => {
                    music_player.adjust_volume(vol - config.music.default_volume);
                    info!("Music volume changed to {}", vol);
                }
                GuiCommand::SetModel(model) => {
                    llm.set_model(&model);
                    info!("LLM model changed to {}", model);
                }
                GuiCommand::SetCharacter(name) => {
                    let char_file = format!("config/characters/{}.toml", name);
                    if let Ok(prompt) =
                        build_system_prompt_from_file(&char_file, &config.llm.base_prompt)
                    {
                        llm.set_system_prompt(&prompt);
                        info!("Character changed to {}", name);
                    } else {
                        warn!("Failed to load character: {}", name);
                    }
                }
                GuiCommand::SetLlmEndpoint(endpoint) => {
                    llm.set_endpoint(&endpoint);
                    info!("LLM endpoint changed to {}", endpoint);
                }
                GuiCommand::SetTtsEndpoint(endpoint) => {
                    tts.set_endpoint(&endpoint);
                    info!("TTS endpoint changed to {}", endpoint);
                }
                GuiCommand::SetWakewordParams {
                    threshold,
                    avg_threshold,
                    min_scores,
                } => {
                    if let Err(e) =
                        wakeword_detector.update_params(threshold, avg_threshold, min_scores)
                    {
                        warn!("Failed to update wakeword params: {}", e);
                    }
                }
                GuiCommand::ReloadAppsConfig => {
                    info!("Reloading apps config from settings.toml...");
                    match Config::load("config/settings.toml") {
                        Ok(new_config) => match PipelineClients::new(&new_config.apps) {
                            Ok(new_clients) => {
                                let web_ok = new_clients
                                    .web_search_client
                                    .as_ref()
                                    .map(|c| c.health_check())
                                    .unwrap_or(false);
                                pipeline_clients = new_clients;
                                info!(
                                    "Apps config reloaded (web_search enabled: {})",
                                    pipeline_clients.web_search_client.is_some()
                                );
                                let _ = app.emit(
                                    "service-status",
                                    serde_json::json!({
                                        "service": "web_search",
                                        "ok": web_ok,
                                    }),
                                );
                            }
                            Err(e) => {
                                warn!("Failed to rebuild pipeline clients: {}", e);
                            }
                        },
                        Err(e) => {
                            warn!("Failed to reload config: {}", e);
                        }
                    }
                }
            }
        }

        // Wakeword detection (with short timeout to allow GUI command checks)
        match wakeword_detector
            .wait_for_wakeword_timeout(&capture, std::time::Duration::from_millis(200))
        {
            Ok(Some(result)) => {
                info!(
                    "Wakeword \"{}\" detected (score: {:.2})",
                    result.keyword, result.score
                );
                emit_state("recording", "Listening...");

                // Duck music
                let was_playing = music_player.is_playing();
                if was_playing {
                    if config.music.duck_on_wakeword {
                        music_player.duck(config.music.duck_volume);
                    } else {
                        music_player.pause();
                    }
                }

                // Record + STT
                match get_voice_command(&config, &capture, &stt) {
                    Ok(Some((cmd, stt_duration))) => {
                        emit_state("processing", "Processing...");
                        emit_conversation("user", &cmd, false);

                        let intent = detect_intent(&cmd);
                        match intent {
                            Intent::MusicPlay(query) => {
                                handle_music_play(
                                    &query,
                                    &music_player,
                                    &local_music,
                                    &mut spotify,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::MusicPlayLocal(query) => {
                                handle_local_play(
                                    &query,
                                    &music_player,
                                    &local_music,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::MusicStop => {
                                music_player.stop();
                                if let Some(ref client) = spotify {
                                    let _ = client.pause();
                                }
                                if let Ok(resp) = play_fixed_response(
                                    "停止しました",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    Some(&gui_notifier),
                                ) {
                                    emit_conversation("assistant", &resp, false);
                                }
                            }
                            Intent::MusicPause => {
                                music_player.pause();
                                if let Some(ref client) = spotify {
                                    let _ = client.pause();
                                }
                                if let Ok(resp) = play_fixed_response(
                                    "一時停止しました",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    Some(&gui_notifier),
                                ) {
                                    emit_conversation("assistant", &resp, false);
                                }
                            }
                            Intent::MusicResume => {
                                music_player.resume();
                                if let Some(ref client) = spotify {
                                    let _ = client.resume();
                                }
                            }
                            Intent::MusicNext => {
                                music_player.next();
                                if let Some(ref client) = spotify {
                                    let _ = client.next_track();
                                }
                                if let Ok(resp) = play_fixed_response(
                                    "次の曲",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    Some(&gui_notifier),
                                ) {
                                    emit_conversation("assistant", &resp, false);
                                }
                            }
                            Intent::MusicPrev => {
                                if let Some(ref client) = spotify {
                                    let _ = client.prev_track();
                                }
                                if let Ok(resp) = play_fixed_response(
                                    "前の曲",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    Some(&gui_notifier),
                                ) {
                                    emit_conversation("assistant", &resp, false);
                                }
                            }
                            Intent::MusicVolumeUp => {
                                music_player.adjust_volume(config.music.volume_step);
                                if let Some(ref client) = spotify {
                                    let _ = client.set_volume(80);
                                }
                            }
                            Intent::MusicVolumeDown => {
                                music_player.adjust_volume(-config.music.volume_step);
                                if let Some(ref client) = spotify {
                                    let _ = client.set_volume(50);
                                }
                            }
                            Intent::TimerSet(body) => {
                                handle_timer_set(
                                    &body,
                                    &mut timer_manager,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::TimerList => {
                                handle_timer_list(
                                    &timer_manager,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::TimerCancel(label) => {
                                handle_timer_cancel(
                                    &label,
                                    &mut timer_manager,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::Calendar(body) => {
                                handle_calendar(
                                    &body,
                                    &mut calendar_client,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &mut rag_engine,
                                    &pipeline_clients,
                                );
                            }
                            Intent::SaveFact(_)
                            | Intent::HouseholdBudget(_)
                            | Intent::NewsFeed(_)
                            | Intent::Weather(_)
                            | Intent::Query => {
                                if let Err(e) = pipeline::process_command_streaming(
                                    &cmd,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &mut rag_engine,
                                    stt_duration,
                                    &pipeline_clients,
                                    Some(gui_notifier.clone()),
                                ) {
                                    error!("Processing error: {}", e);
                                    emit_conversation(
                                        "assistant",
                                        &format!("Error: {}", e),
                                        false,
                                    );
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        warn!("Could not recognize command");
                    }
                    Err(e) => {
                        error!("Recording error: {}", e);
                    }
                }

                // Restore music
                if was_playing && music_player.is_playing() {
                    if config.music.duck_on_wakeword {
                        music_player.restore();
                    } else {
                        music_player.resume();
                    }
                }

                // Reset for next listening session (discard stale audio, restart warmup)
                capture.reset_stream_position();
                wakeword_detector.reset_warmup();

                emit_state("listening", "Waiting for wakeword...");
            }
            Ok(None) => {
                // Timeout — no wakeword detected, loop back to check GUI commands
            }
            Err(e) => {
                error!("Wakeword detection error: {}", e);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }
}

// ============================================================
// Console mode (no GUI)
// ============================================================
#[cfg(not(feature = "gui"))]
fn main() -> Result<()> {
    // Initialize logging
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    info!("Smart Speaker starting");

    // Set working directory to executable's location so relative paths work
    set_exe_dir_as_cwd();

    // Load config
    let config = Config::load("config/settings.toml")?;
    config.validate()?;
    info!("Config loaded and validated");

    // Initialize components and health checks
    let llm = OllamaLlm::new(&config.llm)?;
    if !llm.health_check()? {
        anyhow::bail!("Cannot connect to Ollama server. Make sure Ollama is running.");
    }
    info!("Ollama connection OK");

    let tts = VoicevoxTts::new(&config.tts)?;
    if !tts.health_check()? {
        anyhow::bail!("Cannot connect to VOICEVOX server. Make sure VOICEVOX is running.");
    }
    info!("VOICEVOX connection OK");

    let actual_model_path = stt::model_downloader::ensure_model_exists(&config.stt.model_path)?;
    if actual_model_path != config.stt.model_path {
        info!(
            "Selected model: {} (config: {})",
            actual_model_path, config.stt.model_path
        );
        update_settings_model_path("config/settings.toml", &actual_model_path);
    }
    let stt_config = config::SttConfig {
        model_path: actual_model_path,
        language: config.stt.language.clone(),
        use_gpu: config.stt.use_gpu,
        flash_attn: config.stt.flash_attn,
    };
    let stt = WhisperStt::new(&stt_config)?;
    info!("Whisper initialized OK");

    let mut wakeword_detector = WakewordDetector::new(&config.wakeword)?;
    info!("Wakeword detector initialized OK (Rustpotter)");

    let capture = AudioCapture::new(
        config.audio.sample_rate,
        config.audio.input_gain,
        config.audio.smoothing_alpha,
        config.audio.relative_threshold_multiplier,
        config.audio.calibration_duration,
        config.audio.debounce_frames,
    )?;
    let playback = AudioPlayback::new()?;
    info!("Audio devices initialized OK");

    // Initialize RAG engine
    let mut rag_engine = if config.rag.enabled {
        match RagEngine::new(&config.rag, &config.llm.endpoint, &config.llm.model) {
            Ok(mut engine) => {
                match engine.index_knowledge() {
                    Ok(count) => info!("RAG initialized OK: {} knowledge entries indexed", count),
                    Err(e) => warn!("Failed to index knowledge: {}", e),
                }
                Some(engine)
            }
            Err(e) => {
                warn!(
                    "Failed to initialize RAG engine (continuing without RAG): {}",
                    e
                );
                None
            }
        }
    } else {
        info!("RAG: disabled");
        None
    };

    // Pre-build HTTP clients for the pipeline
    let pipeline_clients = PipelineClients::new(&config.apps)?;
    info!("Pipeline HTTP clients initialized OK");

    // External app health checks
    if let Some(ref client) = pipeline_clients.budget_client {
        if client.health_check() {
            info!("Budget app connection OK");
        } else {
            warn!("Cannot connect to budget app (may not be running)");
        }
    }
    if let Some(ref client) = pipeline_clients.news_client {
        if client.health_check() {
            info!("News feeder connection OK");
        } else {
            warn!("Cannot connect to news feeder (may not be running)");
        }
    }
    if let Some(ref client) = pipeline_clients.web_search_client {
        if client.health_check() {
            info!("Web search (Brave Search) connection OK");
        } else {
            warn!("Cannot connect to web search API (check API key)");
        }
    }

    // Initialize music player
    let music_player = MusicPlayerHandle::spawn(config.music.default_volume)?;
    info!("Music player initialized OK");

    let local_music = LocalMusicLibrary::new(&config.music.local_music_dir)?;
    let local_count = local_music.scan().len();
    info!("Local music: {} tracks found", local_count);

    let mut spotify = if !config.music.spotify_client_id.is_empty() {
        match SpotifyClient::new(
            &config.music.spotify_client_id,
            &config.music.spotify_redirect_uri,
        ) {
            Ok(mut client) => {
                if client.is_authenticated() {
                    if let Err(e) = client.try_refresh() {
                        warn!("Failed to refresh Spotify token: {}", e);
                    }
                    info!("Spotify connection OK (cached token)");
                } else {
                    info!("Spotify not authenticated. Auth flow will start on music playback.");
                }
                Some(client)
            }
            Err(e) => {
                warn!("Failed to initialize Spotify client: {}", e);
                None
            }
        }
    } else {
        info!("Spotify: disabled (client_id not set)");
        None
    };

    println!();
    println!("========================================");
    println!("  Smart Speaker Ready!");
    println!("  Wakeword file: {}", config.wakeword.wakeword_path);
    if rag_engine.is_some() {
        println!("  RAG: enabled");
    }
    if pipeline_clients.budget_client.is_some() {
        println!("  Budget app: enabled");
    }
    if pipeline_clients.news_client.is_some() {
        println!("  News feeder: enabled");
    }
    if pipeline_clients.web_search_client.is_some() {
        println!("  Web search: enabled (Brave Search)");
    }
    if pipeline_clients.weather_client.is_some() {
        println!("  Weather: enabled (JMA)");
    }
    if local_count > 0 {
        println!("  Local music: {} tracks", local_count);
    }
    if spotify.is_some() {
        println!("  Spotify: configured");
    }
    println!("========================================");

    // Timer manager
    let mut timer_manager = TimerManager::new();

    // Calendar client
    let mut calendar_client = init_calendar_client(&config);

    // Main loop
    // Note: Console mode uses blocking wakeword detection, so timer
    // expiration is only checked between voice commands.
    loop {
        // Check for expired timers
        for expired in timer_manager.check_expired() {
            let msg = format!("{}のタイマーが終了しました", expired.label);
            info!("{}", msg);
            let _ = play_fixed_response(&msg, &tts, &playback, &pipeline_clients.tts_client, None);
        }

        match wakeword_detector.wait_for_wakeword(&capture) {
            Ok(result) => {
                info!(
                    "Wakeword \"{}\" detected (score: {:.2})",
                    result.keyword, result.score
                );

                let was_playing = music_player.is_playing();
                if was_playing {
                    if config.music.duck_on_wakeword {
                        music_player.duck(config.music.duck_volume);
                    } else {
                        music_player.pause();
                    }
                }

                println!(">>> Listening for your command...");
                match get_voice_command(&config, &capture, &stt) {
                    Ok(Some((cmd, stt_duration))) => {
                        let intent = detect_intent(&cmd);
                        match intent {
                            Intent::MusicPlay(query) => {
                                handle_music_play(
                                    &query,
                                    &music_player,
                                    &local_music,
                                    &mut spotify,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::MusicPlayLocal(query) => {
                                handle_local_play(
                                    &query,
                                    &music_player,
                                    &local_music,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::MusicStop => {
                                music_player.stop();
                                if let Some(ref client) = spotify {
                                    let _ = client.pause();
                                }
                                let _ = play_fixed_response(
                                    "停止しました",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    None,
                                );
                            }
                            Intent::MusicPause => {
                                music_player.pause();
                                if let Some(ref client) = spotify {
                                    let _ = client.pause();
                                }
                                let _ = play_fixed_response(
                                    "一時停止しました",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    None,
                                );
                            }
                            Intent::MusicResume => {
                                music_player.resume();
                                if let Some(ref client) = spotify {
                                    let _ = client.resume();
                                }
                            }
                            Intent::MusicNext => {
                                music_player.next();
                                if let Some(ref client) = spotify {
                                    let _ = client.next_track();
                                }
                                let _ = play_fixed_response(
                                    "次の曲",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    None,
                                );
                            }
                            Intent::MusicPrev => {
                                if let Some(ref client) = spotify {
                                    let _ = client.prev_track();
                                }
                                let _ = play_fixed_response(
                                    "前の曲",
                                    &tts,
                                    &playback,
                                    &pipeline_clients.tts_client,
                                    None,
                                );
                            }
                            Intent::MusicVolumeUp => {
                                music_player.adjust_volume(config.music.volume_step);
                                if let Some(ref client) = spotify {
                                    let _ = client.set_volume(80);
                                }
                            }
                            Intent::MusicVolumeDown => {
                                music_player.adjust_volume(-config.music.volume_step);
                                if let Some(ref client) = spotify {
                                    let _ = client.set_volume(50);
                                }
                            }
                            Intent::TimerSet(body) => {
                                handle_timer_set(
                                    &body,
                                    &mut timer_manager,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::TimerList => {
                                handle_timer_list(
                                    &timer_manager,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::TimerCancel(label) => {
                                handle_timer_cancel(
                                    &label,
                                    &mut timer_manager,
                                    &tts,
                                    &playback,
                                    &pipeline_clients,
                                );
                            }
                            Intent::Calendar(body) => {
                                handle_calendar(
                                    &body,
                                    &mut calendar_client,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &mut rag_engine,
                                    &pipeline_clients,
                                );
                            }
                            Intent::SaveFact(_)
                            | Intent::HouseholdBudget(_)
                            | Intent::NewsFeed(_)
                            | Intent::Weather(_)
                            | Intent::Query => {
                                if let Err(e) = pipeline::process_command_streaming(
                                    &cmd,
                                    &llm,
                                    &tts,
                                    &playback,
                                    &mut rag_engine,
                                    stt_duration,
                                    &pipeline_clients,
                                    None,
                                ) {
                                    error!("Processing error: {}", e);
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        warn!("Could not recognize command");
                    }
                    Err(e) => {
                        error!("Recording error: {}", e);
                    }
                }

                if was_playing && music_player.is_playing() {
                    if config.music.duck_on_wakeword {
                        music_player.restore();
                    } else {
                        music_player.resume();
                    }
                }
            }
            Err(e) => {
                error!("Wakeword detection error: {}", e);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }
}

// ============================================================
// Shared helper functions
// ============================================================

/// Set the working directory to the executable's parent directory.
/// This ensures relative paths (config/, models/, etc.) resolve correctly
/// regardless of where the binary is launched from.
#[cfg(not(feature = "gui"))]
fn set_exe_dir_as_cwd() {
    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            if std::env::set_current_dir(exe_dir).is_ok() {
                info!("Working directory: {}", exe_dir.display());
            }
        }
    }
}

/// Update model_path in settings.toml.
///
/// Uses line-level replacement instead of full TOML re-parse to preserve comments.
fn update_settings_model_path(settings_path: &str, new_model_path: &str) {
    let content = match std::fs::read_to_string(settings_path) {
        Ok(c) => c,
        Err(e) => {
            warn!(
                "Failed to read settings.toml (skipping model path update): {}",
                e
            );
            return;
        }
    };

    let mut updated_lines = Vec::new();
    let mut in_stt_section = false;
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            in_stt_section = trimmed.starts_with("[stt]");
        }
        if in_stt_section && trimmed.starts_with("model_path") && trimmed.contains('=') {
            let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            updated_lines.push(format!("{}model_path = \"{}\"", indent, new_model_path));
        } else {
            updated_lines.push(line.to_string());
        }
    }

    let new_content = updated_lines.join("\n");
    let new_content = if content.ends_with('\n') {
        format!("{}\n", new_content)
    } else {
        new_content
    };

    match std::fs::write(settings_path, &new_content) {
        Ok(()) => info!("Updated model_path in settings.toml: {}", new_model_path),
        Err(e) => warn!("Failed to write settings.toml: {}", e),
    }
}

/// Music playback handler (Spotify preferred, local fallback)
fn handle_music_play(
    query: &str,
    player: &MusicPlayerHandle,
    local: &LocalMusicLibrary,
    spotify: &mut Option<SpotifyClient>,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    clients: &PipelineClients,
) {
    if query.is_empty() {
        let tracks = local.all_shuffled();
        if tracks.is_empty() {
            let _ = play_fixed_response(
                "再生できる曲がありません",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
            return;
        }
        let _ = play_fixed_response("シャッフル再生します", tts, playback, &clients.tts_client, None);
        if let Some(first) = tracks.first() {
            player.play_local(first.path.clone());
        }
        for track in tracks.iter().skip(1) {
            player.queue_local(track.path.clone());
        }
        return;
    }

    if let Some(ref mut client) = spotify {
        if !client.is_authenticated() {
            info!("Starting Spotify auth flow...");
            if let Err(e) = client.authenticate() {
                warn!("Spotify authentication failed: {}", e);
                handle_local_play(query, player, local, tts, playback, clients);
                return;
            }
        }

        match client.search_tracks(query, 1) {
            Ok(tracks) if !tracks.is_empty() => {
                let track = &tracks[0];
                let msg = format!("{}を再生します", track.name);
                let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);

                if let Err(e) = client.play_track(&track.uri) {
                    warn!("Spotify playback failed: {}", e);
                    let _ = play_fixed_response(
                        "再生に失敗しました。Spotifyアプリが起動しているか確認してください",
                        tts,
                        playback,
                        &clients.tts_client,
                        None,
                    );
                } else {
                    player.play_spotify(track.uri.clone(), track.name.clone());
                }
                return;
            }
            Ok(_) => {
                info!("Not found on Spotify, falling back to local");
            }
            Err(e) => {
                warn!("Spotify search error: {}", e);
            }
        }
    }

    handle_local_play(query, player, local, tts, playback, clients);
}

/// Local music playback handler
fn handle_local_play(
    query: &str,
    player: &MusicPlayerHandle,
    local: &LocalMusicLibrary,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    clients: &PipelineClients,
) {
    if query.is_empty() {
        let tracks = local.all_shuffled();
        if tracks.is_empty() {
            let _ = play_fixed_response(
                "ローカルに曲がありません",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
            return;
        }
        let _ = play_fixed_response(
            "ローカルからシャッフル再生します",
            tts,
            playback,
            &clients.tts_client,
            None,
        );
        if let Some(first) = tracks.first() {
            player.play_local(first.path.clone());
        }
        for track in tracks.iter().skip(1) {
            player.queue_local(track.path.clone());
        }
        return;
    }

    let results = local.search(query);
    if results.is_empty() {
        let _ = play_fixed_response("見つかりませんでした", tts, playback, &clients.tts_client, None);
        return;
    }

    let msg = format!("{}を再生します", results[0].name);
    let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);
    player.play_local(results[0].path.clone());
    for track in results.iter().skip(1) {
        player.queue_local(track.path.clone());
    }
}

/// Get voice command from user
fn get_voice_command(
    config: &Config,
    capture: &AudioCapture,
    stt: &WhisperStt,
) -> Result<Option<(String, std::time::Duration)>> {
    let audio_data = capture.record_with_feedback(
        config.audio.max_record_seconds,
        config.audio.silence_threshold,
        config.audio.silence_duration,
    )?;

    if audio_data.len() < (config.audio.sample_rate as usize / 2) {
        return Ok(None);
    }

    let start = std::time::Instant::now();
    info!("Transcribing...");
    let text = stt.transcribe(&audio_data)?;
    let stt_duration = start.elapsed();
    info!("STT complete: {:.2}s", stt_duration.as_secs_f32());

    let text = text.trim().to_string();

    if text.is_empty() {
        return Ok(None);
    }

    println!(">>> You said: \"{}\"", text);
    Ok(Some((text, stt_duration)))
}

/// List available character names from config/characters/
#[cfg(feature = "gui")]
fn list_characters() -> Vec<String> {
    let dir = std::path::Path::new("config/characters");
    if !dir.exists() {
        return Vec::new();
    }
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort();
    names
}

/// Extract character name from file path (e.g., "config/characters/sakura.toml" → "sakura")
#[cfg(feature = "gui")]
fn extract_character_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sakura")
        .to_string()
}

// ============================================================
// Calendar helper functions
// ============================================================

use apps::calendar::CalendarClient;

/// Initialize Google Calendar client from config
fn init_calendar_client(config: &Config) -> Option<CalendarClient> {
    if !config.apps.calendar.enabled || config.apps.calendar.client_id.is_empty() {
        return None;
    }
    match CalendarClient::new(
        &config.apps.calendar.client_id,
        &config.apps.calendar.client_secret,
        &config.apps.calendar.redirect_uri,
    ) {
        Ok(mut client) => {
            if client.is_authenticated() {
                if let Err(e) = client.try_refresh() {
                    warn!("Failed to refresh Google Calendar token: {}", e);
                }
                info!("Google Calendar connection OK (cached token)");
            } else {
                info!("Google Calendar not authenticated. Auth flow will start on first calendar query.");
            }
            Some(client)
        }
        Err(e) => {
            warn!("Failed to initialize Google Calendar client: {}", e);
            None
        }
    }
}

/// Handle calendar intent: fetch events and pass to LLM for speech
fn handle_calendar(
    body: &str,
    calendar_client: &mut Option<CalendarClient>,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &audio::AudioPlayback,
    rag: &mut Option<RagEngine>,
    clients: &PipelineClients,
) {
    let client = match calendar_client.as_mut() {
        Some(c) => c,
        None => {
            let _ = play_fixed_response(
                "カレンダー機能が設定されていません",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
            return;
        }
    };

    // Authenticate if needed
    if !client.is_authenticated() {
        if let Err(e) = client.authenticate() {
            error!("Google Calendar authentication failed: {}", e);
            let _ = play_fixed_response(
                "カレンダーの認証に失敗しました",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
            return;
        }
    }

    let tomorrow = body.contains("明日");
    match client.fetch_events_text(tomorrow) {
        Ok(events_text) => {
            info!("Calendar data: {} chars", events_text.len());
            // Pass to LLM for character-voiced summary
            let prompt = format!(
                "以下はカレンダーの予定データです。3文以内で簡潔に日本語で読み上げてください。\n\n{}",
                events_text
            );
            if let Err(e) = pipeline::process_command_streaming(
                &prompt,
                llm,
                tts,
                playback,
                rag,
                std::time::Duration::from_millis(0),
                clients,
                None,
            ) {
                error!("Calendar response error: {}", e);
            }
        }
        Err(e) => {
            warn!("Failed to fetch calendar events: {}", e);
            let _ = play_fixed_response(
                "カレンダーの予定を取得できませんでした",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
        }
    }
}

// ============================================================
// Timer helper functions
// ============================================================

/// Handle timer set intent: parse with LLM and register timer
fn handle_timer_set(
    body: &str,
    timer_manager: &mut TimerManager,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &audio::AudioPlayback,
    clients: &PipelineClients,
) {
    match parse_timer_with_llm(body, llm, clients) {
        Ok((seconds, label)) => {
            let duration = std::time::Duration::from_secs(seconds);
            timer_manager.set_timer(label.clone(), duration);
            let duration_text = timer::format_duration_ja(duration);
            let msg = format!("{}のタイマーを{}にセットしました", label, duration_text);
            info!("{}", msg);
            let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);
        }
        Err(e) => {
            warn!("Failed to parse timer: {}", e);
            let _ = play_fixed_response(
                "タイマーの設定がうまくできませんでした",
                tts,
                playback,
                &clients.tts_client,
                None,
            );
        }
    }
}

/// Handle timer list intent: announce active timers
fn handle_timer_list(
    timer_manager: &TimerManager,
    tts: &VoicevoxTts,
    playback: &audio::AudioPlayback,
    clients: &PipelineClients,
) {
    let active = timer_manager.list_active();
    if active.is_empty() {
        let _ = play_fixed_response(
            "現在セットされているタイマーはありません",
            tts,
            playback,
            &clients.tts_client,
            None,
        );
    } else {
        let descriptions: Vec<String> = active
            .iter()
            .map(|t| {
                let remaining = timer::format_duration_ja(t.remaining());
                format!("{}、残り{}", t.label, remaining)
            })
            .collect();
        let msg = format!(
            "タイマーは{}件です。{}",
            active.len(),
            descriptions.join("。")
        );
        let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);
    }
}

/// Handle timer cancel intent: cancel by label
fn handle_timer_cancel(
    label: &str,
    timer_manager: &mut TimerManager,
    tts: &VoicevoxTts,
    playback: &audio::AudioPlayback,
    clients: &PipelineClients,
) {
    if label.is_empty() {
        let _ = play_fixed_response(
            "キャンセルするタイマーの名前を指定してください",
            tts,
            playback,
            &clients.tts_client,
            None,
        );
        return;
    }
    if timer_manager.cancel_by_label(label) {
        let msg = format!("{}のタイマーをキャンセルしました", label);
        let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);
    } else {
        let msg = format!("{}というタイマーは見つかりませんでした", label);
        let _ = play_fixed_response(&msg, tts, playback, &clients.tts_client, None);
    }
}

/// Build system prompt from a character file
#[cfg(feature = "gui")]
fn build_system_prompt_from_file(char_file: &str, base_prompt: &str) -> Result<String> {
    let content = std::fs::read_to_string(char_file)?;
    let character: config::CharacterConfig = toml::from_str(&content)?;

    let mut prompt = format!(
        "あなたは「{}」という名前の音声アシスタントです。\n性格: {}\n回答ルール:\n{}",
        character.name,
        character.personality.trim(),
        character.response_rules.trim()
    );

    if !base_prompt.is_empty() {
        prompt.push_str(&format!("\n\n{}", base_prompt.trim()));
    }

    Ok(prompt)
}
