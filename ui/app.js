// Smart Speaker GUI - Frontend
// Uses Tauri global API (window.__TAURI__)

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

// DOM elements
const messagesEl = document.getElementById("messages");
const textInput = document.getElementById("text-input");
const btnSend = document.getElementById("btn-send");
const stateText = document.getElementById("state-text");
const pulseEl = document.getElementById("pulse");
const btnEngineToggle = document.getElementById("btn-engine-toggle");
const engineBtnIconStart = document.getElementById("engine-btn-icon-start");
const engineBtnIconStop = document.getElementById("engine-btn-icon-stop");
const engineBtnLabel = document.getElementById("engine-btn-label");
const settingsPanel = document.getElementById("settings-panel");
const selCharacter = document.getElementById("sel-character");
const selSpeaker = document.getElementById("sel-speaker");
const rangeSpeed = document.getElementById("range-speed");
const rangeVolume = document.getElementById("range-volume");
const valSpeed = document.getElementById("val-speed");
const valVolume = document.getElementById("val-volume");
const selModel = document.getElementById("sel-model");

// Wakeword DOM elements
const rangeWakewordThreshold = document.getElementById("range-wakeword-threshold");
const rangeWakewordAvgThreshold = document.getElementById("range-wakeword-avg-threshold");
const numWakewordMinScores = document.getElementById("num-wakeword-min-scores");
const valWakewordThreshold = document.getElementById("val-wakeword-threshold");
const valWakewordAvgThreshold = document.getElementById("val-wakeword-avg-threshold");
const btnSaveWakeword = document.getElementById("btn-save-wakeword");
const btnResetWakeword = document.getElementById("btn-reset-wakeword");
const wakewordSaveStatus = document.getElementById("wakeword-save-status");
const wakewordResetConfirm = document.getElementById("wakeword-reset-confirm");
const btnConfirmCancel = document.getElementById("btn-confirm-cancel");
const btnConfirmReset = document.getElementById("btn-confirm-reset");

// Wakeword defaults (must match config.rs default_* functions)
const WAKEWORD_DEFAULTS = { threshold: 0.35, avg_threshold: 0.15, min_scores: 3 };

// API Config DOM elements
const apiConfigPanel = document.getElementById("api-config");
const cfgLlmEndpoint = document.getElementById("cfg-llm-endpoint");
const cfgTtsEndpoint = document.getElementById("cfg-tts-endpoint");
const cfgWebsearchEnabled = document.getElementById("cfg-websearch-enabled");
const cfgWebsearchKey = document.getElementById("cfg-websearch-key");
const cfgCalendarEnabled = document.getElementById("cfg-calendar-enabled");
const cfgCalendarId = document.getElementById("cfg-calendar-id");
const cfgCalendarSecret = document.getElementById("cfg-calendar-secret");
const cfgSpotifyId = document.getElementById("cfg-spotify-id");
const cfgRecipeEnabled = document.getElementById("cfg-recipe-enabled");
const cfgRecipeAppId = document.getElementById("cfg-recipe-app-id");

// --- Panel switching ---

const navItems = document.querySelectorAll(".nav-item[data-panel]");
const conversationEl = document.getElementById("conversation");
const inputAreaEl = document.getElementById("input-area");

navItems.forEach((item) => {
  item.addEventListener("click", (e) => {
    e.preventDefault();
    const panel = item.dataset.panel;

    // Update active nav
    navItems.forEach((n) => n.classList.remove("active"));
    item.classList.add("active");

    // Toggle panels
    if (panel === "conversation") {
      conversationEl.classList.remove("hidden");
      inputAreaEl.classList.remove("hidden");
      apiConfigPanel.classList.add("hidden");
      settingsPanel.classList.add("hidden");
    } else if (panel === "api-config") {
      conversationEl.classList.add("hidden");
      inputAreaEl.classList.add("hidden");
      apiConfigPanel.classList.remove("hidden");
      settingsPanel.classList.add("hidden");
      loadApiConfig();
    } else if (panel === "settings") {
      conversationEl.classList.add("hidden");
      inputAreaEl.classList.add("hidden");
      apiConfigPanel.classList.add("hidden");
      settingsPanel.classList.remove("hidden");
      loadSettings();
    }
  });
});

// --- Message display ---

const displayNames = {
  user: "You",
  assistant: "AI Concierge",
};

