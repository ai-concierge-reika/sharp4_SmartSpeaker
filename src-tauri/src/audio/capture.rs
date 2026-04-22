use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleRate, Stream, StreamConfig};
use log::{debug, info, warn};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use thiserror::Error;

use super::ring_buffer::AudioCaptureInner;
use super::vad::RecordingState;

/// Lookback samples after wakeword detection (0.5s @ 48kHz)
const LOOKBACK_SAMPLES: usize = 24000;

/// Audio capture errors
#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("No input device found")]
    NoInputDevice,

    #[error("Failed to get device config: {0}")]
    ConfigError(String),

    #[error("Failed to create stream: {0}")]
    StreamError(String),
}

/// Manages audio capture from microphone (persistent stream)
pub struct AudioCapture {
    #[allow(dead_code)]
    device: Device,
    #[allow(dead_code)]
    config: StreamConfig,
    sample_rate: u32,
    target_sample_rate: u32,
    _stream: Stream,
    inner: Arc<Mutex<AudioCaptureInner>>,
    recording_state: Arc<Mutex<RecordingState>>,
    recording_active: Arc<AtomicBool>,
    resample_ratio: f64,
    #[allow(dead_code)]
    input_gain: f32,
    // Silence detection settings
    smoothing_alpha: f32,
    relative_threshold_multiplier: f32,
    calibration_duration: f32,
    debounce_frames: usize,
}

impl AudioCapture {
    /// Initialize AudioCapture with the default input device.
    /// The stream starts immediately and runs persistently.
    pub fn new(
        target_sample_rate: u32,
        input_gain: f32,
        smoothing_alpha: f32,
        relative_threshold_multiplier: f32,
        calibration_duration: f32,
        debounce_frames: usize,
    ) -> Result<Self> {
        let host = cpal::default_host();

        let device = host
            .default_input_device()
            .ok_or(CaptureError::NoInputDevice)?;

        let device_name = device.name().unwrap_or_else(|_| "unknown".to_string());
        info!("Input device: {}", device_name);

        let supported_configs = device
            .supported_input_configs()
            .map_err(|e| CaptureError::ConfigError(e.to_string()))?;

        let mut best_config = None;
        for config in supported_configs {
            if config.channels() == 1
                && config.min_sample_rate().0 <= target_sample_rate
                && config.max_sample_rate().0 >= target_sample_rate
            {
                best_config = Some(config.with_sample_rate(SampleRate(target_sample_rate)));
                break;
            }
        }

        let supported_config = match best_config {
            Some(config) => config,
            None => {
                let default_config = device
                    .default_input_config()
                    .map_err(|e| CaptureError::ConfigError(format!(
                        "No config found for target sample rate {}Hz, and failed to get default config: {}",
                        target_sample_rate, e
                    )))?;
                warn!(
                    "No config found for target sample rate {}Hz. Using default: {}Hz, {}ch (will resample)",
                    target_sample_rate,
                    default_config.sample_rate().0,
                    default_config.channels()
                );
                default_config
            }
        };

        let sample_rate = supported_config.sample_rate().0;
        let config: StreamConfig = supported_config.into();
        let channels = config.channels as usize;

        info!(
            "Audio capture config: {}Hz, {}ch, gain={:.1}x (persistent stream)",
            sample_rate, config.channels, input_gain
        );

        let resample_ratio = sample_rate as f64 / target_sample_rate as f64;

        // Initialize shared state
        let inner = Arc::new(Mutex::new(AudioCaptureInner::new()));
        let recording_state = Arc::new(Mutex::new(RecordingState::new()));
        let recording_active = Arc::new(AtomicBool::new(false));

        // Clones for callback
        let inner_clone = Arc::clone(&inner);
        let recording_state_clone = Arc::clone(&recording_state);
        let recording_active_clone = Arc::clone(&recording_active);
        let gain = input_gain;

        let err_flag = Arc::new(Mutex::new(None::<String>));
        let err_flag_clone = Arc::clone(&err_flag);

        // Create persistent stream
        let stream = device
            .build_input_stream(
                &config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    // Convert multi-channel to mono and apply gain
                    let mono_samples: Vec<f32> = data
                        .chunks(channels)
                        .map(|chunk| {
                            let sample = chunk.iter().sum::<f32>() / channels as f32;
                            // Apply gain with clipping prevention
                            (sample * gain).clamp(-1.0, 1.0)
                        })
                        .collect();

                    // Write to ring buffer
                    {
                        let mut inner = inner_clone.lock().unwrap();
                        inner.write_samples(&mono_samples);
                    }

                    // Also add to recording buffer if recording
                    if recording_active_clone.load(Ordering::Relaxed) {
                        let mut state = recording_state_clone.lock().unwrap();
                        state.add_samples(&mono_samples);
                    }
                },
                move |err| {
                    let mut error = err_flag_clone.lock().unwrap();
                    *error = Some(err.to_string());
                },
                None,
            )
            .map_err(|e| CaptureError::StreamError(e.to_string()))?;

