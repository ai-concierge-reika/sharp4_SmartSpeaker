use anyhow::Result;
use log::info;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

use crate::apps::calendar::CalendarClient;
use crate::apps::recipe::RecipeClient;
use crate::apps::web_search::WebSearchClient;

use super::ChatMessage;

/// Tool definitions passed to Ollama
#[derive(Debug, Clone, Serialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub tool_type: String,
    pub function: FunctionDefinition,
}

#[derive(Debug, Clone, Serialize)]
pub struct FunctionDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Tool call returned by LLM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// /api/chat non-streaming response
#[derive(Debug, Deserialize)]
pub struct ChatResponse {
    pub message: ChatResponseMessage,
}

#[derive(Debug, Deserialize)]
pub struct ChatResponseMessage {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolCall>>,
}

/// Result of the first LLM call
pub enum FirstRoundResult {
    /// LLM requested a tool call
    ToolCallRequested {
        /// Assistant message containing tool_calls (used in second-round conversation history)
        assistant_message: ChatMessageWithTools,
        tool_calls: Vec<ToolCall>,
    },
    /// LLM responded directly (no tool needed)
    DirectResponse(String),
}

/// ChatMessage with tool_calls field (for including assistant responses in conversation history)
#[derive(Debug, Clone, Serialize)]
pub struct ChatMessageWithTools {
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
}

/// Generate the web_search tool definition
pub fn web_search_tool_definition() -> ToolDefinition {
    ToolDefinition {
        tool_type: "function".to_string(),
        function: FunctionDefinition {
            name: "web_search".to_string(),
            description: "Search the web for current information. Use this when the user asks about recent events, current data, weather, news, or anything that requires up-to-date information.".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "The search query"
                    }
                },
                "required": ["query"]
            }),
        },
    }
}

/// Generate the search_recipe tool definition
pub fn search_recipe_tool_definition() -> ToolDefinition {
    ToolDefinition {
        tool_type: "function".to_string(),
        function: FunctionDefinition {
            name: "search_recipe".to_string(),
            description: "料理のレシピをWeb検索して、材料・手順・調理時間を構造化して返す。ユーザーが料理名、食べたい料理のジャンル、手持ちの材料、時間制約などを伝えたときに使用する。".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "検索クエリ。料理名やジャンルなど。例: \"簡単 チキンカレー\""
                    },
                    "ingredients": {
                        "type": "string",
                        "description": "ユーザーが持っている食材。カンマ区切り。例: \"鶏肉,トマト,玉ねぎ\""
                    },
                    "max_time_minutes": {
                        "type": "integer",
                        "description": "調理時間の上限（分）。例: 30"
                    },
                    "servings": {
                        "type": "integer",
                        "description": "何人前か。デフォルト: 2"
                    }
                },
                "required": ["query"]
            }),
        },
    }
}

/// Generate the get_calendar_events tool definition
pub fn get_calendar_events_tool_definition() -> ToolDefinition {
    ToolDefinition {
        tool_type: "function".to_string(),
        function: FunctionDefinition {
            name: "get_calendar_events".to_string(),
            description: "Googleカレンダーから予定を取得する。ユーザーが今日や明日の予定・スケジュール・カレンダーについて質問したときに使用する。".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "tomorrow": {
                        "type": "boolean",
                        "description": "trueなら明日の予定、falseまたは省略なら今日の予定を取得する"
                    }
                },
                "required": []
            }),
        },
    }
}

