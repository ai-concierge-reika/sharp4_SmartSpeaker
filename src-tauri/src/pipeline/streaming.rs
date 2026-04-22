use anyhow::Result;
use log::{info, warn};
use reqwest::blocking::Client;
use rodio::Decoder;
use std::io::Cursor;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Callback for streaming conversation updates to the GUI.
///
/// Parameters: `(accumulated_text, is_streaming_update)`
/// - `false`: first sentence — create a new message bubble
/// - `true`: subsequent sentences — update the existing bubble
pub type GuiNotifier = Arc<dyn Fn(&str, bool) + Send + Sync>;

/// LLM streaming connection timeout (seconds).
/// Allows time for initial model loading on GPU.
const LLM_CONNECT_TIMEOUT_SECS: u64 = 120;
/// TTS API request timeout (seconds)
const TTS_REQUEST_TIMEOUT_SECS: u64 = 60;
/// TTS API connection timeout (seconds)
const TTS_CONNECT_TIMEOUT_SECS: u64 = 10;
/// Max response length (characters) on the pipeline side
const MAX_RESPONSE_LENGTH: usize = 50_000;

use crate::apps::calendar::CalendarClient;
use crate::apps::household_budget::HouseholdBudgetClient;
use crate::apps::news_feeder::NewsFeederClient;
use crate::apps::recipe::RecipeClient;
use crate::apps::weather::WeatherClient;
use crate::apps::web_search::WebSearchClient;
use crate::audio::AudioPlayback;
use crate::config::AppsConfig;
use crate::llm::tool_call::{self, FirstRoundResult};
use crate::llm::OllamaLlm;
use crate::rag::RagEngine;
use crate::tts::{synthesize_with_client, VoicevoxTts};

use super::detect_intent;
use super::sentence_splitter::SentenceSplitter;
use super::Intent;

/// Pre-built HTTP clients for the streaming pipeline
pub struct PipelineClients {
    /// Client for LLM streaming (no read timeout)
    pub llm_client: Client,
    /// Client for TTS synthesis
    pub tts_client: Client,
    /// Household budget app client (when enabled)
    pub budget_client: Option<HouseholdBudgetClient>,
    /// News feeder client (when enabled)
    pub news_client: Option<NewsFeederClient>,
    /// Web search client (when enabled)
    pub web_search_client: Option<WebSearchClient>,
    /// Weather client (when enabled)
    pub weather_client: Option<WeatherClient>,
    /// Rakuten Recipe client (when enabled)
    pub recipe_client: Option<RecipeClient>,
    /// Google Calendar client (when enabled); wrapped for interior mutability
    /// because authenticate() and fetch_events_text() require &mut self.
    pub calendar_client: Option<Arc<Mutex<CalendarClient>>>,
}

