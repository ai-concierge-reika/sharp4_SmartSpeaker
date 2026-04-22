use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use log::{debug, info};
use walkdir::WalkDir;

/// Supported music file extensions
const MUSIC_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "ogg", "m4a"];

/// Local music file info
#[derive(Debug, Clone)]
pub struct LocalTrack {
    pub path: PathBuf,
    /// Display name (filename without extension)
    pub name: String,
}

/// Local music library
pub struct LocalMusicLibrary {
    base_dir: PathBuf,
}

impl LocalMusicLibrary {
    pub fn new(base_dir: &str) -> Result<Self> {
        let base_dir = if Path::new(base_dir).is_relative() {
            std::env::current_dir()
                .with_context(|| "Failed to get current directory")?
                .join(base_dir)
        } else {
            PathBuf::from(base_dir)
        };

        if !base_dir.exists() {
            std::fs::create_dir_all(&base_dir).with_context(|| {
                format!("Failed to create music directory: {}", base_dir.display())
            })?;
        }

        info!("Local music library: {}", base_dir.display());
        Ok(Self { base_dir })
    }

    /// Scan directory and return all music files
    pub fn scan(&self) -> Vec<LocalTrack> {
        let mut tracks = Vec::new();

        for entry in WalkDir::new(&self.base_dir)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }

            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();

            if MUSIC_EXTENSIONS.contains(&ext.as_str()) {
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown")
                    .to_string();

                tracks.push(LocalTrack {
                    path: path.to_path_buf(),
                    name,
                });
            }
        }

        debug!("Local music: {} tracks found", tracks.len());
        tracks
    }

    /// Search files by partial name match
    pub fn search(&self, query: &str) -> Vec<LocalTrack> {
        let query_lower = query.to_lowercase();
        self.scan()
            .into_iter()
            .filter(|t| t.name.to_lowercase().contains(&query_lower))
            .collect()
    }

    /// Return all tracks shuffled
    pub fn all_shuffled(&self) -> Vec<LocalTrack> {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        use std::time::SystemTime;

        let mut tracks = self.scan();
        // Simple shuffle (no external crate needed)
        let seed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();

        let len = tracks.len();
        if len <= 1 {
            return tracks;
        }

        for i in (1..len).rev() {
            let mut hasher = DefaultHasher::new();
            (seed, i).hash(&mut hasher);
            let j = hasher.finish() as usize % (i + 1);
            tracks.swap(i, j);
        }

        tracks
    }
}
