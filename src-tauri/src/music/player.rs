use std::collections::VecDeque;
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use anyhow::Result;
use log::{error, info, warn};
use rodio::{Decoder, OutputStream, Sink};

/// Commands for the music player
pub enum MusicCommand {
    /// Play local file (clear queue and play immediately)
    PlayLocal(PathBuf),
    /// Add local file to queue
    QueueLocal(PathBuf),
    /// Play Spotify URI (via Spotify Connect)
    PlaySpotify { uri: String, name: String },
    /// Pause playback
    Pause,
    /// Resume playback
    Resume,
    /// Stop (clear queue)
    Stop,
    /// Next track
    Next,
    /// Set volume (0.0-1.0)
    #[allow(dead_code)]
    SetVolume(f32),
    /// Adjust volume (+/-)
    AdjustVolume(f32),
    /// Temporarily lower volume (on wakeword detection)
    Duck(f32),
    /// Restore pre-duck volume
    Restore,
}

/// Track source type
pub enum TrackSource {
    Local(PathBuf),
    #[allow(dead_code)]
    Spotify {
        uri: String,
        name: String,
    },
}

/// Current player state
#[allow(dead_code)]
pub struct PlayerState {
    pub is_playing: bool,
    pub current_track: Option<String>,
    pub volume: f32,
}

/// Handle to the music player (for main thread control)
#[derive(Clone)]
pub struct MusicPlayerHandle {
    tx: Sender<MusicCommand>,
    playing: Arc<AtomicBool>,
}

impl MusicPlayerHandle {
    /// Spawn background music player and return handle
    pub fn spawn(default_volume: f32) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let playing = Arc::new(AtomicBool::new(false));
        let playing_clone = playing.clone();

        thread::Builder::new()
            .name("music-player".to_string())
            .spawn(move || {
                if let Err(e) = player_loop(rx, playing_clone, default_volume) {
                    error!("Music player thread exited with error: {}", e);
                }
            })?;