function addMessage(role, text) {
  const div = document.createElement("div");
  div.className = `msg ${role}`;
  const label = document.createElement("div");
  label.className = "msg-label";
  label.textContent = role === "user" ? displayNames.user : displayNames.assistant;
  const body = document.createElement("div");
  body.className = "msg-body";
  body.textContent = text;
  div.appendChild(label);
  div.appendChild(body);
  messagesEl.appendChild(div);
  const conversation = document.getElementById("conversation");
  conversation.scrollTop = conversation.scrollHeight;
  return body;
}

function updateLastAssistant(text) {
  const msgs = messagesEl.querySelectorAll(".msg.assistant");
  if (msgs.length > 0) {
    const last = msgs[msgs.length - 1];
    const body = last.querySelector(".msg-body");
    if (body) body.textContent = text;
    const conversation = document.getElementById("conversation");
    conversation.scrollTop = conversation.scrollHeight;
  }
}

// --- State indicator ---

function setState(state, text) {
  pulseEl.className = "pulse-ring " + state;
  stateText.textContent = text;
}

// --- Service status ---

function setServiceStatus(service, ok) {
  const dot = document.getElementById(`dot-${service}`);
  if (dot) {
    dot.className = "status-dot" + (ok ? " ok" : "");
  }
}

// --- Send text command ---

async function sendCommand() {
  const text = textInput.value.trim();
  if (!text) return;
  textInput.value = "";
  btnSend.disabled = true;
  addMessage("user", text);
  try {
    await invoke("send_text_command", { text });
  } catch (e) {
    addMessage("assistant", "Error: " + e);
  }
  btnSend.disabled = false;
}

btnSend.addEventListener("click", sendCommand);
textInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.isComposing) sendCommand();
});

// --- Settings panel ---

rangeSpeed.addEventListener("input", () => {
  valSpeed.textContent = rangeSpeed.value;
});

rangeVolume.addEventListener("input", () => {
  valVolume.textContent = rangeVolume.value;
});

// Apply settings on change
selCharacter.addEventListener("change", () => {
  invoke("set_character", { name: selCharacter.value }).catch(console.error);
});

selSpeaker.addEventListener("change", () => {
  invoke("set_speaker", { id: parseInt(selSpeaker.value) }).catch(console.error);
});

rangeSpeed.addEventListener("change", () => {
  invoke("set_speed", { speed: parseFloat(rangeSpeed.value) }).catch(console.error);
});

rangeVolume.addEventListener("change", () => {
  invoke("set_volume", { volume: parseInt(rangeVolume.value) / 100.0 }).catch(console.error);
});

selModel.addEventListener("change", () => {
  invoke("set_model", { model: selModel.value }).catch(console.error);
});

// --- Wakeword settings ---

rangeWakewordThreshold.addEventListener("input", () => {
  valWakewordThreshold.textContent = parseFloat(rangeWakewordThreshold.value).toFixed(2);
});

rangeWakewordAvgThreshold.addEventListener("input", () => {
  valWakewordAvgThreshold.textContent = parseFloat(rangeWakewordAvgThreshold.value).toFixed(2);
});

btnSaveWakeword.addEventListener("click", async () => {
  await applyWakewordParams(
    parseFloat(rangeWakewordThreshold.value),
    parseFloat(rangeWakewordAvgThreshold.value),
    parseInt(numWakewordMinScores.value, 10)
  );
});

btnResetWakeword.addEventListener("click", () => {
  wakewordResetConfirm.classList.remove("hidden");
});

btnConfirmCancel.addEventListener("click", () => {
  wakewordResetConfirm.classList.add("hidden");
});

btnConfirmReset.addEventListener("click", async () => {
  wakewordResetConfirm.classList.add("hidden");
  await applyWakewordParams(
    WAKEWORD_DEFAULTS.threshold,
    WAKEWORD_DEFAULTS.avg_threshold,
    WAKEWORD_DEFAULTS.min_scores
  );
  // Update sliders/input to reflect defaults
  rangeWakewordThreshold.value = WAKEWORD_DEFAULTS.threshold;
  valWakewordThreshold.textContent = WAKEWORD_DEFAULTS.threshold.toFixed(2);
  rangeWakewordAvgThreshold.value = WAKEWORD_DEFAULTS.avg_threshold;
  valWakewordAvgThreshold.textContent = WAKEWORD_DEFAULTS.avg_threshold.toFixed(2);
  numWakewordMinScores.value = WAKEWORD_DEFAULTS.min_scores;
});

