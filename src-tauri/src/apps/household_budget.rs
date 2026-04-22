use anyhow::Result;
use chrono::Datelike;
use log::{info, warn};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;

/// API response timeout (seconds)
const REQUEST_TIMEOUT_SECS: u64 = 10;
/// API connection timeout (seconds)
const CONNECT_TIMEOUT_SECS: u64 = 5;

/// Household budget API client
pub struct HouseholdBudgetClient {
    client: Client,
    endpoint: String,
}

#[derive(Debug, Deserialize)]
struct MonthlySummary {
    year_month: String,
    income: f64,
    expense: f64,
    balance: f64,
}

#[derive(Debug, Deserialize)]
struct CategoryBreakdown {
    category_name: String,
    amount: f64,
    percentage: f64,
}

impl HouseholdBudgetClient {
    pub fn new(endpoint: &str) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()?;

        if !endpoint.contains("localhost") && !endpoint.contains("127.0.0.1") {
            warn!("Household budget endpoint is not localhost: {}", endpoint);
        }

        Ok(Self {
            client,
            endpoint: endpoint.trim_end_matches('/').to_string(),
        })
    }

    /// Health check
    pub fn health_check(&self) -> bool {
        match self.client.get(format!("{}/health", self.endpoint)).send() {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    /// Retrieve monthly summary and convert to text
    pub fn get_monthly_summary(&self, year_month: Option<&str>) -> Result<String> {
        let mut url = format!("{}/api/statistics/monthly-summary", self.endpoint);
        if let Some(ym) = year_month {
            url = format!("{}?start_year_month={}&end_year_month={}", url, ym, ym);
        }

        info!("Calling household budget API: {}", url);
        let resp = self.client.get(&url).send()?;

        if !resp.status().is_success() {
            anyhow::bail!("Household budget API error: status {}", resp.status());
        }

        let summaries: Vec<MonthlySummary> = resp.json()?;

        if summaries.is_empty() {
            return Ok("データがありません。".to_string());
        }

        let mut text = String::new();
        for s in &summaries {
            text.push_str(&format!(
                "{}の収入は{}円、支出は{}円、収支は{}円です。",
                s.year_month,
                format_yen(s.income),
                format_yen(s.expense),
                format_yen(s.balance),
            ));
        }
        Ok(text)
    }

    /// Retrieve category breakdown and convert to text
    pub fn get_category_breakdown(&self, year_month: Option<&str>) -> Result<String> {
        let mut url = format!(
            "{}/api/statistics/category-breakdown?type={}",
            self.endpoint,
            urlencoding::encode("支出")
        );
        if let Some(ym) = year_month {
            url = format!("{}&year_month={}", url, ym);
        }

        info!("Calling household budget API: {}", url);
        let resp = self.client.get(&url).send()?;

        if !resp.status().is_success() {
            anyhow::bail!("Household budget API error: status {}", resp.status());
        }

        let categories: Vec<CategoryBreakdown> = resp.json()?;

        if categories.is_empty() {
            return Ok("カテゴリ別データがありません。".to_string());
        }

        let mut text = String::from("支出の内訳です。");
        for c in &categories {
            text.push_str(&format!(
                "{}が{}円で{:.1}%。",
                c.category_name,
                format_yen(c.amount),
                c.percentage,
            ));
        }
        Ok(text)
    }

    /// Determine and execute the appropriate API call based on the query string
    pub fn handle_query(&self, query: &str) -> Result<String> {
        let current_ym = current_year_month();

        if query.contains("カテゴリ") || query.contains("内訳") {
            self.get_category_breakdown(Some(&current_ym))
        } else {
            self.get_monthly_summary(Some(&current_ym))
        }
    }
}

/// Return the current year-month in "YYYY年MM月" format
fn current_year_month() -> String {
    let now = chrono::Local::now();
    format!("{}年{:02}月", now.year(), now.month())
}

/// Format an amount as a TTS-friendly string without comma separators
fn format_yen(amount: f64) -> String {
    let amount = amount as i64;
    if amount.abs() >= 10000 {
        let man = amount / 10000;
        let remainder = amount % 10000;
        if remainder == 0 {
            format!("{}万", man)
        } else {
            format!("{}万{}", man, remainder.abs())
        }
    } else {
        amount.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_yen() {
        assert_eq!(format_yen(1000.0), "1000");
        assert_eq!(format_yen(50000.0), "5万");
        assert_eq!(format_yen(123456.0), "12万3456");
        assert_eq!(format_yen(-30000.0), "-3万");
    }

    #[test]
    fn test_current_year_month_format() {
        let ym = current_year_month();
        // Must be in "YYYY年MM月" format
        assert!(ym.contains("年"));
        assert!(ym.contains("月"));
    }
}