/// Perform tool call detection in the first LLM call (non-streaming)
pub fn chat_first_round(
    client: &Client,
    endpoint: &str,
    model: &str,
    messages: Vec<ChatMessage>,
    tools: Vec<ToolDefinition>,
) -> Result<FirstRoundResult> {
    #[derive(Serialize)]
    struct ChatRequestWithTools {
        model: String,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDefinition>,
        stream: bool,
    }

    let request = ChatRequestWithTools {
        model: model.to_string(),
        messages,
        tools,
        stream: false,
    };

    let url = format!("{}/api/chat", endpoint);
    let response = client.post(&url).json(&request).send()?;

    if !response.status().is_success() {
        anyhow::bail!("Ollama API error: status code {}", response.status());
    }

    let chat_response: ChatResponse = response.json()?;

    if let Some(tool_calls) = chat_response.message.tool_calls {
        if !tool_calls.is_empty() {
            info!(
                "LLM requested tool call: {}",
                tool_calls
                    .iter()
                    .map(|tc| tc.function.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            return Ok(FirstRoundResult::ToolCallRequested {
                assistant_message: ChatMessageWithTools {
                    role: "assistant".to_string(),
                    content: chat_response.message.content,
                    tool_calls: Some(tool_calls.clone()),
                },
                tool_calls,
            });
        }
    }

    Ok(FirstRoundResult::DirectResponse(
        chat_response.message.content,
    ))
}

/// Build a recipe search query from the search_recipe tool arguments
fn build_recipe_query(args: &serde_json::Value) -> Result<(String, i64)> {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("search_recipe: query argument not found"))?;

    let ingredients = args.get("ingredients").and_then(|v| v.as_str());
    let max_time = args.get("max_time_minutes").and_then(|v| v.as_i64());
    let servings = args.get("servings").and_then(|v| v.as_i64()).unwrap_or(2);

    let mut search_query = String::new();

    if let Some(ing) = ingredients {
        search_query.push_str(&format!("{} を使った ", ing));
    }

    search_query.push_str(query);
    search_query.push_str(" レシピ");

    if let Some(minutes) = max_time {
        search_query.push_str(&format!(" 時短 {}分以内", minutes));
    }

    Ok((search_query, servings))
}

/// Format recipe search results as structured JSON for the LLM
fn format_recipe_results(raw_results: &str, search_query: &str, servings: i64) -> String {
    // Parse the raw search results into structured entries
    let mut results = Vec::new();
    for line in raw_results.lines() {
        // Skip header lines (e.g., "「...」の検索結果:")
        if !line.contains("出典:") {
            continue;
        }
        // Format: "1. Title — Description (出典: URL)"
        let parts: Vec<&str> = line.splitn(2, ". ").collect();
        if parts.len() < 2 {
            continue;
        }
        let rest = parts[1];
        // Split by " — " to get title and remainder
        let (title, desc_url) = match rest.find(" — ") {
            Some(pos) => (&rest[..pos], &rest[pos + 5..]),
            None => (rest, ""),
        };
        // Extract URL from "(出典: URL)"
        let (snippet, url) = if let Some(src_pos) = desc_url.rfind("(出典: ") {
            let snippet = desc_url[..src_pos].trim();
            let url = desc_url[src_pos + 10..].trim_end_matches(')');
            (snippet, url)
        } else {
            (desc_url, "")
        };

        results.push(serde_json::json!({
            "title": title,
            "url": url,
            "snippet": snippet
        }));
    }

    let response = serde_json::json!({
        "results": results,
        "search_query": search_query,
        "servings": servings,
        "instruction": "上記の検索結果をもとに、ユーザーにレシピを提案してください。材料と手順を簡潔にまとめ、音声で聞いて分かりやすい形で伝えてください。手順は5ステップ以内に要約してください。"
    });

    response.to_string()
}

/// Execute a tool call and return the text result
pub fn execute_tool_call(
    tool_call: &ToolCall,
    web_search: Option<&WebSearchClient>,
    recipe: Option<&RecipeClient>,
    calendar: Option<&Arc<Mutex<CalendarClient>>>,
) -> Result<String> {
    match tool_call.function.name.as_str() {
        "web_search" => {
            let query = tool_call
                .function
                .arguments
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("web_search: query argument not found"))?;
            match web_search {
                Some(client) => client.search(query),
                None => {
                    Ok("Web検索が設定されていません。手持ちの知識で回答してください。".to_string())
                }
            }
        }
        "search_recipe" => {
            let args = &tool_call.function.arguments;
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("search_recipe: query argument not found"))?;
            let ingredients = args.get("ingredients").and_then(|v| v.as_str());
            let max_time = args.get("max_time_minutes").and_then(|v| v.as_i64());
            let servings = args.get("servings").and_then(|v| v.as_i64()).unwrap_or(2);

            // Prefer the dedicated Rakuten Recipe client
            if let Some(client) = recipe {
                info!("Recipe search via Rakuten Recipe API: \"{}\"", query);
                return client.search(query, ingredients, max_time, servings);
            }

            // Fall back to general web search
            let (search_query, servings_fb) = build_recipe_query(args)?;
            info!("Recipe search via web search fallback: \"{}\"", search_query);
            match web_search {
                Some(client) => {
                    let raw_results = client.search(&search_query)?;
                    Ok(format_recipe_results(&raw_results, &search_query, servings_fb))
                }
                None => Ok(
                    "レシピ検索が設定されていません。手持ちの知識でレシピを提案してください。"
                        .to_string(),
                ),
            }
        }
        "get_calendar_events" => {
            let tomorrow = tool_call
                .function
                .arguments
                .get("tomorrow")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            match calendar {
                Some(cal) => {
                    let mut client = cal.lock().map_err(|e| anyhow::anyhow!("Calendar lock error: {}", e))?;
                    if !client.is_authenticated() {
                        info!("Google Calendar not authenticated — starting OAuth flow");
                        client.authenticate()?;
                    }
                    client.fetch_events_text(tomorrow)
                }
                None => Ok("カレンダー機能が設定されていません。手持ちの知識で回答してください。".to_string()),
            }
        }
        other => {
            anyhow::bail!("Unknown tool: {}", other);
        }
    }
}