        info!("Music player thread started");
        Ok(Self { tx, playing })
    }

    /// Check if playing (fast AtomicBool check)
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    pub fn play_local(&self, path: PathBuf) {
        let _ = self.tx.send(MusicCommand::PlayLocal(path));
    }

    pub fn queue_local(&self, path: PathBuf) {
        let _ = self.tx.send(MusicCommand::QueueLocal(path));
    }

    pub fn play_spotify(&self, uri: String, name: String) {
        let _ = self.tx.send(MusicCommand::PlaySpotify { uri, name });
    }

    pub fn pause(&self) {
        let _ = self.tx.send(MusicCommand::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(MusicCommand::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(MusicCommand::Stop);
    }

    pub fn next(&self) {
        let _ = self.tx.send(MusicCommand::Next);
    }

    #[allow(dead_code)]
    pub fn set_volume(&self, vol: f32) {
        let _ = self.tx.send(MusicCommand::SetVolume(vol));
    }

    pub fn adjust_volume(&self, delta: f32) {
        let _ = self.tx.send(MusicCommand::AdjustVolume(delta));
    }

    pub fn duck(&self, level: f32) {
        let _ = self.tx.send(MusicCommand::Duck(level));
    }

    pub fn restore(&self) {
        let _ = self.tx.send(MusicCommand::Restore);
    }
}

/// Player thread main loop
fn player_loop(
    rx: Receiver<MusicCommand>,
    playing: Arc<AtomicBool>,
    default_volume: f32,
) -> Result<()> {
    // Create OutputStream inside thread (to avoid Send constraint)
    let (_stream, handle) = OutputStream::try_default()?;
    let sink = Sink::try_new(&handle)?;

    let mut volume = default_volume.clamp(0.0, 1.0);
    let mut pre_duck_volume = volume;
    let mut queue: VecDeque<TrackSource> = VecDeque::new();
    let mut current_track_name: Option<String> = None;

    sink.set_volume(volume);

    loop {
        // Play next from queue when sink is empty
        if sink.empty() && !queue.is_empty() {
            if let Some(track) = queue.pop_front() {
                play_track(&sink, &track, &playing, &mut current_track_name);
            }
        }

        // Clear playing flag when sink is empty
        if sink.empty() && playing.load(Ordering::Relaxed) {
            playing.store(false, Ordering::Relaxed);
            current_track_name = None;
            info!("Playback queue finished");
        }

        // Receive commands (short timeout polling)
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(cmd) => match cmd {
                MusicCommand::PlayLocal(path) => {
                    // clear() empties queue while keeping Sink reusable
                    sink.clear();
                    queue.clear();
                    let track = TrackSource::Local(path);
                    play_track(&sink, &track, &playing, &mut current_track_name);
                }
                MusicCommand::QueueLocal(path) => {
                    queue.push_back(TrackSource::Local(path));
                    info!("Queued (local): {} tracks remaining", queue.len());
                }
                MusicCommand::PlaySpotify { uri, name } => {
                    // Spotify Connect is externally controlled; only manage state here
                    sink.clear();
                    queue.clear();
                    current_track_name = Some(name.clone());
                    playing.store(true, Ordering::Relaxed);
                    info!("Spotify playback: {} ({})", name, uri);
                }
                MusicCommand::Pause => {
                    sink.pause();
                    info!("Paused");
                }
                MusicCommand::Resume => {
                    sink.play();
                    info!("Resumed");
                }
                MusicCommand::Stop => {
                    sink.clear();
                    queue.clear();
                    playing.store(false, Ordering::Relaxed);
                    current_track_name = None;
                    info!("Stopped");
                }
                MusicCommand::Next => {
                    sink.clear();
                    if let Some(track) = queue.pop_front() {
                        play_track(&sink, &track, &playing, &mut current_track_name);
                    } else {
                        playing.store(false, Ordering::Relaxed);
                        current_track_name = None;
                        info!("Queue is empty");
                    }
                }
                MusicCommand::SetVolume(v) => {
                    volume = v.clamp(0.0, 1.0);
                    sink.set_volume(volume);
                    info!("Volume set: {:.0}%", volume * 100.0);
                }
                MusicCommand::AdjustVolume(delta) => {
                    volume = (volume + delta).clamp(0.0, 1.0);
                    sink.set_volume(volume);
                    info!("Volume adjusted: {:.0}%", volume * 100.0);
                }
                MusicCommand::Duck(level) => {
                    pre_duck_volume = volume;
                    let ducked = (volume * level).clamp(0.0, 1.0);
                    sink.set_volume(ducked);
                    info!(
                        "Volume ducked: {:.0}% -> {:.0}%",
                        volume * 100.0,
                        ducked * 100.0
                    );
                }
                MusicCommand::Restore => {
                    sink.set_volume(pre_duck_volume);
                    info!("Volume restored: {:.0}%", pre_duck_volume * 100.0);
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                info!("Music player: channel disconnected, exiting");
                break;
            }
        }
    }

    Ok(())
}

/// Add track to Sink and play
fn play_track(
    sink: &Sink,
    track: &TrackSource,
    playing: &Arc<AtomicBool>,
    current_name: &mut Option<String>,
) {
    match track {
        TrackSource::Local(path) => {
            let display_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();

            match File::open(path) {
                Ok(file) => match Decoder::new(BufReader::new(file)) {
                    Ok(source) => {
                        sink.append(source);
                        playing.store(true, Ordering::Relaxed);
                        *current_name = Some(display_name.clone());
                        info!("Local playback started: {}", display_name);
                    }
                    Err(e) => {
                        warn!("Decode error: {} - {}", path.display(), e);
                    }
                },
                Err(e) => {
                    warn!("File open error: {} - {}", path.display(), e);
                }
            }
        }
        TrackSource::Spotify { name, .. } => {
            // Spotify Connect is controlled via Web API; only update state here
            playing.store(true, Ordering::Relaxed);
            *current_name = Some(name.clone());
        }
    }
}
