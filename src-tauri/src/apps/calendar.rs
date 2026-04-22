use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

use anyhow::{Context, Result};
use log::{info, warn};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Google Calendar API request timeout (seconds)
const REQUEST_TIMEOUT_SECS: u64 = 15;
/// Connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 5;

/// Token file path (relative to working directory)
const TOKEN_FILE: &str = "data/google_calendar_token.json";

/// Google Calendar API client with OAuth2 authentication
pub struct CalendarClient {
    client: Client,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    token: Option<OAuth2Token>,
}

/// Persisted OAuth2 token
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OAuth2Token {
    access_token: String,
    refresh_token: Option<String>,
    /// Expiry timestamp (Unix seconds)
    expires_at: Option<u64>,
}

/// Google Calendar event
#[derive(Debug)]
pub struct CalendarEvent {
    pub summary: String,
    pub start: String,
    pub end: String,
    pub location: Option<String>,
}

impl CalendarClient {
    pub fn new(client_id: &str, client_secret: &str, redirect_uri: &str) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()?;

        let mut cal = Self {
            client,
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
            redirect_uri: redirect_uri.to_string(),
            token: None,
        };

        // Try to load cached token
        cal.load_token();

        Ok(cal)
    }

    /// Whether we have a valid (or refreshable) token
    pub fn is_authenticated(&self) -> bool {
        self.token.is_some()
    }

    /// Try to refresh the access token using the refresh token
    pub fn try_refresh(&mut self) -> Result<()> {
        let refresh_token = self
            .token
            .as_ref()
            .and_then(|t| t.refresh_token.clone())
            .ok_or_else(|| anyhow::anyhow!("No refresh token available"))?;

        #[derive(Serialize)]
        struct RefreshRequest<'a> {
            client_id: &'a str,
            client_secret: &'a str,
            refresh_token: &'a str,
            grant_type: &'a str,
        }

        let resp = self
            .client
            .post("https://oauth2.googleapis.com/token")
            .form(&RefreshRequest {
                client_id: &self.client_id,
                client_secret: &self.client_secret,
                refresh_token: &refresh_token,
                grant_type: "refresh_token",
            })
            .send()?;

        if !resp.status().is_success() {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("Token refresh failed: {}", body);
        }

        #[derive(Deserialize)]
        struct TokenResp {
            access_token: String,
            expires_in: Option<u64>,
            #[serde(default)]
            refresh_token: Option<String>,
        }

        let token_resp: TokenResp = resp.json()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        self.token = Some(OAuth2Token {
            access_token: token_resp.access_token,
            refresh_token: token_resp.refresh_token.or(Some(refresh_token)),
            expires_at: token_resp.expires_in.map(|e| now + e),
        });

        self.save_token();
        info!("Google Calendar token refreshed");
        Ok(())
    }

    /// Run the full OAuth2 authorization code flow (opens browser)
    pub fn authenticate(&mut self) -> Result<()> {
        let scope = "https://www.googleapis.com/auth/calendar.readonly";
        let auth_url = format!(
            "https://accounts.google.com/o/oauth2/v2/auth?\
            client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent",
            urlencoding::encode(&self.client_id),
            urlencoding::encode(&self.redirect_uri),
            urlencoding::encode(scope),
        );

        println!();
        println!("========================================");
        println!("  Google Calendar authentication required");
        println!("  Open the following URL in your browser:");
        println!("  {}", auth_url);
        println!("========================================");
        println!();

        // Open browser automatically
        let _ = open::that(&auth_url);

        // Wait for callback
        let port = extract_port(&self.redirect_uri).unwrap_or(8766);
        let code = wait_for_oauth_callback(port)?;

        // Exchange code for tokens
        self.exchange_code(&code)?;
        info!("Google Calendar authentication complete");
        Ok(())
    }

    /// Exchange authorization code for access + refresh tokens
    fn exchange_code(&mut self, code: &str) -> Result<()> {
        #[derive(Serialize)]
        struct TokenRequest<'a> {
            code: &'a str,
            client_id: &'a str,
            client_secret: &'a str,
            redirect_uri: &'a str,
            grant_type: &'a str,
        }

        let resp = self
            .client
            .post("https://oauth2.googleapis.com/token")
            .form(&TokenRequest {
                code,
                client_id: &self.client_id,
                client_secret: &self.client_secret,
                redirect_uri: &self.redirect_uri,
                grant_type: "authorization_code",
            })
            .send()?;

        if !resp.status().is_success() {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("Token exchange failed: {}", body);
        }

        #[derive(Deserialize)]
        struct TokenResp {
            access_token: String,
            refresh_token: Option<String>,
            expires_in: Option<u64>,
        }

        let token_resp: TokenResp = resp.json()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        self.token = Some(OAuth2Token {
            access_token: token_resp.access_token,
            refresh_token: token_resp.refresh_token,
            expires_at: token_resp.expires_in.map(|e| now + e),
        });

        self.save_token();
        Ok(())
    }

    /// Ensure we have a valid access token, refreshing if needed
    fn ensure_valid_token(&mut self) -> Result<&str> {
        if let Some(ref token) = self.token {
            // Check if expired
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();

            if let Some(expires_at) = token.expires_at {
                if now >= expires_at.saturating_sub(60) {
                    // Token expired or about to expire — refresh
                    self.try_refresh()?;
                }
            }
        }

        self.token
            .as_ref()
            .map(|t| t.access_token.as_str())
            .ok_or_else(|| anyhow::anyhow!("Not authenticated"))
    }

    /// Fetch calendar events for a given date.
    /// Returns a formatted text string suitable for passing to the LLM.
    pub fn fetch_events_text(&mut self, tomorrow: bool) -> Result<String> {
        let access_token = self.ensure_valid_token()?.to_string();

        // Calculate date range
        let now = chrono::Local::now();
        let target_date = if tomorrow {
            (now + chrono::Duration::days(1)).date_naive()
        } else {
            now.date_naive()
        };

        let day_label = if tomorrow { "明日" } else { "今日" };

        let time_min = target_date
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .to_rfc3339();
        let time_max = target_date
            .and_hms_opt(23, 59, 59)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .to_rfc3339();

        let url = format!(
            "https://www.googleapis.com/calendar/v3/calendars/primary/events?\
            timeMin={}&timeMax={}&singleEvents=true&orderBy=startTime",
            urlencoding::encode(&time_min),
            urlencoding::encode(&time_max),
        );

        info!("Fetching Google Calendar events: {}", url);

        let resp = self.client.get(&url).bearer_auth(&access_token).send()?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().unwrap_or_default();
            anyhow::bail!("Google Calendar API error: {} - {}", status, body);
        }

        let data: serde_json::Value = resp.json()?;
        let events = self.parse_events(&data);

        if events.is_empty() {
            return Ok(format!(
                "{}({})の予定はありません。",
                day_label, target_date
            ));
        }

        let mut text = format!("{}({})の予定:\n", day_label, target_date);
        for event in &events {
            text.push_str(&format!(
                "- {} ({} ~ {})",
                event.summary, event.start, event.end
            ));
            if let Some(ref loc) = event.location {
                text.push_str(&format!(" 場所: {}", loc));
            }
            text.push('\n');
        }
        text.push_str(&format!("合計{}件の予定があります。", events.len()));

        Ok(text)
    }

    /// Parse events from the Google Calendar API response
    fn parse_events(&self, data: &serde_json::Value) -> Vec<CalendarEvent> {
        let mut events = Vec::new();
        if let Some(items) = data.get("items").and_then(|v| v.as_array()) {
            for item in items {
                let summary = item
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("(untitled)")
                    .to_string();

                let start = extract_event_time(item.get("start"));
                let end = extract_event_time(item.get("end"));
                let location = item
                    .get("location")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                events.push(CalendarEvent {
                    summary,
                    start,
                    end,
                    location,
                });
            }
        }
        events
    }

    /// Load token from file
    fn load_token(&mut self) {
        if let Ok(content) = std::fs::read_to_string(TOKEN_FILE) {
            match serde_json::from_str::<OAuth2Token>(&content) {
                Ok(token) => {
                    info!("Google Calendar token loaded from cache");
                    self.token = Some(token);
                }
                Err(e) => {
                    warn!("Failed to parse cached token: {}", e);
                }
            }
        }
    }

    /// Save token to file
    fn save_token(&self) {
        if let Some(ref token) = self.token {
            // Ensure directory exists
            if let Some(parent) = std::path::Path::new(TOKEN_FILE).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match serde_json::to_string_pretty(token) {
                Ok(json) => {
                    if let Err(e) = std::fs::write(TOKEN_FILE, json) {
                        warn!("Failed to save token: {}", e);
                    }
                }
                Err(e) => {
                    warn!("Failed to serialize token: {}", e);
                }
            }
        }
    }
}