impl PipelineClients {
    /// Create HTTP clients for the pipeline
    pub fn new(apps_config: &AppsConfig) -> Result<Self> {
        let llm_client = Client::builder()
            .connect_timeout(Duration::from_secs(LLM_CONNECT_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| Client::new());

        let tts_client = Client::builder()
            .timeout(Duration::from_secs(TTS_REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(TTS_CONNECT_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| Client::new());

        let budget_client = if apps_config.household_budget.enabled {
            match HouseholdBudgetClient::new(&apps_config.household_budget.endpoint) {
                Ok(c) => Some(c),
                Err(e) => {
                    warn!("Failed to initialize budget client: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let news_client = if apps_config.news_feeder.enabled {
            match NewsFeederClient::new(&apps_config.news_feeder.endpoint) {
                Ok(c) => Some(c),
                Err(e) => {
                    warn!("Failed to initialize news client: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let web_search_client =
            if apps_config.web_search.enabled && !apps_config.web_search.api_key.is_empty() {
                match WebSearchClient::new(&apps_config.web_search) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        warn!("Failed to initialize web search client: {}", e);
                        None
                    }
                }
            } else {
                None
            };

        let weather_client = if apps_config.weather.enabled {
            match WeatherClient::new(&apps_config.weather.area_code) {
                Ok(c) => Some(c),
                Err(e) => {
                    warn!("Failed to initialize weather client: {}", e);
                    None
                }
            }
        } else {
            None
        };

        let recipe_client =
            if apps_config.recipe.enabled && !apps_config.recipe.app_id.is_empty() {
                match RecipeClient::new(&apps_config.recipe) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        warn!("Failed to initialize recipe client: {}", e);
                        None
                    }
                }
            } else {
                None
            };

        let calendar_client =
            if apps_config.calendar.enabled && !apps_config.calendar.client_id.is_empty() {
                match CalendarClient::new(
                    &apps_config.calendar.client_id,
                    &apps_config.calendar.client_secret,
                    &apps_config.calendar.redirect_uri,
                ) {
                    Ok(c) => Some(Arc::new(Mutex::new(c))),
                    Err(e) => {
                        warn!("Failed to initialize calendar client: {}", e);
                        None
                    }
                }
            } else {
                None
            };

        Ok(Self {
            llm_client,
            tts_client,
            budget_client,
            news_client,
            web_search_client,
            weather_client,
            recipe_client,
            calendar_client,
        })
    }
}

/// Stream LLM -> TTS -> Playback pipeline.
///
/// Starts TTS synthesis and playback as soon as the first sentence is ready,
/// processing remaining sentences in parallel in the background.
pub fn process_command_streaming(
    command: &str,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    rag: &mut Option<RagEngine>,
    stt_duration: Duration,
    clients: &PipelineClients,
    gui: Option<GuiNotifier>,
) -> Result<String> {
    let pipeline_start = Instant::now();

    println!(">>> Processing: \"{}\"", command);

    // Intent detection: skip LLM pipeline for fact-save
    match detect_intent(command) {
        Intent::SaveFact(fact) => {
            if let Some(ref mut engine) = rag {
                engine.save_fact(&fact)?;
                return play_fixed_response("覚えました", tts, playback, &clients.tts_client, gui.as_ref());
            } else {
                return play_fixed_response("記憶機能が無効です", tts, playback, &clients.tts_client, gui.as_ref());
            }
        }
        Intent::HouseholdBudget(query) => {
            return handle_app_query(
                "家計簿",
                clients
                    .budget_client
                    .as_ref()
                    .map(|c| c.handle_query(&query)),
                "家計簿アプリが無効です",
                None,
                llm,
                tts,
                playback,
                rag,
                clients,
                gui,
            );
        }
        Intent::NewsFeed(query) => {
            return handle_app_query(
                "ニュース",
                clients.news_client.as_ref().map(|c| c.handle_query(&query)),
                "ニュースアプリが無効です",
                None,
                llm,
                tts,
                playback,
                rag,
                clients,
                gui,
            );
        }
        Intent::Weather(body) => {
            let tomorrow = body.contains("明日");
            let weather_prompt = "\
以下は気象庁の天気予報データ（JSON形式）です。\
音声アシスタントとして、自然な日本語で天気を伝えてください。\n\
ルール:\n\
- 地域名・天気・最高/最低気温を必ず含める\n\
- 降水確率が30%以上の時間帯があれば傘が必要と伝える\n\
- 服装のアドバイスを一言添える（気温に応じて「厚手のコートが必要」「軽い上着で十分」など）\n\
- 3〜4文以内で簡潔にまとめる\n\
- 数字は正確に読み上げる\n\n";
            return handle_app_query(
                "天気",
                clients
                    .weather_client
                    .as_ref()
                    .map(|c| c.fetch_forecast(tomorrow)),
                "天気機能が無効です",
                Some(weather_prompt),
                llm,
                tts,
                playback,
                rag,
                clients,
                gui,
            );
        }
        Intent::Calendar(body) => {
            // Calendar is handled in main.rs (requires CalendarClient reference)
            // If it reaches here, the feature is not configured
            let _ = body;
            return play_fixed_response(
                "カレンダー機能が設定されていません",
                tts,
                playback,
                &clients.tts_client,
                gui.as_ref(),
            );
        }
        Intent::TimerSet(_) | Intent::TimerList | Intent::TimerCancel(_) => {
            // Timer intents are handled in main.rs (requires TimerManager reference)
            return Ok(String::new());
        }
        Intent::Query => { /* proceed to standard flow */ }
        // Music commands are handled in main.rs — should not reach here
        _ => return Ok(String::new()),
    }

    // Retrieve RAG context (synchronous)
    let augmented_prompt = if let Some(ref mut rag_engine) = rag {
        match rag_engine.retrieve_context(command) {
            Ok(context) if !context.is_empty() => {
                info!("RAG: context retrieved");
                format!(
                    "以下の参考情報を踏まえて回答してください:\n\n{}\n\n質問: {}",
                    context, command
                )
            }
            Ok(_) => command.to_string(),
            Err(e) => {
                warn!("Failed to retrieve RAG context: {}", e);
                command.to_string()
            }
        }
    } else {
        command.to_string()
    };

    // Use tool calling path when any tool client is available
    let has_tools = clients.web_search_client.is_some()
        || clients.recipe_client.is_some()
        || clients.calendar_client.is_some();
    if has_tools {
        return process_query_with_tools(
            command,
            &augmented_prompt,
            llm,
            tts,
            playback,
            rag,
            stt_duration,
            clients,
            pipeline_start,
            gui,
        );
    }

    // Create channels
    let (sentence_tx, sentence_rx) = mpsc::channel::<String>();
    let (audio_tx, audio_rx) = mpsc::channel::<(String, Vec<u8>)>();

    // --- Thread 1: LLM streaming -> sentence splitting -> sentence_tx ---
    let llm_prompt = augmented_prompt.clone();
    // OllamaLlm is not Send, so clone the fields needed for streaming
    let llm_endpoint = llm.endpoint().to_string();
    let llm_model = llm.model().to_string();
    let llm_system_prompt = llm.system_prompt().to_string();
    // Client is Send + Sync, so clone for the thread
    let llm_client = clients.llm_client.clone();

    let llm_handle = thread::spawn(move || -> Result<String> {
        let messages = vec![
            crate::llm::ChatMessage {
                role: "system".to_string(),
                content: llm_system_prompt,
            },
            crate::llm::ChatMessage {
                role: "user".to_string(),
                content: llm_prompt,
            },
        ];

        #[derive(serde::Serialize)]
        struct ChatRequest {
            model: String,
            messages: Vec<crate::llm::ChatMessage>,
            stream: bool,
        }

        let request = ChatRequest {
            model: llm_model,
            messages,
            stream: true,
        };

        let url = format!("{}/api/chat", llm_endpoint);
        let response = llm_client.post(&url).json(&request).send()?;

        if !response.status().is_success() {
            anyhow::bail!("Ollama API error: status code {}", response.status());
        }

        let reader = std::io::BufReader::new(response);
        let mut splitter = SentenceSplitter::new();
        let mut full_response = String::new();
        let mut first_sentence = true;

        use std::io::BufRead;
        for line_result in reader.lines() {
            match line_result {
                Ok(line) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<crate::llm::ChatStreamChunk>(&line) {
                        Ok(chunk) => {
                            full_response.push_str(&chunk.message.content);

                            // Response size limit
                            if full_response.len() > MAX_RESPONSE_LENGTH {
                                warn!(
                                    "LLM response reached size limit ({} chars), truncating",
                                    full_response.len()
                                );
                                break;
                            }

                            // Split into sentences and send
                            let sentences = splitter.push(&chunk.message.content);
                            for sentence in sentences {
                                if first_sentence {
                                    let elapsed = pipeline_start.elapsed();
                                    info!(
                                        "First sentence emitted: {:.2}s \"{}\"",
                                        elapsed.as_secs_f32(),
                                        sentence
                                    );
                                    first_sentence = false;
                                }
                                if sentence_tx.send(sentence).is_err() {
                                    // Receiver disconnected (TTS thread stopped, etc.)
                                    return Ok(full_response.trim().to_string());
                                }
                            }

                            if chunk.done {
                                break;
                            }
                        }
                        Err(e) => {
                            warn!("Failed to parse stream chunk: {}", e);
                            continue;
                        }
                    }
                }
                Err(e) => {
                    warn!("Stream read error (continuing with text so far): {}", e);
                    break;
                }
            }
        }

        // Flush remaining buffer
        if let Some(remaining) = splitter.flush() {
            let _ = sentence_tx.send(remaining);
        }

        // sentence_tx is dropped at scope exit, causing TTS recv to return error
        Ok(full_response.trim().to_string())
    });

    // --- Thread 2: TTS synthesis -> audio_tx ---
    let tts_endpoint = tts.endpoint().to_string();
    let tts_speaker_id = tts.speaker_id();
    let tts_speed = tts.speed();
    let tts_client = clients.tts_client.clone();

    let tts_handle = thread::spawn(move || {
        while let Ok(sentence) = sentence_rx.recv() {
            info!("TTS synthesizing: \"{}\"", sentence);
            let tts_start = Instant::now();

            match synthesize_with_client(
                &tts_client,
                &tts_endpoint,
                tts_speaker_id,
                tts_speed,
                &sentence,
            ) {
                Ok(wav_data) => {
                    let tts_time = tts_start.elapsed();
                    info!(
                        "TTS synthesis done: {:.2}s ({} bytes)",
                        tts_time.as_secs_f32(),
                        wav_data.len()
                    );
                    if audio_tx.send((sentence, wav_data)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    warn!("TTS synthesis error (skipping): {}", e);
                    continue;
                }
            }
        }
    });

    // --- Main Thread: Playback ---
    let sink = playback.create_sink()?;
    let mut segment_count = 0;
    let mut gui_accumulated = String::new();

    while let Ok((sentence_text, wav_data)) = audio_rx.recv() {
        // Update GUI with streaming text (synchronized with playback)
        if !sentence_text.is_empty() {
            if !gui_accumulated.is_empty() {
                gui_accumulated.push('\n');
            }
            gui_accumulated.push_str(&sentence_text);
            if let Some(ref notifier) = gui {
                notifier(&gui_accumulated, segment_count > 0);
            }
        }

        match Decoder::new(Cursor::new(wav_data)) {
            Ok(source) => {
                sink.append(source);
                segment_count += 1;
                info!("Added to playback queue: segment {}", segment_count);
            }
            Err(e) => {
                warn!("WAV decode error (skipping): {}", e);
                continue;
            }
        }
    }

    // Wait for all segments to finish playing
    sink.sleep_until_end();

    let total_time = stt_duration + pipeline_start.elapsed();
    info!(
        "Pipeline complete: {:.2}s (STT: {:.2}s + processing+playback: {:.2}s, {} segments)",
        total_time.as_secs_f32(),
        stt_duration.as_secs_f32(),
        pipeline_start.elapsed().as_secs_f32(),
        segment_count
    );

    // Wait for threads to complete
    let full_response = llm_handle
        .join()
        .map_err(|_| anyhow::anyhow!("LLM thread panicked"))?;
    tts_handle
        .join()
        .map_err(|_| anyhow::anyhow!("TTS thread panicked"))?;

    let response_text = match full_response {
        Ok(text) => text,
        Err(e) => {
            return Err(e);
        }
    };

    println!(">>> Response: \"{}\"", response_text);

    // Save conversation
    if let Some(ref mut rag_engine) = rag {
        if let Err(e) = rag_engine.save_conversation(command, &response_text) {
            warn!("Failed to save conversation: {:?}", e);
        }
    }

    println!();
    Ok(response_text)
}

/// Common helper to process external app query results.
///
/// Fetches data from the app, summarizes via LLM for speech -> TTS -> playback.
/// Plays a fixed message when the app is disabled or on error.
#[allow(clippy::too_many_arguments)]
fn handle_app_query(
    app_name: &str,
    query_result: Option<Result<String>>,
    disabled_msg: &str,
    custom_prompt_prefix: Option<&str>,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    rag: &mut Option<RagEngine>,
    clients: &PipelineClients,
    gui: Option<GuiNotifier>,
) -> Result<String> {
    let data_text = match query_result {
        Some(Ok(text)) => text,
        Some(Err(e)) => {
            warn!("Failed to fetch {} data: {}", app_name, e);
            let msg = format!("{}のデータ取得に失敗しました", app_name);
            return play_fixed_response(&msg, tts, playback, &clients.tts_client, gui.as_ref());
        }
        None => {
            return play_fixed_response(disabled_msg, tts, playback, &clients.tts_client, gui.as_ref());
        }
    };

    info!("{} data fetched: {} chars", app_name, data_text.len());

    // Use custom prompt prefix if provided, otherwise fall back to generic summarization prompt
    let prompt = match custom_prompt_prefix {
        Some(prefix) => format!("{}{}", prefix, data_text),
        None => format!(
            "以下は{}のデータです。3文以内で簡潔に日本語で読み上げてください。数字は正確に伝えてください。\n\n{}",
            app_name, data_text
        ),
    };

    // Summarize and play via streaming pipeline
    process_llm_streaming(&prompt, llm, tts, playback, rag, clients, gui)
}

/// LLM streaming -> TTS -> playback pipeline (custom prompt version).
///
/// Extracted LLM portion of process_command_streaming.
/// Used for streaming playback with arbitrary prompts (e.g. app result summaries).
fn process_llm_streaming(
    prompt: &str,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    rag: &mut Option<RagEngine>,
    clients: &PipelineClients,
    gui: Option<GuiNotifier>,
) -> Result<String> {
    let (sentence_tx, sentence_rx) = mpsc::channel::<String>();
    let (audio_tx, audio_rx) = mpsc::channel::<(String, Vec<u8>)>();

    let llm_prompt = prompt.to_string();
    let llm_endpoint = llm.endpoint().to_string();
    let llm_model = llm.model().to_string();
    let llm_system_prompt = llm.system_prompt().to_string();
    let llm_client = clients.llm_client.clone();

    let llm_handle = thread::spawn(move || -> Result<String> {
        let messages = vec![
            crate::llm::ChatMessage {
                role: "system".to_string(),
                content: llm_system_prompt,
            },
            crate::llm::ChatMessage {
                role: "user".to_string(),
                content: llm_prompt,
            },
        ];

        #[derive(serde::Serialize)]
        struct ChatRequest {
            model: String,
            messages: Vec<crate::llm::ChatMessage>,
            stream: bool,
        }

        let request = ChatRequest {
            model: llm_model,
            messages,
            stream: true,
        };

        let url = format!("{}/api/chat", llm_endpoint);
        let response = llm_client.post(&url).json(&request).send()?;

        if !response.status().is_success() {
            anyhow::bail!("Ollama API error: status code {}", response.status());
        }

        let reader = std::io::BufReader::new(response);
        let mut splitter = SentenceSplitter::new();
        let mut full_response = String::new();

        use std::io::BufRead;
        for line_result in reader.lines() {
            match line_result {
                Ok(line) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<crate::llm::ChatStreamChunk>(&line) {
                        Ok(chunk) => {
                            full_response.push_str(&chunk.message.content);
                            if full_response.len() > MAX_RESPONSE_LENGTH {
                                warn!("LLM response reached size limit, truncating");
                                break;
                            }
                            let sentences = splitter.push(&chunk.message.content);
                            for sentence in sentences {
                                if sentence_tx.send(sentence).is_err() {
                                    return Ok(full_response.trim().to_string());
                                }
                            }
                            if chunk.done {
                                break;
                            }
                        }
                        Err(e) => {
                            warn!("Failed to parse stream chunk: {}", e);
                            continue;
                        }
                    }
                }
                Err(e) => {
                    warn!("Stream read error: {}", e);
                    break;
                }
            }
        }

        if let Some(remaining) = splitter.flush() {
            let _ = sentence_tx.send(remaining);
        }

        Ok(full_response.trim().to_string())
    });

    let tts_endpoint = tts.endpoint().to_string();
    let tts_speaker_id = tts.speaker_id();
    let tts_speed = tts.speed();
    let tts_client = clients.tts_client.clone();

    let tts_handle = thread::spawn(move || {
        while let Ok(sentence) = sentence_rx.recv() {
            info!("TTS synthesizing: \"{}\"", sentence);
            match synthesize_with_client(
                &tts_client,
                &tts_endpoint,
                tts_speaker_id,
                tts_speed,
                &sentence,
            ) {
                Ok(wav_data) => {
                    if audio_tx.send((sentence, wav_data)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    warn!("TTS synthesis error (skipping): {}", e);
                    continue;
                }
            }
        }
    });

    let mut gui_accumulated = String::new();
    let mut segment_count = 0;
    while let Ok((sentence_text, wav_data)) = audio_rx.recv() {
        let source = match Decoder::new(Cursor::new(wav_data)) {
            Ok(s) => s,
            Err(e) => {
                warn!("WAV decode error (skipping): {}", e);
                continue;
            }
        };
        // Accumulate text and notify GUI just before playback starts
        if !sentence_text.is_empty() {
            if !gui_accumulated.is_empty() {
                gui_accumulated.push('\n');
            }
            gui_accumulated.push_str(&sentence_text);
            if let Some(ref notifier) = gui {
                notifier(&gui_accumulated, segment_count > 0);
            }
        }
        let sink = playback.create_sink()?;
        sink.append(source);
        sink.sleep_until_end();
        segment_count += 1;
    }

    let full_response = llm_handle
        .join()
        .map_err(|_| anyhow::anyhow!("LLM thread panicked"))??;
    tts_handle
        .join()
        .map_err(|_| anyhow::anyhow!("TTS thread panicked"))?;

    println!(">>> Response: \"{}\"", full_response);

    // Save conversation
    if let Some(ref mut rag_engine) = rag {
        if let Err(e) = rag_engine.save_conversation(prompt, &full_response) {
            warn!("Failed to save conversation: {:?}", e);
        }
    }

    println!();
    Ok(full_response)
}

/// Synthesize and play fixed text via TTS (shortcut path, skips LLM)
pub fn play_fixed_response(
    text: &str,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    client: &Client,
    gui: Option<&GuiNotifier>,
) -> Result<String> {
    println!(">>> Response: \"{}\"", text);

    // Notify GUI immediately for fixed responses
    if let Some(notifier) = gui {
        notifier(text, false);
    }

    let wav_data =
        synthesize_with_client(client, tts.endpoint(), tts.speaker_id(), tts.speed(), text)?;

    let sink = playback.create_sink()?;
    match Decoder::new(Cursor::new(wav_data)) {
        Ok(source) => {
            sink.append(source);
            sink.sleep_until_end();
        }
        Err(e) => {
            warn!("WAV decode error: {}", e);
        }
    }

    println!();
    Ok(text.to_string())
}

/// Query processing with tool calling support.
///
/// Round 1: Non-streaming LLM call to determine tool call.
/// - DirectResponse -> pipe_text_to_tts for immediate playback
/// - ToolCallRequested -> execute tool -> round 2 streaming TTS playback
#[allow(clippy::too_many_arguments)]
fn process_query_with_tools(
    command: &str,
    augmented_prompt: &str,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    rag: &mut Option<RagEngine>,
    stt_duration: Duration,
    clients: &PipelineClients,
    pipeline_start: Instant,
    gui: Option<GuiNotifier>,
) -> Result<String> {
    let mut tools = vec![
        tool_call::web_search_tool_definition(),
        tool_call::search_recipe_tool_definition(),
    ];
    if clients.calendar_client.is_some() {
        tools.push(tool_call::get_calendar_events_tool_definition());
    }

    let calendar_instructions = if clients.calendar_client.is_some() {
        "\n\n## カレンダーについて\n- ユーザーが今日・明日・予定・スケジュール・カレンダーについて質問したら、必ず get_calendar_events ツールを使う\n- 自分の知識で予定を答えようとしてはいけない。必ずツールを呼ぶこと"
    } else {
        ""
    };

    let tool_system_prompt = format!(
        "{}\n\n最新の情報、ニュース、天気、時事問題について聞かれた場合はweb_searchツールを使って調べてください。一般的な知識で答えられる質問にはツールを使わず直接答えてください。\n\n## レシピ提案について\n- ユーザーが料理やレシピについて質問したら、search_recipe ツールを使って検索する\n- レシピを伝えるときは音声で聞きやすいように簡潔にまとめる\n- 材料は箇条書きではなく「〇〇と〇〇と〇〇を使います」のように自然な文で伝える\n- 手順は最大5ステップに要約し、「まず」「次に」「最後に」のような接続詞を使う\n- 調理時間の目安を最後に伝える\n- 提案後は「他のレシピも探しましょうか？」など会話を続ける一言を添える{}",
        llm.system_prompt(),
        calendar_instructions
    );

    let messages = vec![
        crate::llm::ChatMessage {
            role: "system".to_string(),
            content: tool_system_prompt.clone(),
        },
        crate::llm::ChatMessage {
            role: "user".to_string(),
            content: augmented_prompt.to_string(),
        },
    ];

    info!("Tool Calling round 1: determining tool call...");
    let first_result = tool_call::chat_first_round(
        &clients.llm_client,
        llm.endpoint(),
        llm.model(),
        messages.clone(),
        tools,
    )?;

    match first_result {
        FirstRoundResult::DirectResponse(text) => {
            info!(
                "No tool needed: direct response ({:.2}s)",
                pipeline_start.elapsed().as_secs_f32()
            );
            let response_text = text.trim().to_string();
            println!(">>> Response: \"{}\"", response_text);
            // Notify GUI immediately for direct responses
            if let Some(ref notifier) = gui {
                notifier(&response_text, false);
            }
            pipe_text_to_tts(&response_text, tts, playback, clients)?;

            if let Some(ref mut rag_engine) = rag {
                if let Err(e) = rag_engine.save_conversation(command, &response_text) {
                    warn!("Failed to save conversation: {:?}", e);
                }
            }

            let total_time = stt_duration + pipeline_start.elapsed();
            info!(
                "Pipeline complete (DirectResponse): {:.2}s",
                total_time.as_secs_f32()
            );
            println!();
            Ok(response_text)
        }
        FirstRoundResult::ToolCallRequested {
            assistant_message,
            tool_calls,
        } => {
            // Execute tools
            let mut tool_results = Vec::new();
            for tc in &tool_calls {
                info!(
                    "Executing tool: {} args={}",
                    tc.function.name, tc.function.arguments
                );
                let result = match tool_call::execute_tool_call(
                    tc,
                    clients.web_search_client.as_ref(),
                    clients.recipe_client.as_ref(),
                    clients.calendar_client.as_ref(),
                ) {
                        Ok(r) => r,
                        Err(e) => {
                            warn!("Tool execution error: {}", e);
                            format!(
                                "ツール実行に失敗しました: {}。手持ちの知識で回答してください。",
                                e
                            )
                        }
                    };
                info!("Tool result: {} chars", result.len());
                tool_results.push(result);
            }

            // Build round-2 messages array as serde_json::Value
            // (to preserve the tool_calls field as-is)
            let mut second_messages: Vec<serde_json::Value> = vec![
                serde_json::json!({
                    "role": "system",
                    "content": tool_system_prompt,
                }),
                serde_json::json!({
                    "role": "user",
                    "content": augmented_prompt,
                }),
            ];

            // Add assistant's tool_call response as-is (preserves tool_calls)
            second_messages.push(serde_json::to_value(&assistant_message)?);

            // Add tool results
            for result in &tool_results {
                second_messages.push(serde_json::json!({
                    "role": "tool",
                    "content": result,
                }));
            }

            info!(
                "Tool Calling round 2: streaming start ({:.2}s elapsed)",
                pipeline_start.elapsed().as_secs_f32()
            );

            // Round 2: streaming TTS pipeline
            let response_text = stream_chat_to_tts_raw(
                second_messages,
                llm,
                tts,
                playback,
                clients,
                pipeline_start,
                gui,
            )?;

            println!(">>> Response: \"{}\"", response_text);

            if let Some(ref mut rag_engine) = rag {
                if let Err(e) = rag_engine.save_conversation(command, &response_text) {
                    warn!("Failed to save conversation: {:?}", e);
                }
            }

            let total_time = stt_duration + pipeline_start.elapsed();
            info!(
                "Pipeline complete (ToolCall): {:.2}s",
                total_time.as_secs_f32()
            );
            println!();
            Ok(response_text)
        }
    }
}

/// Split text into sentences, synthesize via TTS, and play (no LLM streaming)
fn pipe_text_to_tts(
    text: &str,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    clients: &PipelineClients,
) -> Result<()> {
    let (sentence_tx, sentence_rx) = mpsc::channel::<String>();
    let (audio_tx, audio_rx) = mpsc::channel::<Vec<u8>>();

    let text_owned = text.to_string();
    let _text_handle = thread::spawn(move || {
        let mut splitter = SentenceSplitter::new();
        let sentences = splitter.push(&text_owned);
        for sentence in sentences {
            if sentence_tx.send(sentence).is_err() {
                return;
            }
        }
        if let Some(remaining) = splitter.flush() {
            let _ = sentence_tx.send(remaining);
        }
    });

    let tts_endpoint = tts.endpoint().to_string();
    let tts_speaker_id = tts.speaker_id();
    let tts_speed = tts.speed();
    let tts_client = clients.tts_client.clone();

    let _tts_handle = thread::spawn(move || {
        while let Ok(sentence) = sentence_rx.recv() {
            info!("TTS synthesizing: \"{}\"", sentence);
            match synthesize_with_client(
                &tts_client,
                &tts_endpoint,
                tts_speaker_id,
                tts_speed,
                &sentence,
            ) {
                Ok(wav_data) => {
                    if audio_tx.send(wav_data).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    warn!("TTS synthesis error (skipping): {}", e);
                    continue;
                }
            }
        }
    });

    let sink = playback.create_sink()?;
    while let Ok(wav_data) = audio_rx.recv() {
        match Decoder::new(Cursor::new(wav_data)) {
            Ok(source) => sink.append(source),
            Err(e) => {
                warn!("WAV decode error (skipping): {}", e);
                continue;
            }
        }
    }
    sink.sleep_until_end();
    Ok(())
}

/// Stream LLM -> TTS -> playback pipeline from a serde_json::Value messages array.
///
/// Accepts Value-typed messages to preserve assistant messages containing
/// tool_calls fields as-is.
fn stream_chat_to_tts_raw(
    messages: Vec<serde_json::Value>,
    llm: &OllamaLlm,
    tts: &VoicevoxTts,
    playback: &AudioPlayback,
    clients: &PipelineClients,
    pipeline_start: Instant,
    gui: Option<GuiNotifier>,
) -> Result<String> {
    let (sentence_tx, sentence_rx) = mpsc::channel::<String>();
    let (audio_tx, audio_rx) = mpsc::channel::<(String, Vec<u8>)>();

    let llm_endpoint = llm.endpoint().to_string();
    let llm_model = llm.model().to_string();
    let llm_client = clients.llm_client.clone();

    let llm_handle = thread::spawn(move || -> Result<String> {
        let request = serde_json::json!({
            "model": llm_model,
            "messages": messages,
            "stream": true,
        });

        let url = format!("{}/api/chat", llm_endpoint);
        let response = llm_client.post(&url).json(&request).send()?;

        if !response.status().is_success() {
            anyhow::bail!("Ollama API error: status code {}", response.status());
        }

        let reader = std::io::BufReader::new(response);
        let mut splitter = SentenceSplitter::new();
        let mut full_response = String::new();
        let mut first_sentence = true;

        use std::io::BufRead;
        for line_result in reader.lines() {
            match line_result {
                Ok(line) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<crate::llm::ChatStreamChunk>(&line) {
                        Ok(chunk) => {
                            full_response.push_str(&chunk.message.content);
                            if full_response.len() > MAX_RESPONSE_LENGTH {
                                warn!("LLM response reached size limit, truncating");
                                break;
                            }
                            let sentences = splitter.push(&chunk.message.content);
                            for sentence in sentences {
                                if first_sentence {
                                    let elapsed = pipeline_start.elapsed();
                                    info!(
                                        "First sentence emitted: {:.2}s \"{}\"",
                                        elapsed.as_secs_f32(),
                                        sentence
                                    );
                                    first_sentence = false;
                                }
                                if sentence_tx.send(sentence).is_err() {
                                    return Ok(full_response.trim().to_string());
                                }
                            }
                            if chunk.done {
                                break;
                            }
                        }
                        Err(e) => {
                            warn!("Failed to parse stream chunk: {}", e);
                            continue;
                        }
                    }
                }
                Err(e) => {
                    warn!("Stream read error: {}", e);
                    break;
                }
            }
        }

        if let Some(remaining) = splitter.flush() {
            let _ = sentence_tx.send(remaining);
        }

        Ok(full_response.trim().to_string())
    });

    let tts_endpoint = tts.endpoint().to_string();
    let tts_speaker_id = tts.speaker_id();
    let tts_speed = tts.speed();
    let tts_client = clients.tts_client.clone();

    let tts_handle = thread::spawn(move || {
        while let Ok(sentence) = sentence_rx.recv() {
            info!("TTS synthesizing: \"{}\"", sentence);
            match synthesize_with_client(
                &tts_client,
                &tts_endpoint,
                tts_speaker_id,
                tts_speed,
                &sentence,
            ) {
                Ok(wav_data) => {
                    if audio_tx.send((sentence, wav_data)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    warn!("TTS synthesis error (skipping): {}", e);
                    continue;
                }
            }
        }
    });

    let mut gui_accumulated = String::new();
    let mut segment_count = 0;
    while let Ok((sentence_text, wav_data)) = audio_rx.recv() {
        let source = match Decoder::new(Cursor::new(wav_data)) {
            Ok(s) => s,
            Err(e) => {
                warn!("WAV decode error (skipping): {}", e);
                continue;
            }
        };
        // Accumulate text and notify GUI just before playback starts
        if !sentence_text.is_empty() {
            if !gui_accumulated.is_empty() {
                gui_accumulated.push('\n');
            }
            gui_accumulated.push_str(&sentence_text);
            if let Some(ref notifier) = gui {
                notifier(&gui_accumulated, segment_count > 0);
            }
        }
        let sink = playback.create_sink()?;
        sink.append(source);
        sink.sleep_until_end();
        segment_count += 1;
    }

    let full_response = llm_handle
        .join()
        .map_err(|_| anyhow::anyhow!("LLM thread panicked"))??;
    tts_handle
        .join()
        .map_err(|_| anyhow::anyhow!("TTS thread panicked"))?;

    Ok(full_response)
}

/// Parse timer command body using LLM.
///
/// Returns (duration_seconds, label) on success.
/// Sends the body to the LLM with a specialized system prompt
/// requesting structured JSON output.
pub fn parse_timer_with_llm(
    body: &str,
    llm: &OllamaLlm,
    clients: &PipelineClients,
) -> Result<(u64, String)> {
    let system_prompt = concat!(
        "You are a timer parser. Extract the duration and label from the user's utterance.\n",
        "Respond ONLY with JSON in this exact format: {\"minutes\": N, \"seconds\": N, \"label\": \"...\"}\n",
        "Examples:\n",
        "  \"3分、パスタ\" -> {\"minutes\": 3, \"seconds\": 0, \"label\": \"パスタ\"}\n",
        "  \"30秒 卵\" -> {\"minutes\": 0, \"seconds\": 30, \"label\": \"卵\"}\n",
        "  \"1分半 お湯\" -> {\"minutes\": 1, \"seconds\": 30, \"label\": \"お湯\"}\n",
        "  \"5分\" -> {\"minutes\": 5, \"seconds\": 0, \"label\": \"タイマー\"}\n",
        "If no label is given, use \"タイマー\" as the label.\n",
        "If no duration is found, use 0 for both minutes and seconds.\n",
        "Output ONLY the JSON, no other text.",
    );

    let messages = vec![
        crate::llm::ChatMessage {
            role: "system".to_string(),
            content: system_prompt.to_string(),
        },
        crate::llm::ChatMessage {
            role: "user".to_string(),
            content: body.to_string(),
        },
    ];

    #[derive(serde::Serialize)]
    struct ChatRequest {
        model: String,
        messages: Vec<crate::llm::ChatMessage>,
        stream: bool,
    }

    let request = ChatRequest {
        model: llm.model().to_string(),
        messages,
        stream: false,
    };

    let url = format!("{}/api/chat", llm.endpoint());
    let response = clients.llm_client.post(&url).json(&request).send()?;

    if !response.status().is_success() {
        anyhow::bail!("Ollama API error: status {}", response.status());
    }

    #[derive(serde::Deserialize)]
    struct ChatResp {
        message: ChatRespMsg,
    }
    #[derive(serde::Deserialize)]
    struct ChatRespMsg {
        #[serde(default)]
        content: String,
    }

    let resp: ChatResp = response.json()?;
    let content = resp.message.content.trim().to_string();
    info!("Timer LLM response: {}", content);

    // Extract JSON from response (may contain markdown fences)
    let json_str = extract_json_from_response(&content);

    let parsed: serde_json::Value = serde_json::from_str(json_str)
        .map_err(|e| anyhow::anyhow!("Failed to parse timer JSON: {} (raw: {})", e, content))?;

    let minutes = parsed.get("minutes").and_then(|v| v.as_u64()).unwrap_or(0);
    let seconds = parsed.get("seconds").and_then(|v| v.as_u64()).unwrap_or(0);
    let label = parsed
        .get("label")
        .and_then(|v| v.as_str())
        .unwrap_or("タイマー")
        .to_string();

    let total_seconds = minutes * 60 + seconds;
    if total_seconds == 0 {
        anyhow::bail!("Timer duration is zero");
    }

    Ok((total_seconds, label))
}

/// Extract JSON object from an LLM response that may contain markdown fences
fn extract_json_from_response(text: &str) -> &str {
    // Try to find JSON between ```json ... ``` or ``` ... ```
    if let Some(start) = text.find("```json") {
        let after = &text[start + 7..];
        if let Some(end) = after.find("```") {
            return after[..end].trim();
        }
    }
    if let Some(start) = text.find("```") {
        let after = &text[start + 3..];
        if let Some(end) = after.find("```") {
            return after[..end].trim();
        }
    }
    // Try to find { ... }
    if let Some(start) = text.find('{') {
        if let Some(end) = text.rfind('}') {
            return &text[start..=end];
        }
    }
    text.trim()
}
