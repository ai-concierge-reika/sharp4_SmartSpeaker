use anyhow::{Context, Result};
use log::info;
use reqwest::blocking::Client;
use serde::Deserialize;
use std::time::Duration;

use crate::config::RecipeConfig;

const REQUEST_TIMEOUT_SECS: u64 = 10;
const CONNECT_TIMEOUT_SECS: u64 = 5;
const RAKUTEN_RECIPE_RANKING_URL: &str =
    "https://app.rakuten.co.jp/services/api/Recipe/CategoryRanking/20170426";

/// Rakuten Recipe API client.
/// Uses the CategoryRanking endpoint since the API does not support free-text search.
/// Queries are mapped to category IDs via keyword matching.
pub struct RecipeClient {
    client: Client,
    app_id: String,
}

#[derive(Debug, Deserialize)]
struct RakutenRecipeResponse {
    result: Vec<RakutenRecipe>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RakutenRecipe {
    recipe_title: String,
    #[serde(default)]
    recipe_description: String,
    recipe_url: String,
    #[serde(default)]
    recipe_indication: String,
    #[serde(default)]
    recipe_material: Vec<String>,
    #[serde(default)]
    recipe_cost: String,
    rank: String,
}

impl RecipeClient {
    pub fn new(config: &RecipeConfig) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .with_context(|| "Failed to build Rakuten Recipe HTTP client")?;

        Ok(Self {
            client,
            app_id: config.app_id.clone(),
        })
    }

    /// Search for recipes by mapping the query keywords to a Rakuten category ID.
    pub fn search(
        &self,
        query: &str,
        ingredients: Option<&str>,
        max_time_minutes: Option<i64>,
        servings: i64,
    ) -> Result<String> {
        let category_id = map_query_to_category(query);
        info!(
            "Recipe search: query=\"{}\" -> category_id={}",
            query, category_id
        );

        let response = self
            .client
            .get(RAKUTEN_RECIPE_RANKING_URL)
            .query(&[
                ("applicationId", self.app_id.as_str()),
                ("categoryId", category_id),
                ("format", "json"),
            ])
            .send()
            .with_context(|| "Failed to send Rakuten Recipe API request")?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            anyhow::bail!("Rakuten Recipe API error: status {} — {}", status, body);
        }

        let recipe_response: RakutenRecipeResponse = response
            .json()
            .with_context(|| "Failed to parse Rakuten Recipe API response")?;

        if recipe_response.result.is_empty() {
            return Ok("レシピが見つかりませんでした。".to_string());
        }

        Ok(format_recipe_results(
            &recipe_response.result,
            query,
            ingredients,
            max_time_minutes,
            servings,
        ))
    }
}