async function applyWakewordParams(threshold, avg_threshold, min_scores) {
  btnSaveWakeword.disabled = true;
  wakewordSaveStatus.textContent = "Saving...";
  wakewordSaveStatus.className = "save-status";
  try {
    await invoke("save_wakeword_params", {
      payload: { threshold, avg_threshold, min_scores },
    });
    wakewordSaveStatus.textContent = "Saved";
    wakewordSaveStatus.className = "save-status ok";
    setTimeout(() => {
      if (wakewordSaveStatus.classList.contains("ok")) {
        wakewordSaveStatus.textContent = "";
      }
    }, 2000);
  } catch (e) {
    wakewordSaveStatus.textContent = "Failed: " + e;
    wakewordSaveStatus.className = "save-status err";
  } finally {
    btnSaveWakeword.disabled = false;
  }
}

async function loadSettings() {
  try {
    const config = await invoke("get_config");

    // Populate speaker dropdown from live VOICEVOX speakers
    try {
      const speakers = await invoke("get_speakers");
      selSpeaker.innerHTML = "";
      for (const s of speakers) {
        const opt = document.createElement("option");
        opt.value = s.id;
        opt.textContent = `${s.speaker_name} (${s.name})`;
        selSpeaker.appendChild(opt);
      }
    } catch (e) {
      // VOICEVOX not running — keep whatever options exist (may be empty)
      console.warn("Could not load VOICEVOX speakers:", e);
      if (selSpeaker.options.length === 0) {
        const opt = document.createElement("option");
        opt.value = config.tts_speaker_id;
        opt.textContent = `Speaker ${config.tts_speaker_id} (VOICEVOX offline)`;
        selSpeaker.appendChild(opt);
      }
    }
    selSpeaker.value = config.tts_speaker_id;

    rangeSpeed.value = config.tts_speed;
    valSpeed.textContent = config.tts_speed;
    rangeVolume.value = Math.round(config.music_volume * 100);
    valVolume.textContent = Math.round(config.music_volume * 100);
    selModel.value = config.llm_model;

    // Populate character dropdown
    selCharacter.innerHTML = "";
    for (const ch of config.characters) {
      const opt = document.createElement("option");
      opt.value = ch;
      opt.textContent = ch;
      selCharacter.appendChild(opt);
    }
    selCharacter.value = config.current_character;

    // Wakeword params
    const t = config.wakeword_threshold ?? WAKEWORD_DEFAULTS.threshold;
    const a = config.wakeword_avg_threshold ?? WAKEWORD_DEFAULTS.avg_threshold;
    const m = config.wakeword_min_scores ?? WAKEWORD_DEFAULTS.min_scores;
    rangeWakewordThreshold.value = t;
    valWakewordThreshold.textContent = parseFloat(t).toFixed(2);
    rangeWakewordAvgThreshold.value = a;
    valWakewordAvgThreshold.textContent = parseFloat(a).toFixed(2);
    numWakewordMinScores.value = m;
  } catch (e) {
    console.error("Failed to load settings:", e);
  }
}

// --- Event listeners from backend ---

async function setupEventListeners() {
  await listen("service-status", (event) => {
    const { service, ok } = event.payload;
    setServiceStatus(service, ok);
  });

  await listen("listening-state", (event) => {
    const { state, text } = event.payload;
    setState(state, text);
    // If we receive a listening-state event, engine must be running
    if (!engineRunning) {
      setEngineRunning(true);
      btnEngineToggle.disabled = false;
    }
  });

  await listen("conversation-update", (event) => {
    const { role, text, streaming } = event.payload;
    if (role === "user") {
      addMessage("user", text);
    } else if (streaming) {
      // Update the last assistant message (streaming chunks)
      updateLastAssistant(text);
    } else {
      addMessage("assistant", text);
    }
  });

  await listen("engine-status", (event) => {
    const running = event.payload?.running ?? false;
    setEngineRunning(running);
    btnEngineToggle.disabled = false;
    if (!running) {
      setState("", "Stopped");
    }
  });

  await listen("engine-stopped", (event) => {
    setEngineRunning(false);
    btnEngineToggle.disabled = false;
    const error = event.payload?.error;
    if (error) {
      setState("", "Engine stopped: " + error);
    } else {
      setState("", "Stopped");
    }
  });

  await listen("error", (event) => {
    console.error("Backend error:", event.payload);
  });

  await listen("config-updated", (event) => {
    const payload = event.payload || {};
    if (payload.character_display_name) {
      displayNames.assistant = payload.character_display_name;
    }
    if (payload.user_name) {
      displayNames.user = payload.user_name;
    }
  });
}

