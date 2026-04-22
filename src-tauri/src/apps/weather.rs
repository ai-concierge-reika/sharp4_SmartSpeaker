use anyhow::Result;
use log::{info, warn};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;

/// JMA API request timeout (seconds)
const REQUEST_TIMEOUT_SECS: u64 = 10;
/// JMA API connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 5;

/// JMA (Japan Meteorological Agency) weather API client
pub struct WeatherClient {
    client: Client,
    area_code: String,
}

// --- JMA API response structures ---

#[derive(Debug, Deserialize)]
struct ForecastResponse {
    #[serde(rename = "publishingOffice")]
    #[allow(dead_code)]
    publishing_office: Option<String>,
    #[serde(rename = "reportDatetime")]
    #[allow(dead_code)]
    report_datetime: Option<String>,
    #[serde(rename = "timeSeries")]
    time_series: Vec<TimeSeries>,
}

#[derive(Debug, Deserialize)]
struct TimeSeries {
    #[serde(rename = "timeDefines")]
    time_defines: Vec<String>,
    areas: Vec<AreaForecast>,
}

#[derive(Debug, Deserialize)]
struct AreaForecast {
    area: Area,
    #[serde(default)]
    weathers: Vec<String>,
    #[serde(default)]
    pops: Vec<String>,
    #[serde(default)]
    temps: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Area {
    name: String,
    #[allow(dead_code)]
    code: String,
}

impl WeatherClient {
    pub fn new(area_code: &str) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()?;

        Ok(Self {
            client,
            area_code: area_code.to_string(),
        })
    }