/// Extract time string from a Google Calendar event start/end object
fn extract_event_time(obj: Option<&serde_json::Value>) -> String {
    let obj = match obj {
        Some(v) => v,
        None => return "不明".to_string(),
    };

    // All-day events use "date", timed events use "dateTime"
    if let Some(dt) = obj.get("dateTime").and_then(|v| v.as_str()) {
        // "2024-04-07T10:00:00+09:00" → "10:00"
        dt.find('T')
            .and_then(|pos| dt.get(pos + 1..pos + 6))
            .unwrap_or(dt)
            .to_string()
    } else if let Some(date) = obj.get("date").and_then(|v| v.as_str()) {
        // All-day event
        format!("終日({})", date)
    } else {
        "不明".to_string()
    }
}

/// Extract port number from a redirect URI
fn extract_port(uri: &str) -> Option<u16> {
    reqwest::Url::parse(uri).ok().and_then(|url| url.port())
}

/// Wait for OAuth callback on a local HTTP server
fn wait_for_oauth_callback(port: u16) -> Result<String> {
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port))
        .with_context(|| format!("Failed to listen on port {}", port))?;

    info!("Waiting for Google OAuth callback (port {})", port);

    let (mut stream, _) = listener
        .accept()
        .with_context(|| "Failed to accept callback connection")?;

    let reader = BufReader::new(&stream);
    let request_line = reader
        .lines()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Empty request"))?
        .with_context(|| "Failed to read request line")?;

    // Extract code from "GET /callback?code=XXXX HTTP/1.1"
    let code = request_line
        .split_whitespace()
        .nth(1)
        .and_then(|path| {
            path.split('?').nth(1).and_then(|query| {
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

    // Send success response to browser
    let response = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
        <html><body><h1>Authentication successful!</h1>\
        <p>Google Calendar connected. You can close this tab.</p></body></html>";
    let _ = stream.write_all(response.as_bytes());

    info!("Google OAuth auth code received");
    Ok(code)
}
