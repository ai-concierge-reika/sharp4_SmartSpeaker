use anyhow::Result;
use log::{debug, info};
use rustpotter::{Rustpotter, RustpotterConfig, SampleFormat};
#[cfg(not(feature = "gui"))]
use std::io::{self, Write};

use crate::audio::AudioCapture;
use crate::config::WakewordConfig;

/// Wakeword detection result
pub struct WakewordResult {
    /// Detected wakeword name
    pub keyword: String,
    /// Detection score (0.0 to 1.0)
    pub score: f32,
}

/// Number of frames to skip at startup (false detection prevention)
/// Mic already has 2s warmup, so this is only for Rustpotter internal state stabilization
/// 30 frames x ~30ms/frame = ~1 second
const WARMUP_FRAMES: u64 = 30;

// === Volume normalization settings ===
/// Target peak after normalization (~85% of i16 range)
const NORMALIZE_TARGET_PEAK: i16 = 28000;
/// Minimum peak value for normalization (below this is considered silence)
const NORMALIZE_MIN_PEAK: i16 = 100;

// === VAD settings ===
/// VAD RMS threshold (i16 scale, above this is considered speech)
const VAD_THRESHOLD_I16: f32 = 300.0;
/// Gain factor when VAD detects silence (not completely zero)
const VAD_SILENCE_GAIN: f32 = 0.1;

/// Rustpotter-based wakeword detector
pub struct WakewordDetector {
    rustpotter: Rustpotter,
    samples_per_frame: usize,
    /// Frame counter for warmup (shared across timeout calls)
    #[allow(dead_code)]
    frame_count: u64,
    /// Path to the wakeword model file (kept for runtime reinitialization)
    wakeword_path: String,
}