    /// Health check: verify JMA API is reachable
    #[allow(dead_code)]
    pub fn health_check(&self) -> bool {
        let url = format!(
            "https://www.jma.go.jp/bosai/forecast/data/forecast/{}.json",
            self.area_code
        );
        match self.client.get(&url).send() {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    /// Fetch weather forecast and return a structured text summary for the LLM.
    ///
    /// `tomorrow` — if true, return tomorrow's forecast; otherwise today's.
    pub fn fetch_forecast(&self, tomorrow: bool) -> Result<String> {
        let url = format!(
            "https://www.jma.go.jp/bosai/forecast/data/forecast/{}.json",
            self.area_code
        );
        info!("Fetching weather forecast: {}", url);

        let resp = self.client.get(&url).send()?;
        if !resp.status().is_success() {
            anyhow::bail!("JMA API error: status {}", resp.status());
        }

        let forecasts: Vec<ForecastResponse> = resp.json()?;
        if forecasts.is_empty() {
            anyhow::bail!("JMA API returned empty response");
        }

        // First element contains the 3-day forecast
        let short_term = &forecasts[0];
        self.parse_short_term(short_term, tomorrow)
    }

    /// Parse the short-term forecast (3 days) into a structured JSON string for the LLM.
    ///
    /// Returns a JSON object with area, day, weather description, precipitation probabilities,
    /// and temperature so the LLM can produce a consistent, speech-friendly response.
    fn parse_short_term(&self, forecast: &ForecastResponse, tomorrow: bool) -> Result<String> {
        // timeSeries[0] has one entry per day (today/tomorrow/day-after)
        // timeSeries[1] has 6-hour intervals spanning today+tomorrow
        // timeSeries[2] has min/max temps for today+tomorrow

        let day_index = if tomorrow { 1 } else { 0 };
        let day_label = if tomorrow { "明日" } else { "今日" };

        // Determine the target date string (YYYY-MM-DD) for filtering timeSeries[1]/[2]
        let target_date = forecast
            .time_series
            .first()
            .and_then(|ts| ts.time_defines.get(day_index))
            .map(|td| extract_date(td));

        let mut area_name = String::new();
        let mut weather_desc = String::new();
        let mut pops: Vec<serde_json::Value> = Vec::new();
        let mut min_temp: Option<String> = None;
        let mut max_temp: Option<String> = None;

        // timeSeries[0]: weather descriptions (index = day)
        if let Some(ts) = forecast.time_series.first() {
            if let Some(area) = ts.areas.first() {
                area_name = area.area.name.clone();
                if day_index < area.weathers.len() {
                    weather_desc = area.weathers[day_index].clone();
                } else if !area.weathers.is_empty() {
                    weather_desc = area.weathers[0].clone();
                }
            }
        }

        // timeSeries[1]: precipitation probability (6-hour intervals)
        // Filter to only entries matching the target date
        if let Some(ts) = forecast.time_series.get(1) {
            if let Some(area) = ts.areas.first() {
                pops = area
                    .pops
                    .iter()
                    .zip(ts.time_defines.iter())
                    .filter(|(_, time)| match &target_date {
                        Some(date) => extract_date(time) == *date,
                        None => true,
                    })
                    .map(|(pop, time)| {
                        let hour = extract_hour(time);
                        serde_json::json!({ "hour": hour, "percent": pop })
                    })
                    .collect();
            }
        }

        // timeSeries[2]: temperature
        // Filter by target date, then classify by hour (00:00 = min, 09:00+ = max)
        if let Some(ts) = forecast.time_series.get(2) {
            if let Some(area) = ts.areas.first() {
                for (temp, time) in area.temps.iter().zip(ts.time_defines.iter()) {
                    if temp.is_empty() {
                        continue;
                    }
                    let matches_date = match &target_date {
                        Some(date) => extract_date(time) == *date,
                        None => true,
                    };
                    if !matches_date {
                        continue;
                    }
                    let hour = extract_hour(time);
                    if hour == 0 {
                        min_temp = Some(temp.clone());
                    } else {
                        max_temp = Some(temp.clone());
                    }
                }
            }
        }

        if area_name.is_empty() && weather_desc.is_empty() {
            warn!("Could not parse weather data for area {}", self.area_code);
            return Ok(
                "天気データの取得に成功しましたが、詳細を解析できませんでした。".to_string(),
            );
        }

        // Build structured JSON for the LLM
        let structured = serde_json::json!({
            "area": area_name,
            "day": day_label,
            "weather": weather_desc,
            "precipitation_probability": pops,
            "temperature": {
                "min_celsius": min_temp,
                "max_celsius": max_temp,
            }
        });

        Ok(structured.to_string())
    }
}

/// Extract date (YYYY-MM-DD) from an ISO 8601 datetime string
fn extract_date(datetime: &str) -> String {
    // Format: "YYYY-MM-DDTHH:MM:SS+09:00"
    datetime
        .find('T')
        .map(|pos| &datetime[..pos])
        .unwrap_or(datetime)
        .to_string()
}

/// Extract hour from an ISO 8601 datetime string (e.g., "2024-04-07T06:00:00+09:00" -> 6)
fn extract_hour(datetime: &str) -> u32 {
    // Format: "YYYY-MM-DDTHH:MM:SS+09:00"
    datetime
        .find('T')
        .and_then(|pos| datetime.get(pos + 1..pos + 3))
        .and_then(|h| h.parse::<u32>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a ForecastResponse matching the real JMA API structure
    fn sample_forecast() -> ForecastResponse {
        ForecastResponse {
            publishing_office: Some("気象庁".to_string()),
            report_datetime: Some("2026-04-07T11:00:00+09:00".to_string()),
            time_series: vec![
                // timeSeries[0]: weather per day
                TimeSeries {
                    time_defines: vec![
                        "2026-04-07T11:00:00+09:00".to_string(),
                        "2026-04-08T00:00:00+09:00".to_string(),
                        "2026-04-09T00:00:00+09:00".to_string(),
                    ],
                    areas: vec![AreaForecast {
                        area: Area {
                            name: "東京地方".to_string(),
                            code: "130010".to_string(),
                        },
                        weathers: vec![
                            "くもり　昼過ぎ　から　夕方　雨".to_string(),
                            "晴れ".to_string(),
                            "晴れ　後　くもり".to_string(),
                        ],
                        pops: vec![],
                        temps: vec![],
                    }],
                },
                // timeSeries[1]: precipitation probability (6-hour intervals)
                TimeSeries {
                    time_defines: vec![
                        "2026-04-07T12:00:00+09:00".to_string(),
                        "2026-04-07T18:00:00+09:00".to_string(),
                        "2026-04-08T00:00:00+09:00".to_string(),
                        "2026-04-08T06:00:00+09:00".to_string(),
                        "2026-04-08T12:00:00+09:00".to_string(),
                        "2026-04-08T18:00:00+09:00".to_string(),
                    ],
                    areas: vec![AreaForecast {
                        area: Area {
                            name: "東京地方".to_string(),
                            code: "130010".to_string(),
                        },
                        weathers: vec![],
                        pops: vec![
                            "50".to_string(),
                            "20".to_string(),
                            "10".to_string(),
                            "0".to_string(),
                            "0".to_string(),
                            "0".to_string(),
                        ],
                        temps: vec![],
                    }],
                },
                // timeSeries[2]: temperature
                TimeSeries {
                    time_defines: vec![
                        "2026-04-07T09:00:00+09:00".to_string(),
                        "2026-04-07T00:00:00+09:00".to_string(),
                        "2026-04-08T00:00:00+09:00".to_string(),
                        "2026-04-08T09:00:00+09:00".to_string(),
                    ],
                    areas: vec![AreaForecast {
                        area: Area {
                            name: "東京".to_string(),
                            code: "44132".to_string(),
                        },
                        weathers: vec![],
                        pops: vec![],
                        temps: vec![
                            "20".to_string(),
                            "".to_string(), // today min not available (past)
                            "8".to_string(),
                            "19".to_string(),
                        ],
                    }],
                },
            ],
        }
    }

    #[test]
    fn test_parse_today() {
        let client = WeatherClient {
            client: reqwest::blocking::Client::new(),
            area_code: "130000".to_string(),
        };
        let forecast = sample_forecast();
        let result = client.parse_short_term(&forecast, false).unwrap();

        // Output is JSON — parse and assert on fields
        let v: serde_json::Value = serde_json::from_str(&result).expect("should be valid JSON");

        assert_eq!(v["area"], "東京地方", "got: {}", result);
        assert_eq!(v["day"], "今日", "got: {}", result);
        assert!(
            v["weather"].as_str().unwrap_or("").contains("くもり"),
            "should contain くもり, got: {}",
            result
        );

        // Today's pops: 2026-04-07 entries only (12:00=50%, 18:00=20%)
        let pops = v["precipitation_probability"].as_array().unwrap();
        assert!(
            pops.iter().any(|p| p["hour"] == 12 && p["percent"] == "50"),
            "should contain 12h=50%, got: {}",
            result
        );
        assert!(
            pops.iter().any(|p| p["hour"] == 18 && p["percent"] == "20"),
            "should contain 18h=20%, got: {}",
            result
        );
        assert!(
            !pops.iter().any(|p| p["hour"] == 6),
            "should NOT contain tomorrow's 6h pop, got: {}",
            result
        );

        // Today's temp: only max (09:00=20), min is empty in sample
        assert_eq!(v["temperature"]["max_celsius"], "20", "got: {}", result);
        assert!(
            v["temperature"]["min_celsius"].is_null(),
            "today min should be null, got: {}",
            result
        );
    }

    #[test]
    fn test_parse_tomorrow() {
        let client = WeatherClient {
            client: reqwest::blocking::Client::new(),
            area_code: "130000".to_string(),
        };
        let forecast = sample_forecast();
        let result = client.parse_short_term(&forecast, true).unwrap();

        let v: serde_json::Value = serde_json::from_str(&result).expect("should be valid JSON");

        assert_eq!(v["day"], "明日", "got: {}", result);
        assert_eq!(v["weather"], "晴れ", "got: {}", result);

        // Tomorrow's pops: 2026-04-08 entries (00:00=10%, 06:00=0%, 12:00=0%, 18:00=0%)
        let pops = v["precipitation_probability"].as_array().unwrap();
        assert!(
            pops.iter().any(|p| p["hour"] == 0 && p["percent"] == "10"),
            "should contain 0h=10%, got: {}",
            result
        );
        assert!(
            pops.iter().any(|p| p["hour"] == 6 && p["percent"] == "0"),
            "should contain 6h=0%, got: {}",
            result
        );
        assert!(
            !pops.iter().any(|p| p["hour"] == 12 && p["percent"] == "50"),
            "should NOT contain today's 12h=50%, got: {}",
            result
        );

        // Tomorrow's temps: 00:00=8 (min), 09:00=19 (max)
        assert_eq!(v["temperature"]["min_celsius"], "8", "got: {}", result);
        assert_eq!(v["temperature"]["max_celsius"], "19", "got: {}", result);
    }

    #[test]
    fn test_extract_date() {
        assert_eq!(extract_date("2026-04-07T11:00:00+09:00"), "2026-04-07");
        assert_eq!(extract_date("2026-04-08T00:00:00+09:00"), "2026-04-08");
    }

    #[test]
    fn test_extract_hour() {
        assert_eq!(extract_hour("2026-04-07T12:00:00+09:00"), 12);
        assert_eq!(extract_hour("2026-04-08T00:00:00+09:00"), 0);
        assert_eq!(extract_hour("2026-04-08T06:00:00+09:00"), 6);
    }
}
