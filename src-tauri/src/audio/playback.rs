use anyhow::Result;
use log::info;
use rodio::{OutputStream, OutputStreamHandle, Sink};
use thiserror::Error;

/// Audio playback errors
#[derive(Debug, Error)]
pub enum PlaybackError {
    #[error("Failed to initialize output device: {0}")]
    DeviceError(String),

    #[error("Playback error: {0}")]
    PlayError(String),
}

/// Manages audio playback to speaker
pub struct AudioPlayback {
    _stream: OutputStream,
    handle: OutputStreamHandle,
}

impl AudioPlayback {
    /// Initialize AudioPlayback with the default output device
    pub fn new() -> Result<Self> {
        let (stream, handle) =
            OutputStream::try_default().map_err(|e| PlaybackError::DeviceError(e.to_string()))?;

        info!("Audio playback device initialized");

        Ok(Self {
            _stream: stream,
            handle,
        })
    }

    /// Create an empty Sink (for streaming pipeline).
    /// Append WAV segments sequentially for queued playback.
    pub fn create_sink(&self) -> Result<Sink> {
        let sink =
            Sink::try_new(&self.handle).map_err(|e| PlaybackError::PlayError(e.to_string()))?;
        Ok(sink)
    }

    /// Get reference to OutputStreamHandle (for creating shared Sinks in music player, etc.)
    #[allow(dead_code)]
    pub fn stream_handle(&self) -> &OutputStreamHandle {
        &self.handle
    }
}
