use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use anyhow::{Context, Result};
use log::info;
use rspotify::model::{SearchResult, SearchType};
use rspotify::prelude::*;
use rspotify::{scopes, AuthCodePkceSpotify, Config, Credentials, OAuth};

/// Spotify search result track info
#[derive(Debug, Clone)]
pub struct SpotifyTrack {
    pub uri: String,
    pub name: String,
    #[allow(dead_code)]
    pub artist: String,
}

/// Spotify Web API client (sync, ureq backend)
pub struct SpotifyClient {
    spotify: AuthCodePkceSpotify,
    redirect_uri: String,
}

impl SpotifyClient {
    /// Initialize SpotifyClient (authentication not performed yet)
    pub fn new(client_id: &str, redirect_uri: &str) -> Result<Self> {
        let creds = Credentials::new_pkce(client_id);

        let oauth = OAuth {
            redirect_uri: redirect_uri.to_string(),
            scopes: scopes!(
                "user-read-playback-state",
                "user-modify-playback-state",
                "user-read-currently-playing"
            ),
            ..Default::default()
        };

        // Token cache location
        let cache_dir = dirs::home_dir().unwrap_or_default().join(".smart_speaker");
        std::fs::create_dir_all(&cache_dir).ok();
        let cache_path = cache_dir.join("spotify_token.json");

        let config = Config {
            token_cached: true,
            cache_path,
            token_refreshing: true,
            ..Default::default()
        };

        let spotify = AuthCodePkceSpotify::with_config(creds, oauth, config);

        Ok(Self {
            spotify,
            redirect_uri: redirect_uri.to_string(),
        })
    }

    /// Check if a cached token exists
    pub fn is_authenticated(&self) -> bool {
        self.spotify
            .read_token_cache(false)
            .ok()
            .flatten()
            .is_some()
    }

    /// Execute OAuth PKCE authentication flow (browser-based)
    pub fn authenticate(&mut self) -> Result<()> {
        let auth_url = self.spotify.get_authorize_url(None)?;

        println!();
        println!("========================================");
        println!("  Spotify authentication required");
        println!("  Open the following URL in your browser:");
        println!("  {}", auth_url);
        println!("========================================");
        println!();

        // Extract port from redirect_uri
        let port = extract_port(&self.redirect_uri).unwrap_or(8765);
        let code = wait_for_oauth_callback(port)?;

        self.spotify.request_token(&code)?;
        self.spotify.write_token_cache()?;

        info!("Spotify authentication complete, token cached");
        Ok(())
    }

    /// Try to refresh the token
    pub fn try_refresh(&mut self) -> Result<()> {
        if let Some(token) = self.spotify.read_token_cache(false)? {
            *self.spotify.get_token().lock().unwrap() = Some(token);
            // Auto-refresh if needed
            info!("Spotify token restored from cache");
        }
        Ok(())
    }

    /// Search for tracks
    pub fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<SpotifyTrack>> {
        let result = self
            .spotify
            .search(query, SearchType::Track, None, None, Some(limit), None)
            .with_context(|| format!("Spotify search failed: {}", query))?;

        let tracks = match result {
            SearchResult::Tracks(page) => page
                .items
                .into_iter()
                .map(|t| SpotifyTrack {
                    uri: t.id.map(|id| id.uri()).unwrap_or_default(),
                    name: t.name,
                    artist: t
                        .artists
                        .into_iter()
                        .map(|a| a.name)
                        .collect::<Vec<_>>()
                        .join(", "),
                })
                .collect(),
            _ => Vec::new(),
        };

        Ok(tracks)
    }

    /// Play specified track (on active device)
    pub fn play_track(&self, track_uri: &str) -> Result<()> {
        use rspotify::model::PlayableId;

        let uri = rspotify::model::TrackId::from_uri(track_uri)
            .with_context(|| format!("Invalid Spotify URI: {}", track_uri))?;

        self.spotify
            .start_uris_playback([PlayableId::Track(uri)], None, None, None)
            .with_context(|| {
                "Failed to start Spotify playback (check that an active device is available)"
            })?;

        Ok(())
    }

    /// Pause playback
    pub fn pause(&self) -> Result<()> {
        self.spotify.pause_playback(None)?;
        Ok(())
    }

    /// Resume playback
    pub fn resume(&self) -> Result<()> {
        self.spotify.resume_playback(None, None)?;
        Ok(())
    }

    /// Next track
    pub fn next_track(&self) -> Result<()> {
        self.spotify.next_track(None)?;
        Ok(())
    }

    /// Previous track
    pub fn prev_track(&self) -> Result<()> {
        self.spotify.previous_track(None)?;
        Ok(())
    }

    /// Set volume (0-100)
    pub fn set_volume(&self, volume_percent: u8) -> Result<()> {
        self.spotify.volume(volume_percent, None)?;
        Ok(())
    }
}

/// Extract port number from redirect URI
fn extract_port(uri: &str) -> Option<u16> {
    uri.split("://")
        .nth(1)?
        .split('/')
        .next()?
        .split(':')
        .nth(1)?
        .parse()
        .ok()
}

/// Wait for OAuth callback on local HTTP server and return auth code
fn wait_for_oauth_callback(port: u16) -> Result<String> {
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port))
        .with_context(|| format!("Failed to listen on port {}", port))?;

    info!("Waiting for OAuth callback (port {})", port);

    let (mut stream, _) = listener
        .accept()
        .with_context(|| "Failed to accept callback connection")?;

    let reader = BufReader::new(&stream);
    let request_line = reader
        .lines()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Empty request"))?
        .with_context(|| "Failed to read request line")?;

    // Extract code from "GET /callback?code=XXXX&state=YYY HTTP/1.1"
    let code = request_line
        .split_whitespace()
        .nth(1) // "/callback?code=XXXX&state=YYY"
        .and_then(|path| {
            path.split('?')
                .nth(1) // "code=XXXX&state=YYY"
                .and_then(|query| {
                    query.split('&').find_map(|param| {
                        let mut kv = param.splitn(2, '=');
                        match (kv.next(), kv.next()) {
                            (Some("code"), Some(v)) => Some(v.to_string()),
                            _ => None,
                        }
                    })
                })
        })
        .ok_or_else(|| anyhow::anyhow!("Callback URL does not contain auth code"))?;

    // Send success message to browser
    let response = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
        <html><body><h1>Authentication successful!</h1><p>You can close this tab.</p></body></html>";
    let _ = stream.write_all(response.as_bytes());

    info!("OAuth auth code received");
    Ok(code)
}
