use anyhow::Result;
use log::{debug, info};
use thiserror::Error;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::config::SttConfig;

/// Target peak value for volume normalization (0.8-0.95 recommended)
const NORMALIZATION_TARGET: f32 = 0.9;
/// Minimum peak value for normalization (below this is considered silence)
const MIN_PEAK_FOR_NORMALIZATION: f32 = 0.001;

// === VAD (Voice Activity Detection) settings ===
/// VAD frame size (20ms @ 16kHz = 320 samples)
const VAD_FRAME_SIZE: usize = 320;
/// RMS threshold for speech detection (above this is considered speech)
const VAD_SPEECH_THRESHOLD: f32 = 0.01;
/// Margin frames to add before/after speech segments
const VAD_MARGIN_FRAMES: usize = 5;
/// Maximum gap frames to merge between speech segments
const VAD_MAX_GAP_FRAMES: usize = 10;

/// Errors related to STT processing
#[derive(Debug, Error)]
pub enum SttError {
    #[error("Failed to load Whisper model: {0}")]
    ModelLoadError(String),

    #[error("Speech recognition failed: {0}")]
    TranscriptionError(String),
}

/// Speech recognition engine using Whisper
pub struct WhisperStt {
    ctx: WhisperContext,
    language: String,
}

impl WhisperStt {
    /// Create a WhisperStt instance from configuration
    ///
    /// # Arguments
    /// * `config` - STT configuration
    ///
    /// # Returns
    /// Initialized WhisperStt instance
    pub fn new(config: &SttConfig) -> Result<Self> {
        info!("Loading Whisper model: {}", config.model_path);
        info!(
            "GPU: {}, Flash Attention: {}",
            config.use_gpu, config.flash_attn
        );

        let mut params = WhisperContextParameters::default();
        params.use_gpu(config.use_gpu);
        params.flash_attn(config.flash_attn);

        let ctx = WhisperContext::new_with_params(&config.model_path, params)
            .map_err(|e| SttError::ModelLoadError(format!("{}: {}", config.model_path, e)))?;

        info!("Whisper model loaded successfully");

        Ok(Self {
            ctx,
            language: config.language.clone(),
        })
    }

    /// Convert audio data to text
    ///
    /// # Arguments
    /// * `audio` - Audio data (f32, 16kHz, mono, range -1.0 to 1.0)
    ///
    /// # Returns
    /// Recognized text
    pub fn transcribe(&self, audio: &[f32]) -> Result<String> {
        debug!(
            "Starting speech recognition: {} samples ({:.2}s)",
            audio.len(),
            audio.len() as f32 / 16000.0
        );

        // Preprocessing 1: VAD (silence removal)
        let vad_audio = Self::apply_vad(audio);
        if vad_audio.is_empty() {
            debug!("VAD: No speech segments detected");
            return Ok(String::new());
        }

        // Preprocessing 2: Volume normalization (most important for accuracy)
        let normalized_audio = Self::normalize_audio(&vad_audio);

        // Use BeamSearch (better accuracy, slightly slower)
        let mut params = FullParams::new(SamplingStrategy::BeamSearch {
            beam_size: 5,
            patience: 1.0,
        });
        params.set_language(Some(&self.language));
        // temperature = 0 to eliminate randomness and stabilize output
        params.set_temperature(0.0);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| SttError::TranscriptionError(format!("Failed to create state: {}", e)))?;

        state.full(params, &normalized_audio).map_err(|e| {
            SttError::TranscriptionError(format!("Recognition processing failed: {}", e))
        })?;

        let num_segments = state.full_n_segments();

        let mut result = String::new();
        for i in 0..num_segments {
            if let Some(segment) = state.get_segment(i) {
                // Skip segments with high no-speech probability (hallucination prevention)
                let no_speech_prob = segment.no_speech_probability();
                if no_speech_prob > 0.6 {
                    debug!("Segment {}: Skipping due to high no-speech probability (no_speech_prob={:.2})", i, no_speech_prob);
                    continue;
                }

                if let Ok(text) = segment.to_str_lossy() {
                    debug!(
                        "Segment {}: \"{}\" (no_speech_prob={:.2})",
                        i, text, no_speech_prob
                    );
                    result.push_str(&text);
                }
            }
        }

        let result = result.trim().to_string();
        debug!("Speech recognition complete: \"{}\"", result);