async function loadDisplayNames() {
  try {
    const config = await invoke("get_config");
    if (config.user_name) displayNames.user = config.user_name;
    if (config.character_display_name)
      displayNames.assistant = config.character_display_name;
  } catch (e) {
    console.error("Failed to load display names:", e);
  }
}

// --- API Config ---

async function loadApiConfig() {
  try {
    const config = await invoke("get_config");
    cfgLlmEndpoint.value = config.llm_endpoint;
    cfgTtsEndpoint.value = config.tts_endpoint;
    cfgWebsearchEnabled.checked = config.web_search_enabled;
    cfgWebsearchKey.value = config.web_search_api_key;
    cfgCalendarEnabled.checked = config.calendar_enabled;
    cfgCalendarId.value = config.calendar_client_id;
    cfgCalendarSecret.value = config.calendar_client_secret;
    cfgSpotifyId.value = config.spotify_client_id;
    cfgRecipeEnabled.checked = config.recipe_enabled;
    cfgRecipeAppId.value = config.recipe_app_id;
  } catch (e) {
    console.error("Failed to load API config:", e);
  }
}

const btnSaveApiConfig = document.getElementById("btn-save-api-config");
const apiSaveStatus = document.getElementById("api-save-status");

btnSaveApiConfig.addEventListener("click", async () => {
  btnSaveApiConfig.disabled = true;
  apiSaveStatus.textContent = "Saving...";
  apiSaveStatus.className = "save-status";
  try {
    await invoke("save_api_config", {
      payload: {
        llm_endpoint: cfgLlmEndpoint.value.trim(),
        tts_endpoint: cfgTtsEndpoint.value.trim(),
        web_search_enabled: cfgWebsearchEnabled.checked,
        web_search_api_key: cfgWebsearchKey.value,
        calendar_enabled: cfgCalendarEnabled.checked,
        calendar_client_id: cfgCalendarId.value,
        calendar_client_secret: cfgCalendarSecret.value,
        spotify_client_id: cfgSpotifyId.value,
        recipe_enabled: cfgRecipeEnabled.checked,
        recipe_app_id: cfgRecipeAppId.value,
      },
    });
    apiSaveStatus.textContent = "Saved";
    apiSaveStatus.className = "save-status ok";
  } catch (e) {
    console.error("Save failed:", e);
    apiSaveStatus.textContent = "Failed: " + e;
    apiSaveStatus.className = "save-status err";
  } finally {
    btnSaveApiConfig.disabled = false;
    setTimeout(() => {
      if (apiSaveStatus.classList.contains("ok")) {
        apiSaveStatus.textContent = "";
      }
    }, 2000);
  }
});

// --- Engine control ---

let engineRunning = false;

function setEngineRunning(running) {
  engineRunning = running;
  if (running) {
    btnEngineToggle.className = "engine-btn stop";
    btnEngineToggle.title = "Stop Engine";
    engineBtnIconStart.classList.add("hidden");
    engineBtnIconStop.classList.remove("hidden");
    engineBtnLabel.textContent = "Stop";
    textInput.disabled = false;
    btnSend.disabled = false;
  } else {
    btnEngineToggle.className = "engine-btn start";
    btnEngineToggle.title = "Start Engine";
    engineBtnIconStart.classList.remove("hidden");
    engineBtnIconStop.classList.add("hidden");
    engineBtnLabel.textContent = "Start";
    textInput.disabled = true;
    btnSend.disabled = true;
  }
}

btnEngineToggle.addEventListener("click", async () => {
  if (engineRunning) {
    // No explicit stop command yet; inform user
    addMessage("assistant", "Please restart the application to stop the engine.");
    return;
  }
  btnEngineToggle.disabled = true;
  setState("", "Starting engine...");
  try {
    await invoke("start_engine");
  } catch (e) {
    setState("", "Failed to start: " + e);
    btnEngineToggle.disabled = false;
  }
});

// --- Init ---

async function init() {
  setState("", "Stopped");
  setEngineRunning(false);
  await setupEventListeners();
  await loadDisplayNames();

  // Sync current engine state from backend (in case of hot reload)
  try {
    await invoke("start_core");
  } catch (e) {
    console.error("Failed to sync state:", e);
  }
}

init();