impl WakewordDetector {
    /// Build a Rustpotter instance with the given detection parameters.
    /// Separated from `new` so it can be called for runtime parameter updates.
    fn build_rustpotter(
        wakeword_path: &str,
        threshold: f32,
        avg_threshold: f32,
        min_scores: usize,
    ) -> Result<(Rustpotter, usize)> {
        let mut rustpotter_config = RustpotterConfig::default();
        rustpotter_config.fmt.sample_format = SampleFormat::I16;
        rustpotter_config.fmt.sample_rate = 16000;
        rustpotter_config.fmt.channels = 1;
        rustpotter_config.detector.threshold = threshold;
        rustpotter_config.detector.avg_threshold = avg_threshold;
        rustpotter_config.detector.min_scores = min_scores;

        let mut rustpotter = Rustpotter::new(&rustpotter_config)
            .map_err(|e| anyhow::anyhow!("Failed to initialize Rustpotter: {}", e))?;

        let wakeword_key = std::path::Path::new(wakeword_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("wakeword");
        rustpotter
            .add_wakeword_from_file(wakeword_key, wakeword_path)
            .map_err(|e| anyhow::anyhow!("Failed to load wakeword file: {} - {}", wakeword_path, e))?;

        let samples_per_frame = rustpotter.get_samples_per_frame();
        Ok((rustpotter, samples_per_frame))
    }

    /// Create a WakewordDetector from configuration
    pub fn new(config: &WakewordConfig) -> Result<Self> {
        // Check if model file exists
        let wakeword_path = std::path::Path::new(&config.wakeword_path);
        if !wakeword_path.exists() {
            // Try relative path from current directory
            let cwd = std::env::current_dir().unwrap_or_default();
            let full_path = cwd.join(&config.wakeword_path);
            if !full_path.exists() {
                return Err(anyhow::anyhow!(
                    "Wakeword file not found: {} (cwd: {})",
                    config.wakeword_path,
                    cwd.display()
                ));
            }
            info!(
                "Wakeword file resolved: {} -> {}",
                config.wakeword_path,
                full_path.display()
            );
        }

        info!(
            "Rustpotter config: threshold={}, avg_threshold={}, min_scores={}",
            config.threshold, config.avg_threshold, config.min_scores
        );

        let (rustpotter, samples_per_frame) = Self::build_rustpotter(
            &config.wakeword_path,
            config.threshold,
            config.avg_threshold,
            config.min_scores,
        )?;

        let wakeword_key = std::path::Path::new(&config.wakeword_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("wakeword");

        info!(
            "Wakeword detector initialized: keyword=\"{}\", samples_per_frame={}, frame_duration={:.1}ms",
            wakeword_key,
            samples_per_frame,
            samples_per_frame as f32 / 16.0
        );

        Ok(Self {
            rustpotter,
            samples_per_frame,
            frame_count: 0,
            wakeword_path: config.wakeword_path.clone(),
        })
    }

    /// Update detection parameters at runtime without restarting the application.
    /// Reinitializes the underlying Rustpotter instance with new thresholds.
    pub fn update_params(
        &mut self,
        threshold: f32,
        avg_threshold: f32,
        min_scores: usize,
    ) -> Result<()> {
        let (rustpotter, samples_per_frame) =
            Self::build_rustpotter(&self.wakeword_path, threshold, avg_threshold, min_scores)?;
        self.rustpotter = rustpotter;
        self.samples_per_frame = samples_per_frame;
        self.frame_count = 0; // Reset warmup to stabilize the new instance
        info!(
            "Wakeword params updated: threshold={}, avg_threshold={}, min_scores={}",
            threshold, avg_threshold, min_scores
        );
        Ok(())
    }

    /// Wait until a wakeword is detected
    #[cfg(not(feature = "gui"))]
    pub fn wait_for_wakeword(&mut self, capture: &AudioCapture) -> Result<WakewordResult> {
        println!();
        println!("========================================");
        println!("  Waiting for wakeword...");
        println!("========================================");
        println!();

        // Reset stream read position (for continuous frame reading)
        capture.reset_stream_position();
        debug!("Stream read position reset");

        let mut frame_count = 0u64;
        let mut max_rms_seen: f32 = 0.0;
        let mut max_score_seen: f32 = 0.0;

        loop {
            frame_count += 1;

            // Get audio for one frame (continuous, no overlap)
            let raw_samples = capture.record_samples(self.samples_per_frame)?;

            // Preprocessing pipeline (normalization + VAD)
            let samples = Self::preprocess_samples(&raw_samples);

            // Debug: audio level and sample count (after preprocessing)
            let rms: f32 = if !samples.is_empty() {
                let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
                ((sum / samples.len() as f64).sqrt() / i16::MAX as f64) as f32
            } else {
                0.0
            };

            // Skip detection during warmup period
            if frame_count <= WARMUP_FRAMES {
                if frame_count == 1 || frame_count.is_multiple_of(10) {
                    print!(
                        "\r  [Warming up] frames:{}/{}    ",
                        frame_count, WARMUP_FRAMES
                    );
                }
                let _ = io::stdout().flush();

                // Update Rustpotter internal state but ignore detection results
                let _ = self.rustpotter.process_samples(samples);
                continue;
            }

            // Display message on first frame after warmup completes
            if frame_count == WARMUP_FRAMES + 1 {
                println!();
                println!("  [Ready] Say the wakeword!");
            }

            // Sample statistics (for debugging)
            let sample_max = samples.iter().max().copied().unwrap_or(0);
            let sample_min = samples.iter().min().copied().unwrap_or(0);

            // Run detection with Rustpotter
            let detection = self.rustpotter.process_samples(samples.clone());

            // Get partial detection score (check score even below threshold)
            let partial = self.rustpotter.get_partial_detection();
            let partial_score = partial.as_ref().map(|p| p.score).unwrap_or(0.0);

            // Track maximums (for diagnostics)
            if rms > max_rms_seen {
                max_rms_seen = rms;
            }
            if partial_score > max_score_seen {
                max_score_seen = partial_score;
            }

            // Per-frame output (showing partial score and max values)
            print!(
                "\r  [Listening] rms:{:.4} (max:{:.4}) score:{:.3} (max:{:.3}) amp:[{},{}]    ",
                rms, max_rms_seen, partial_score, max_score_seen, sample_min, sample_max
            );
            let _ = io::stdout().flush();

            if let Some(detection) = detection {
                let keyword = detection.name.clone();
                let score = detection.score;

                println!();
                println!("  >>> WAKEWORD DETECTED! <<<");
                info!(
                    "Wakeword detected (Rustpotter): keyword=\"{}\", score={:.3}",
                    keyword, score
                );
                println!("  Keyword: \"{}\"", keyword);
                println!("  Score: {:.3}", score);
                println!();

                return Ok(WakewordResult { keyword, score });
            }

            debug!("No detection (continuing)");
        }
    }

    /// Reset warmup counter. Call this once when starting a new listening session
    /// (e.g. after wakeword processing completes and before resuming detection).
    #[allow(dead_code)]
    pub fn reset_warmup(&mut self) {
        self.frame_count = 0;
        debug!("Wakeword warmup reset");
    }

    /// Wait for wakeword with a timeout.
    /// Returns Ok(Some(result)) if detected, Ok(None) if timed out.
    ///
    /// Unlike `wait_for_wakeword`, this does NOT reset the stream position.
    /// The caller must call `capture.reset_stream_position()` and
    /// `reset_warmup()` once at the start of each listening session.
    #[allow(dead_code)]
    pub fn wait_for_wakeword_timeout(
        &mut self,
        capture: &AudioCapture,
        timeout: std::time::Duration,
    ) -> Result<Option<WakewordResult>> {
        let deadline = std::time::Instant::now() + timeout;

        loop {
            if std::time::Instant::now() >= deadline {
                return Ok(None);
            }

            let raw_samples = capture.record_samples(self.samples_per_frame)?;
            let samples = Self::preprocess_samples(&raw_samples);

            self.frame_count += 1;

            // Skip detection during warmup (stabilize Rustpotter internal state)
            if self.frame_count <= WARMUP_FRAMES {
                let _ = self.rustpotter.process_samples(samples);
                continue;
            }

            let detection = self.rustpotter.process_samples(samples);

            if let Some(detection) = detection {
                return Ok(Some(WakewordResult {
                    keyword: detection.name.clone(),
                    score: detection.score,
                }));
            }
        }
    }

    /// Volume normalization (for i16 samples)
    ///
    /// Normalizes peak amplitude to target value (28000).
    /// This is important preprocessing as rustpotter is sensitive to insufficient input amplitude.
    fn normalize_samples(samples: &[i16]) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }

        // Detect peak amplitude
        let max_amplitude = samples.iter().map(|&s| s.abs()).max().unwrap_or(0);

        // Skip normalization if near silence
        if max_amplitude < NORMALIZE_MIN_PEAK {
            return samples.to_vec();
        }

        // Calculate gain (target peak / current peak)
        let gain = NORMALIZE_TARGET_PEAK as f32 / max_amplitude as f32;

        // Skip if gain <= 1.0 (volume is already sufficient)
        if gain <= 1.0 {
            return samples.to_vec();
        }

        debug!(
            "Wakeword normalization: peak={} -> {} (gain={:.2}x)",
            max_amplitude, NORMALIZE_TARGET_PEAK, gain
        );

        // Apply normalization (with clipping prevention)
        samples
            .iter()
            .map(|&s| {
                let amplified = (s as f32 * gain) as i32;
                amplified.clamp(i16::MIN as i32, i16::MAX as i32) as i16
            })
            .collect()
    }