        Ok(result)
    }

    /// Volume normalization for audio data
    ///
    /// Normalizes peak amplitude to 0.9 to improve recognition accuracy.
    /// This is the most critical preprocessing step as Whisper is very sensitive to insufficient input amplitude.
    fn normalize_audio(audio: &[f32]) -> Vec<f32> {
        if audio.is_empty() {
            return Vec::new();
        }

        // Detect peak amplitude
        let max_amplitude = audio.iter().fold(0.0_f32, |a, &b| a.max(b.abs()));

        // Skip normalization if near silence
        if max_amplitude < MIN_PEAK_FOR_NORMALIZATION {
            debug!(
                "Skipping normalization due to low volume (peak={:.6})",
                max_amplitude
            );
            return audio.to_vec();
        }

        // Calculate gain
        let gain = NORMALIZATION_TARGET / max_amplitude;

        // Skip if gain <= 1.0 (volume is already sufficient)
        if gain <= 1.0 {
            debug!(
                "Normalization not needed, volume sufficient (peak={:.3}, gain={:.2})",
                max_amplitude, gain
            );
            return audio.to_vec();
        }

        debug!(
            "Volume normalization: peak={:.3} -> {:.3} (gain={:.2}x)",
            max_amplitude, NORMALIZATION_TARGET, gain
        );

        // Apply normalization (with clipping prevention)
        audio.iter().map(|&s| (s * gain).clamp(-1.0, 1.0)).collect()
    }

    /// Silence removal using VAD (Voice Activity Detection)
    ///
    /// Extracts only speech segments to prevent Whisper misrecognition.
    /// Uses a simple energy-based VAD approach.
    fn apply_vad(audio: &[f32]) -> Vec<f32> {
        if audio.is_empty() {
            return Vec::new();
        }

        let num_frames = audio.len() / VAD_FRAME_SIZE;
        if num_frames == 0 {
            // Not enough frames, return as-is
            return audio.to_vec();
        }

        // Calculate RMS for each frame and detect speech frames
        let mut is_speech: Vec<bool> = Vec::with_capacity(num_frames);
        for i in 0..num_frames {
            let start = i * VAD_FRAME_SIZE;
            let end = start + VAD_FRAME_SIZE;
            let frame = &audio[start..end];

            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / VAD_FRAME_SIZE as f32).sqrt();
            is_speech.push(rms >= VAD_SPEECH_THRESHOLD);
        }

        // Add margin before/after speech segments
        let mut expanded_speech = is_speech.clone();
        for (i, &speech) in is_speech.iter().enumerate().take(num_frames) {
            if speech {
                // Forward margin
                let margin_start = i.saturating_sub(VAD_MARGIN_FRAMES);
                expanded_speech[margin_start..i].fill(true);
                // Backward margin
                let margin_end = (i + VAD_MARGIN_FRAMES + 1).min(num_frames);
                expanded_speech[(i + 1)..margin_end].fill(true);
            }
        }

        // Merge small gaps
        let mut merged_speech = expanded_speech.clone();
        let mut gap_start: Option<usize> = None;
        for i in 0..num_frames {
            if expanded_speech[i] {
                if let Some(start) = gap_start {
                    let gap_len = i - start;
                    if gap_len <= VAD_MAX_GAP_FRAMES {
                        // Fill short gaps
                        merged_speech[start..i].fill(true);
                    }
                }
                gap_start = None;
            } else if gap_start.is_none() && i > 0 && expanded_speech[i - 1] {
                gap_start = Some(i);
            }
        }

        // Extract speech segments
        let mut result = Vec::new();
        let mut in_speech = false;
        let mut speech_start = 0;

        for (i, &val) in merged_speech.iter().enumerate().take(num_frames) {
            if val && !in_speech {
                in_speech = true;
                speech_start = i * VAD_FRAME_SIZE;
            } else if !val && in_speech {
                in_speech = false;
                let speech_end = i * VAD_FRAME_SIZE;
                result.extend_from_slice(&audio[speech_start..speech_end]);
            }
        }

        // If speech continues to the last frame
        if in_speech {
            let speech_end = num_frames * VAD_FRAME_SIZE;
            result.extend_from_slice(&audio[speech_start..speech_end]);
        }

        // Remaining samples (parts that didn't fit into frames)
        let remaining_start = num_frames * VAD_FRAME_SIZE;
        if remaining_start < audio.len() && in_speech {
            result.extend_from_slice(&audio[remaining_start..]);
        }

        let original_duration = audio.len() as f32 / 16000.0;
        let result_duration = result.len() as f32 / 16000.0;
        let speech_frames = merged_speech.iter().filter(|&&x| x).count();

        debug!(
            "VAD: {:.2}s -> {:.2}s (speech frames: {}/{})",
            original_duration, result_duration, speech_frames, num_frames
        );

        result
    }
}