        // Start stream
        stream
            .play()
            .map_err(|e| CaptureError::StreamError(e.to_string()))?;

        info!("Persistent audio stream started");

        let capture = Self {
            device,
            config,
            sample_rate,
            target_sample_rate,
            _stream: stream,
            inner,
            recording_state,
            recording_active,
            resample_ratio,
            input_gain,
            smoothing_alpha,
            relative_threshold_multiplier,
            calibration_duration,
            debounce_frames,
        };

        // Wait for buffer to accumulate (2s mic warmup)
        let warmup_samples = (sample_rate as f64 * 2.0) as u64;
        let start = std::time::Instant::now();
        loop {
            let written = {
                let inner_guard = capture.inner.lock().unwrap();
                inner_guard.total_written
            };
            if written >= warmup_samples {
                info!("Mic warmup complete: {} samples accumulated", written);
                break;
            }
            if start.elapsed().as_secs() > 5 {
                warn!("Mic warmup timeout: only {} samples accumulated", written);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        // Clear buffer after warmup to avoid false detection from startup noise/pops
        {
            let mut inner_guard = capture.inner.lock().unwrap();
            inner_guard.clear();
        }
        info!("Audio buffer cleared (clean start)");

        // Re-accumulate minimum data needed for detection after clear
        let min_samples_needed = (sample_rate as f64 * 0.5) as u64;
        let start = std::time::Instant::now();
        loop {
            let written = {
                let inner_guard = capture.inner.lock().unwrap();
                inner_guard.total_written
            };
            if written >= min_samples_needed {
                info!("Audio buffer ready: {} samples accumulated", written);
                break;
            }
            if start.elapsed().as_secs() > 3 {
                warn!("Audio buffer preparation timeout");
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        Ok(capture)
    }

    /// Record specified number of samples and return as i16 (for streaming).
    /// Used for wakeword detection - returns contiguous frames (no overlap).
    pub fn record_samples(&self, num_samples: usize) -> Result<Vec<i16>> {
        // Calculate sample count at device rate
        let device_samples = (num_samples as f64 * self.resample_ratio).ceil() as usize;
        let start = std::time::Instant::now();

        // Wait until required samples are accumulated
        loop {
            let unread = {
                let inner = self.inner.lock().unwrap();
                inner.unread_samples()
            };

            if unread >= device_samples {
                break;
            }

            if start.elapsed().as_secs() > 2 {
                debug!(
                    "record_samples timeout: unread={} required={}",
                    unread, device_samples
                );
                // On timeout, proceed with available samples
                break;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Streaming read (contiguous, no overlap)
        let samples = {
            let mut inner = self.inner.lock().unwrap();
            inner.read_stream(device_samples)
        };

        if samples.is_empty() {
            debug!("record_samples: no samples available");
            return Ok(vec![0i16; num_samples]);
        }

        // Resample
        let resampled = if self.sample_rate != self.target_sample_rate {
            resample(&samples, self.sample_rate, self.target_sample_rate)
        } else {
            samples
        };

        // Convert f32 [-1.0, 1.0] to i16
        let mut i16_samples: Vec<i16> = resampled
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
            .collect();

        // Pad/truncate to exact num_samples
        i16_samples.resize(num_samples, 0);

        Ok(i16_samples)
    }

    /// Reset stream read position (sync to current write position)
    pub fn reset_stream_position(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.reset_stream_position();
    }

    /// Start recording (with lookback)
    fn start_recording(
        &self,
        max_duration_secs: f32,
        silence_threshold: f32,
        silence_duration_secs: f32,
    ) {
        let max_samples = (max_duration_secs * self.sample_rate as f32) as usize;
        let silence_samples = (silence_duration_secs * self.sample_rate as f32) as usize;

        // Get lookback samples from ring buffer
        let lookback = {
            let inner = self.inner.lock().unwrap();
            let lookback_device_samples = LOOKBACK_SAMPLES.min(inner.total_written as usize);
            inner.read_latest(lookback_device_samples)
        };

        // Initialize recording state
        {
            let mut state = self.recording_state.lock().unwrap();
            state.start(
                lookback,
                max_samples,
                silence_samples,
                silence_threshold,
                self.sample_rate,
                self.smoothing_alpha,
                self.relative_threshold_multiplier,
                self.calibration_duration,
                self.debounce_frames,
            );
        }

        // Set recording flag
        self.recording_active.store(true, Ordering::Relaxed);
    }

    /// Check if recording is complete
    fn is_recording_complete(&self) -> bool {
        let state = self.recording_state.lock().unwrap();
        state.should_stop()
    }

    /// Get current audio level
    fn get_current_level(&self) -> (f32, bool) {
        let state = self.recording_state.lock().unwrap();
        (state.current_level, state.speech_detected)
    }

    /// Stop recording and return results
    fn stop_recording(&self) -> Vec<f32> {
        self.recording_active.store(false, Ordering::Relaxed);

        let recorded = {
            let mut state = self.recording_state.lock().unwrap();
            state.stop()
        };

        // Resample if needed
        if self.sample_rate != self.target_sample_rate {
            resample(&recorded, self.sample_rate, self.target_sample_rate)
        } else {
            recorded
        }
    }

    /// Record with auto-stop on silence detection (verbose mode for command input)
    pub fn record_with_feedback(
        &self,
        max_duration_secs: f32,
        silence_threshold: f32,
        silence_duration_secs: f32,
    ) -> Result<Vec<f32>> {
        self.record_internal(
            max_duration_secs,
            silence_threshold,
            silence_duration_secs,
            false,
        )
    }

    fn record_internal(
        &self,
        max_duration_secs: f32,
        silence_threshold: f32,
        silence_duration_secs: f32,
        quiet: bool,
    ) -> Result<Vec<f32>> {
        // Start recording
        self.start_recording(max_duration_secs, silence_threshold, silence_duration_secs);

        if !quiet {
            println!();
            println!(
                ">>> Recording... (max {}s, silence {}s to stop)",
                max_duration_secs, silence_duration_secs
            );
            println!(">>> Speak now!");
            println!();
        }

        let mut last_print = std::time::Instant::now();

        // Wait for recording to complete
        while !self.is_recording_complete() {
            std::thread::sleep(std::time::Duration::from_millis(50));

            if !quiet && last_print.elapsed().as_millis() >= 100 {
                let (level, speech_detected) = self.get_current_level();
                let bars = (level * 50.0).min(50.0) as usize;
                let meter: String = "#".repeat(bars) + &"-".repeat(50 - bars);
                let speech = if speech_detected {
                    "[SPEECH]"
                } else {
                    "[      ]"
                };
                print!("\r  {} |{}| {:.3}", speech, meter, level);
                let _ = io::stdout().flush();
                last_print = std::time::Instant::now();
            }
        }

        if !quiet {
            println!();
            println!();
        }

        // Stop recording and get results
        let recorded_samples = self.stop_recording();

        if !quiet {
            let duration = recorded_samples.len() as f32 / self.target_sample_rate as f32;
            info!(
                "Recording complete: {:.2}s ({} samples)",
                duration,
                recorded_samples.len()
            );
        }

        Ok(recorded_samples)
    }
}

fn resample(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate {
        return samples.to_vec();
    }

    let ratio = from_rate as f64 / to_rate as f64;
    let new_len = (samples.len() as f64 / ratio) as usize;
    let mut resampled = Vec::with_capacity(new_len);

    for i in 0..new_len {
        let src_idx = i as f64 * ratio;
        let idx_floor = src_idx.floor() as usize;
        let idx_ceil = (idx_floor + 1).min(samples.len() - 1);
        let frac = (src_idx - idx_floor as f64) as f32;

        let sample = samples[idx_floor] * (1.0 - frac) + samples[idx_ceil] * frac;
        resampled.push(sample);
    }

    resampled
}