    /// Simple VAD (Voice Activity Detection)
    ///
    /// Detects silence frames and reduces gain to minimize false detections.
    /// Uses low gain instead of zero to maintain continuous frame supply.
    fn apply_vad(samples: &[i16]) -> Vec<i16> {
        if samples.is_empty() {
            return Vec::new();
        }

        // Calculate RMS (i16 scale)
        let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        let rms = (sum / samples.len() as f64).sqrt() as f32;

        // Silence detection
        if rms < VAD_THRESHOLD_I16 {
            // Apply low gain during silence (not zero, to maintain continuous frame supply)
            return samples
                .iter()
                .map(|&s| (s as f32 * VAD_SILENCE_GAIN) as i16)
                .collect();
        }

        samples.to_vec()
    }

    /// Preprocessing pipeline (VAD first, then normalization)
    ///
    /// VAD must run on raw samples before normalization.
    /// If normalization runs first, ambient noise gets amplified to speech-like levels,
    /// causing the subsequent VAD to pass it through and flood the wakeword detector.
    fn preprocess_samples(samples: &[i16]) -> Vec<i16> {
        // 1. VAD on raw samples (suppress silence/ambient noise before amplification)
        let after_vad = Self::apply_vad(samples);
        // 2. Volume normalization (only amplifies genuine speech frames)
        Self::normalize_samples(&after_vad)
    }
}