/// Map a free-text query to a Rakuten Recipe large-category ID.
///
/// Rakuten Recipe API does not support free-text search.
/// Category IDs can be verified via:
///   GET https://app.rakuten.co.jp/services/api/Recipe/CategoryList/20170426?applicationId=<ID>
fn map_query_to_category(query: &str) -> &'static str {
    // Check more specific patterns before generic ones
    if any_match(query, &["カレー", "curry"]) {
        return "10"; // ご飯もの (カレーライスは rice dish として分類)
    }
    if any_match(query, &["パスタ", "スパゲッティ", "ペペロンチーノ", "カルボナーラ", "ボロネーゼ", "グラタン"]) {
        return "11"; // パスタ・グラタン
    }
    if any_match(query, &["ラーメン", "うどん", "そば", "焼きそば", "そうめん", "つけ麺"]) {
        return "12"; // 麺類
    }
    if any_match(query, &["スープ", "味噌汁", "みそ汁", "ポタージュ", "コンソメ", "汁"]) {
        return "13"; // 汁もの・スープ
    }
    if any_match(query, &["サラダ", "ドレッシング"]) {
        return "14"; // サラダ
    }
    if any_match(query, &["鍋", "すき焼き", "しゃぶしゃぶ", "湯豆腐", "もつ鍋"]) {
        return "20"; // 鍋もの
    }
    if any_match(query, &["お弁当", "弁当", "おべんとう"]) {
        return "19"; // お弁当
    }
    if any_match(query, &["ケーキ", "クッキー", "プリン", "チョコ", "スイーツ", "お菓子", "シフォン", "マフィン"]) {
        return "21"; // お菓子・スイーツ
    }
    if any_match(query, &["パン", "ピザ", "食パン"]) {
        return "22"; // パン・ピザ
    }
    if any_match(query, &["餃子", "チャーハン", "炒飯", "麻婆", "マーボー", "エビチリ", "中華", "八宝菜", "春巻き"]) {
        return "24"; // 中華料理
    }
    if any_match(query, &["ハンバーグ", "オムライス", "コロッケ", "シチュー", "洋食", "ビーフシチュー"]) {
        return "25"; // 洋食
    }
    if any_match(query, &["天ぷら", "刺身", "寿司", "煮物", "おでん", "茶碗蒸し", "和食", "照り焼き"]) {
        return "26"; // 和食
    }
    if any_match(query, &["タイ", "エスニック", "韓国", "キムチ", "ビビンバ", "トムヤム"]) {
        return "27"; // エスニック・その他外国料理
    }
    if any_match(query, &["鶏", "チキン", "から揚げ", "唐揚げ"]) {
        return "15"; // 肉のおかず（鶏）
    }
    if any_match(query, &["豚", "ポーク", "とんかつ", "豚バラ", "豚肉"]) {
        return "15"; // 肉のおかず（豚）
    }
    if any_match(query, &["牛", "ビーフ", "ステーキ", "牛肉"]) {
        return "15"; // 肉のおかず（牛）
    }
    if any_match(query, &["ひき肉", "ミンチ", "ミートボール", "つくね"]) {
        return "15"; // 肉のおかず（ひき肉）
    }
    if any_match(query, &["肉", "おかず"]) {
        return "15"; // 肉のおかず（汎用）
    }
    if any_match(query, &["魚", "鮭", "サーモン", "さば", "サバ", "あじ", "さんま", "ぶり", "たら"]) {
        return "16"; // 魚のおかず
    }
    if any_match(query, &["野菜", "きのこ", "ほうれん草", "なす", "じゃがいも", "かぼちゃ"]) {
        return "17"; // 野菜のおかず
    }
    if any_match(query, &["卵", "たまご", "豆腐", "厚揚げ", "玉子"]) {
        return "18"; // 豆腐・卵のおかず
    }
    if any_match(query, &["ご飯", "丼", "おにぎり", "炊き込み", "チャーハン", "リゾット"]) {
        return "10"; // ご飯もの
    }

    // Default: meat dishes — the most common recipe request
    "15"
}

fn any_match(query: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| query.contains(kw))
}

fn format_recipe_results(
    recipes: &[RakutenRecipe],
    query: &str,
    ingredients: Option<&str>,
    max_time_minutes: Option<i64>,
    servings: i64,
) -> String {
    let results: Vec<serde_json::Value> = recipes
        .iter()
        .take(3)
        .map(|r| {
            serde_json::json!({
                "rank": r.rank,
                "title": r.recipe_title,
                "description": r.recipe_description,
                "url": r.recipe_url,
                "cooking_time": r.recipe_indication,
                "cost": r.recipe_cost,
                "materials": r.recipe_material,
            })
        })
        .collect();

    let mut instruction = format!(
        "上記は楽天レシピの「{}」カテゴリー人気レシピです。",
        query
    );
    if let Some(ing) = ingredients {
        instruction.push_str(&format!("ユーザーは「{}」の食材を持っています。", ing));
    }
    if let Some(minutes) = max_time_minutes {
        instruction.push_str(&format!("{}分以内で作れるレシピを優先してください。", minutes));
    }
    instruction.push_str(&format!("{}人前として材料を調整してください。", servings));
    instruction.push_str(
        "材料と手順を簡潔にまとめ、音声で聞きやすい形で伝えてください。手順は5ステップ以内に要約してください。",
    );

    serde_json::json!({
        "source": "楽天レシピ",
        "query": query,
        "recipes": results,
        "instruction": instruction,
    })
    .to_string()
}
