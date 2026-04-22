# Smart Speaker 仕様書

## 1. 概要

Rust + Tauri 製のローカル動作型スマートスピーカー。ウェイクワード検出、音声認識（STT）、LLM応答生成、音声合成（TTS）を統合し、ストリーミングパイプラインにより低遅延な音声応答を実現する。外部アプリ連携（天気・ニュース・家計簿・カレンダー・Web検索・音楽再生）は LLM の Tool Calling 経由で呼び出される。

## 2. システムアーキテクチャ

### 2.1 処理フロー

```
マイク常時キャプチャ（リングバッファ）
       │
       ▼
Rustpotter ウェイクワード検出（フレーム単位ループ）
       │ 検出
       ▼
音声録音（VADによる発話終了検出）
       │
       ▼
Whisper STT（テキスト化）
       │
       ▼
RAGコンテキスト取得（有効時）
       │
       ▼
Ollama /api/chat （Tool Calling）
       │
       ├─ ツール呼び出し要求 → 該当アプリ実行 → 結果を注入して再問い合わせ
       │
       └─ 直接応答 → ストリーミングパイプライン
                      │
          ┌────────────┼────────────┐
          ▼            ▼            ▼
      LLMスレッド   TTSスレッド   メインスレッド
      (Ollama)    (VOICEVOX)    (rodio再生)
          │            │            │
     NDJSON解析    文→WAV合成    WAVキュー再生
     → 文分割      → audio_tx    → Sink追加
     → sentence_tx                → 再生完了待ち
```

### 2.2 スレッドモデル

| スレッド | 役割 | 通信 |
|---------|------|------|
| メインスレッド | 初期化、イベントループ、音声再生キュー管理 | audio_rx → Sink |
| LLMスレッド | Ollama ストリーミング応答 → 文分割 | sentence_tx |
| TTSスレッド | VOICEVOX 音声合成 | sentence_rx → audio_tx |
| GUIコマンドスレッド | Tauri からの制御コマンド受信 | gui_rx → 各種状態反映 |

スレッド間通信は `std::sync::mpsc` チャネルを使用。

### 2.3 モジュール構成

```
src-tauri/src/
├── main.rs                      # エントリポイント、初期化、メインループ
├── config.rs                    # 設定読み込み・バリデーション、TOML部分更新
├── audio/
│   ├── mod.rs
│   ├── capture.rs               # マイク入力（リングバッファ、リサンプリング、VAD）
│   ├── playback.rs              # スピーカー出力（rodio）
│   ├── ring_buffer.rs           # リングバッファ実装
│   └── vad.rs                   # 音声区間検出（VAD）
├── wakeword/
│   ├── mod.rs
│   └── detector.rs              # Rustpotter連携、前処理パイプライン
├── stt/
│   ├── mod.rs
│   ├── whisper.rs               # whisper.cpp連携、VAD前処理、CUDA/Flash-Attn対応
│   └── model_downloader.rs      # Whisperモデル自動ダウンロード
├── llm/
│   ├── mod.rs
│   ├── ollama.rs                # Ollama API連携（/api/generate ストリーミング）
│   └── tool_call.rs             # Ollama Tool Calling（/api/chat）・ツール定義
├── tts/
│   ├── mod.rs
│   └── voicevox.rs              # VOICEVOX API連携
├── rag/
│   ├── mod.rs                   # RAGエンジン（インデックス、検索、保存）
│   ├── embedder.rs              # Ollama埋め込みAPI連携
│   └── store.rs                 # ベクトルストア（インメモリ＋JSONL永続化）
├── apps/
│   ├── mod.rs
│   ├── household_budget.rs      # 家計簿アプリHTTPクライアント
│   ├── news_feeder.rs           # ニュースフィーダーHTTPクライアント
│   ├── weather.rs               # 気象庁API（JMA）クライアント
│   ├── calendar.rs              # Google Calendar（OAuth2）クライアント
│   └── web_search.rs            # Brave Search APIクライアント
├── music/
│   ├── mod.rs
│   ├── player.rs                # 統合音楽プレイヤー（ダッキング含む）
│   ├── local.rs                 # ローカルファイル再生
│   └── spotify.rs               # Spotify OAuth (PKCE) 連携
├── timer/
│   └── mod.rs                   # タイマー管理（複数同時）
├── pipeline/
│   ├── mod.rs                   # Intent enum（Tool Calling化により実質無効）
│   ├── sentence_splitter.rs     # 日本語文境界検出
│   └── streaming.rs             # ストリーミングパイプライン実装
└── gui/
    ├── mod.rs
    ├── commands.rs              # Tauri commands（設定取得/更新、起動制御）
    └── state.rs                 # 共有状態・GuiCommand定義・ConfigSnapshot
```

フロントエンド（`ui/`）は HTML + CSS + Vanilla JS で構成され、Tauri IPC 経由でバックエンドを制御する。

## 3. コンポーネント仕様

### 3.1 音声キャプチャ (`audio/capture.rs`)

マイクからの常時音声キャプチャを管理する。

**初期化パラメータ:**

| パラメータ | 型 | 説明 |
|-----------|-----|------|
| target_sample_rate | u32 | 目標サンプルレート（通常16000Hz） |
| input_gain | f32 | 入力ゲイン倍率 |
| smoothing_alpha | f32 | EMA平滑化係数 |
| relative_threshold_multiplier | f32 | ノイズフロア倍率（無音判定用） |
| calibration_duration | f32 | キャリブレーション秒数 |
| debounce_frames | usize | デバウンスフレーム数 |

**リングバッファ:**

- 容量: 96,000サンプル（48kHzで2秒分）
- ルックバック: 24,000サンプル（0.5秒分、ウェイクワード直前の音声を保持）
- 読み書き: アトミックポインタによるロックフリー実装

**リサンプリング:**

デバイスのネイティブサンプルレートから目標レートへ線形補間でリサンプリング。マルチチャネル入力はモノラルに変換。

**VAD（音声区間検出）:**

- RMSベースのエネルギー検出
- 録音開始時にノイズフロアをキャリブレーション
- 相対閾値: `ノイズフロア × multiplier`
- EMA平滑化で瞬間的なノイズを除外
- デバウンスカウンタで短い無音を無視

### 3.2 音声再生 (`audio/playback.rs`)

| メソッド | 説明 |
|---------|------|
| `new()` | デフォルト出力デバイスで初期化 |
| `create_sink()` | ストリーミング再生用のSinkを作成 |
| `play_wav(data)` | WAVデータを同期再生 |
| `play_wav_async(data)` | WAVデータを非同期再生（Sinkを返す） |

ストリーミングパイプラインでは `create_sink()` で作成した Sink に WAV セグメントを順次追加し、FIFO順序で再生する。

### 3.3 ウェイクワード検出 (`wakeword/detector.rs`)

Rustpotter 3.0 を使用したローカルウェイクワード検出。

**設定:**

| 項目 | デフォルト | 説明 |
|------|-----------|------|
| wakeword_path | "models/wakeword.rpw" | ウェイクワードモデルファイル |
| threshold | 0.35 | 検出閾値（0.0〜1.0） |
| avg_threshold | 0.15 | 平均スコア閾値 |
| min_scores | 3 | 連続検出回数 |

**前処理:** ピーク値を28,000にスケーリングして正規化。無音フレームのゲインを 0.1 倍に低減。

**ウォームアップ:** 起動後最初の約1秒（300フレーム）は検出をスキップし、誤検出を防止。

**使用禁止設定:**

以下は score=0 問題を引き起こすため使用しない:
- `detector.eager = false`
- `filters.band_pass.enabled = true`
- `filters.gain_normalizer.enabled = true`

### 3.4 音声認識 (`stt/whisper.rs`)

whisper.cpp (whisper-rs) を使用した音声テキスト変換。CUDA + Flash Attention に対応。

**前処理:**

1. VADによる無音区間の除去（フレームサイズ 320、RMS閾値 0.01、マージン 5、ギャップ 10）
2. ピーク正規化（目標: 0.9）

**認識パラメータ:** beam_size=5、patience=1.0、no_speech_prob閾値=0.6、language 設定可能。

**設定項目:**

| キー | デフォルト | 説明 |
|-----|-----------|------|
| model_path | (必須) | ggml形式モデルファイルパス |
| language | "ja" | 認識言語 |
| use_gpu | true | CUDA利用可否 |
| flash_attn | true | Flash Attention 有効化（IM2COL failed 発生時は false） |

### 3.5 Whisperモデル自動ダウンロード (`stt/model_downloader.rs`)

**対応モデル:** tiny / base / small / medium / large-v3-turbo（推奨） / large-v3

**動作:** 設定ファイルのモデルパスを確認 → 未存在なら対話的プロンプト → HuggingFaceから `.part` ファイルとしてダウンロード（10MB毎に進捗） → リネーム（アトミック）。

ダウンロード元: `https://huggingface.co/ggerganov/whisper.cpp/resolve/master/{model_name}`。既知モデル名のみ許可。

### 3.6 LLM生成 (`llm/ollama.rs`, `llm/tool_call.rs`)

Ollama APIを使用。**Tool Calling を一次経路**とし、ツール不要の応答はそのままストリーミングで流す。

**使用エンドポイント:**

| 用途 | エンドポイント | メソッド | 備考 |
|------|--------------|---------|------|
| Tool Calling 1段目 | `/api/chat` | POST | `tools` 付き・非ストリーミング |
| ストリーミング応答 | `/api/generate` | POST | NDJSON |
| 埋め込み | `/api/embed` | POST | RAG用 |
| ヘルスチェック | `/api/tags` | GET | |

**システムプロンプト合成:**

- `llm.character_file`（例: `config/characters/sakura.toml`）から `name` / `personality` / `response_rules` を読み込み、固定テンプレートに埋め込む
- `llm.base_prompt` が指定されていれば末尾に追記
- 完成したプロンプトは `LlmConfig::system_prompt`（`#[serde(skip)]`）に格納

**タイムアウト:**

| 種別 | 秒数 |
|------|------|
| 非ストリーミングリクエスト | 120秒 |
| ストリーミング接続 | 120秒（モデル初回ロード猶予） |
| ストリーミング読み取り | 無制限 |

**安全制限:**

- レスポンス最大長: 50,000文字（`MAX_RESPONSE_LENGTH`）
- 非localhostエンドポイントに対して警告ログ

**Tool Calling（`tool_call.rs`）:**

| ツール | 関数名 | 用途 |
|-------|--------|------|
| Web検索 | `web_search` | 最新情報取得（Brave Search経由） |
| レシピ検索 | `search_recipe` | 料理レシピの構造化検索 |
| その他 | 天気 / 家計簿 / ニュース / カレンダー / 音楽 / タイマー 等 | 有効な app に応じて登録 |

1段目の `/api/chat` 呼び出しで `FirstRoundResult::ToolCallRequested` が返ったら該当ツールを実行し、`tool` ロールのメッセージとして会話履歴に追加後、再度 LLM に問い合わせる。最終応答は `/api/generate` ストリーミングに流し、文分割 → TTS へ渡す。

### 3.7 音声合成 (`tts/voicevox.rs`)

VOICEVOX API を使用した2段階合成。

1. `POST /audio_query?text={text}&speaker={id}` → クエリJSON取得
2. クエリJSONの `speedScale` を設定値で上書き
3. `POST /synthesis?speaker={id}` (body: クエリJSON) → WAVバイト列

**タイムアウト:** リクエスト 60秒 / 接続 10秒

**安全制限:** WAVレスポンス最大 50MB、非localhost に対して警告。

**スタンドアロン関数:** `synthesize_with_client(client, endpoint, speaker_id, speed, text)` — ストリーミングスレッドでの使用向け（`VoicevoxTts` は `Send` を実装しない）。

### 3.8 RAG (`rag/`)

#### 3.8.1 埋め込み (`rag/embedder.rs`)

| 項目 | 値 |
|------|-----|
| APIエンドポイント | `{endpoint}/api/embed` |
| リクエスト | `{"model", "input"}` |
| レスポンス | `{"embeddings": [[...]]}` |
| 最大次元数 | 8,192 |
| デフォルトモデル | nomic-embed-text |

初回呼び出しで次元数を記録し、以降の一貫性を検証。

#### 3.8.2 ベクトルストア (`rag/store.rs`)

**永続化形式:** JSONL（1行1ドキュメント、追記書き込み）

**ドキュメント構造:**

| フィールド | 型 | 説明 |
|-----------|-----|------|
| id | String | `{doc_type}_{timestamp}` |
| doc_type | String | "knowledge" / "fact" / "conversation" |
| content | String | テキスト内容 |
| embedding | Vec\<f32\> | ベクトル表現 |
| timestamp | String | RFC3339 |
| source_file | Option\<String\> | 元ファイル名（knowledge） |
| importance | Option\<u8\> | 1-5（fact/conversation） |
| sentiment | Option\<String\> | 感情ラベル（conversation） |

**検索:** 全ドキュメントとのコサイン類似度 → 閾値フィルタ → fact は 1.2 倍ブースト → 降順ソート → top_k 件。

#### 3.8.3 RAGエンジン (`rag/mod.rs`)

**ナレッジファイル形式:** JSON配列 or 空行区切りTXT

**主要メソッド:**

| メソッド | 説明 |
|---------|------|
| `index_knowledge()` | `data/knowledge/` 内のファイルをインデックス |
| `retrieve_context(query)` | クエリに関連する文書を検索・整形 |
| `save_fact(fact)` | ユーザー指定の事実を保存 |
| `save_conversation(query, response)` | 会話をメタデータ付きで保存 |

**セキュリティ:** シンボリックリンク拒否、パス正規化、`knowledge/` ディレクトリ内制約。

### 3.9 外部アプリ連携 (`apps/`)

すべて HTTP クライアントラッパ。`PipelineClients::new(&apps_config)` で `enabled=true` のもののみ初期化される。LLM の Tool Calling から呼び出される。

| モジュール | 提供API | 備考 |
|-----------|--------|------|
| `household_budget` | ローカル家計簿アプリ（デフォルト `:8000`） | enabled フラグで切替 |
| `news_feeder` | ローカルニュースフィーダー（デフォルト `:5000`） | |
| `weather` | 気象庁（JMA）公開API | `area_code` 指定 |
| `calendar` | Google Calendar OAuth2 | `client_id` / `client_secret` 必須 |
| `web_search` | Brave Search API | `api_key` 必須、`max_results` 指定 |

### 3.10 音楽再生 (`music/`)

| ファイル | 役割 |
|---------|------|
| `player.rs` | 統合プレイヤー。ウェイクワード検出時のダッキング（音量低減 or 一時停止）を行う |
| `local.rs` | ローカル音楽ディレクトリからの再生 |
| `spotify.rs` | Spotify OAuth (PKCE) 認証と再生制御 |

### 3.11 タイマー (`timer/`)

複数の名前付きタイマーを並行管理。タイマー発火時に TTS 通知を行う。

### 3.12 パイプライン (`pipeline/`)

#### 3.12.1 意図分類 (`pipeline/mod.rs`)

**現在は無効化**。`detect_intent` は常に `Intent::Query` を返す。かつてのプレフィックスマッチング（覚えて／家計簿／ニュース／天気／タイマー／音楽 等）はすべて撤廃され、コマンド解決は LLM + Tool Calling に一元化された。`Intent` enum のバリアントは既存 match 腕のコンパイル互換のために残されているが、実行時には到達しない（`#[allow(dead_code)]`）。

#### 3.12.2 文分割 (`pipeline/sentence_splitter.rs`)

LLMのストリーミングトークンを文単位に分割する。

| 条件 | 動作 |
|------|------|
| `。` `！` `？` `!` `?` | 句点で分割 |
| `\n` | 改行で即分割 |
| `」` `』` `）` `)` | 閉じ括弧が続く場合は括弧まで含めて分割 |
| バッファ > 200文字 | `、` `,` スペースで強制分割。見つからなければ全体を出力 |

#### 3.12.3 ストリーミングパイプライン (`pipeline/streaming.rs`)

**処理フロー:**

1. RAGコンテキスト取得（有効時）→ プロンプトに付加
2. `/api/chat` でツール呼び出し判定
3. ツール要求があれば実行し、結果を履歴に差し戻して再問い合わせ
4. 最終応答は `/api/generate` のストリーミングで取得
5. 3スレッド並行処理:
   - LLMスレッド: ストリーミング応答 → 文分割 → `sentence_tx`
   - TTSスレッド: `sentence_rx` → VOICEVOX合成 → `audio_tx`
   - メインスレッド: `audio_rx` → Sinkキュー → 再生完了待ち
6. 会話を RAG に保存（有効時）

**`PipelineClients`** は LLM/TTS/各アプリ用の HTTP クライアントを保持し、`ReloadAppsConfig` コマンドで実行時に再構築可能。

**GUI 連携:** `GuiNotifier = Arc<dyn Fn(&str, bool) + Send + Sync>` コールバックで、文単位の部分応答を Tauri フロントエンドに送信（最初の文はバブル作成、以降は追記）。

**エラー処理:** TTS合成失敗・WAVデコード失敗は該当セグメントをスキップ。LLMスレッドパニックは `Result` エラーに変換。

## 4. GUI (Tauri)

### 4.1 構成

- バックエンド: `src-tauri/src/gui/`
- フロントエンド: `ui/index.html` + `ui/app.js` + `ui/style.css`
- IPC: Tauri commands（バックエンド → フロント）と Tauri events（フロント → バックエンド）

### 4.2 Tauri Commands (`gui/commands.rs`)

| コマンド | 説明 |
|---------|------|
| `get_config` | 現在の `ConfigSnapshot` を返す |
| `set_speaker_id` | 話者IDを変更 |
| `set_tts_speed` | 話速を変更 |
| `set_music_volume` | 音楽音量を変更 |
| `set_model` | LLMモデル切替 |
| `set_character` | キャラクター切替（表示名も再読込して emit） |
| `set_llm_endpoint` / `set_tts_endpoint` | エンドポイントのライブ更新 |
| `save_api_config` | `ApiConfigPayload` を受け取り、`config/settings.toml` を**行単位で部分更新**し、`ReloadAppsConfig` を送信して pipeline_clients を再構築 |
| `start_core` | コアエンジン起動（フロントからの初期化時） |

### 4.3 GuiCommand (`gui/state.rs`)

バックエンドのメインループへ送信されるコマンド列。

| バリアント | 役割 |
|-----------|------|
| `SetSpeakerId` / `SetTtsSpeed` / `SetMusicVolume` | 各パラメータのライブ変更 |
| `SetModel` / `SetCharacter` | モデル・キャラクター切替 |
| `SetLlmEndpoint` / `SetTtsEndpoint` | エンドポイント差替 |
| `ReloadAppsConfig` | `settings.toml` を再読込し `PipelineClients` を作り直す |

### 4.4 ConfigSnapshot

フロントに公開される設定スナップショット。

| フィールド | 説明 |
|-----------|------|
| `tts_speaker_id`, `tts_speed` | TTS 設定 |
| `music_volume` | 音楽音量 |
| `llm_model`, `current_character`, `character_display_name`, `characters` | LLM/キャラ |
| `user_name` | 会話画面に表示するユーザー名（`[gui]` セクション） |
| `llm_endpoint`, `tts_endpoint` | エンドポイント |
| `web_search_enabled`, `web_search_api_key` | Brave Search |
| `calendar_enabled`, `calendar_client_id`, `calendar_client_secret` | Google Calendar |
| `spotify_client_id` | Spotify |

### 4.5 TOML 部分更新 (`config::update_settings_field`)

`save_api_config` は `config/settings.toml` を全上書きせず、指定 `[section]` 配下の `key = value` 行だけを差し替える。コメントと他フィールドは保持される。文字列値は `toml_string_literal` でエスケープしてから書き込む。

## 5. 設定ファイル仕様 (`config/settings.toml`)

### 5.1 [gui]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| user_name | String | "You" | 会話画面のユーザー表示名 |

### 5.2 [audio]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| sample_rate | u32 | 16000 | サンプルレート（Hz） |
| max_record_seconds | f32 | 10 | 最大録音時間（秒） |
| silence_threshold | f32 | 0.03 | 無音検出閾値 |
| silence_duration | f32 | 1.0 | 無音継続で録音終了（秒） |
| input_gain | f32 | 1.0 | 入力ゲイン倍率 |
| smoothing_alpha | f32 | 0.1 | EMA平滑化係数 |
| relative_threshold_multiplier | f32 | 3.0 | ノイズフロア倍率 |
| calibration_duration | f32 | 0.5 | キャリブレーション秒数 |
| debounce_frames | usize | 3 | デバウンスフレーム数 |

### 5.3 [wakeword]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| wakeword_path | String | "models/wakeword.rpw" | .rpwファイル |
| threshold | f32 | 0.35 | 検出閾値 |
| avg_threshold | f32 | 0.15 | 平均スコア閾値 |
| min_scores | usize | 3 | 連続検出回数 |

### 5.4 [stt]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| model_path | String | (必須) | Whisperモデルファイルパス |
| language | String | "ja" | 認識言語 |
| use_gpu | bool | true | CUDA利用 |
| flash_attn | bool | true | Flash Attention |

### 5.5 [llm]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| endpoint | String | (必須) | Ollama エンドポイント |
| model | String | (必須) | モデル名 |
| character_file | String | "config/characters/sakura.toml" | キャラクター定義ファイル |
| base_prompt | String | "" | 共通追加プロンプト |

`system_prompt` は `character_file` と `base_prompt` から実行時に合成（設定ファイルからは読まない）。

### 5.6 [tts]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| endpoint | String | (必須) | VOICEVOX エンドポイント |
| speaker_id | i32 | (必須) | 話者ID |
| speed | f32 | (必須、0.5-2.0) | 話速 |

### 5.7 [apps.household_budget] / [apps.news_feeder]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| enabled | bool | false | 有効化 |
| endpoint | String | - | HTTPエンドポイント |

### 5.8 [apps.weather]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| enabled | bool | false | 有効化 |
| area_code | String | "130000" | 気象庁地域コード |

### 5.9 [apps.calendar]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| enabled | bool | false | 有効化 |
| client_id | String | "" | OAuth2 Client ID |
| client_secret | String | "" | OAuth2 Client Secret |
| redirect_uri | String | "http://localhost:8766/callback" | コールバックURL |

### 5.10 [apps.web_search]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| enabled | bool | false | 有効化 |
| api_key | String | "" | Brave Search API キー |
| max_results | usize | 3 | 最大結果数 |

### 5.11 [music]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| spotify_client_id | String | "" | Spotify PKCE Client ID |
| spotify_redirect_uri | String | "http://localhost:8765/callback" | |
| local_music_dir | String | "music" | ローカル音楽ディレクトリ |
| default_volume | f32 | 0.7 | デフォルト音量 |
| volume_step | f32 | 0.1 | 音量調整ステップ |
| duck_on_wakeword | bool | true | ウェイク時にダック |
| duck_volume | f32 | 0.15 | ダック時音量 |

### 5.12 [rag]

| キー | 型 | デフォルト | 説明 |
|------|-----|-----------|------|
| enabled | bool | false | RAG 有効化 |
| data_dir | String | "data" | データディレクトリ |
| embedding_model | String | "nomic-embed-text" | 埋め込みモデル |
| top_k | usize | 3 | 検索結果数 |
| similarity_threshold | f32 | 0.3 | 類似度閾値 |

### 5.13 キャラクターファイル (`config/characters/*.toml`)

| キー | 型 | 説明 |
|------|-----|------|
| name | String | キャラクター名（会話画面の表示名にも使用） |
| personality | String | 性格記述 |
| response_rules | String | 回答ルール |

付属キャラ: `sakura.toml`（明るい）/ `cool.toml`（クール）/ `genki.toml`（元気）

## 6. 外部サービスAPI

### 6.1 Ollama

| 用途 | エンドポイント | メソッド |
|------|--------------|---------|
| ツールコール判定 | `/api/chat` | POST |
| テキスト生成（ストリーミング） | `/api/generate` | POST |
| 埋め込み生成 | `/api/embed` | POST |
| ヘルスチェック・モデル一覧 | `/api/tags` | GET |

### 6.2 VOICEVOX

| 用途 | エンドポイント | メソッド |
|------|--------------|---------|
| 音声合成クエリ | `/audio_query?text={}&speaker={}` | POST |
| 音声合成 | `/synthesis?speaker={}` | POST |
| ヘルスチェック | `/version` | GET |

### 6.3 気象庁 (JMA)

`https://www.jma.go.jp/bosai/forecast/data/forecast/{area_code}.json`（公開API、認証不要）

### 6.4 Brave Search

`https://api.search.brave.com/res/v1/web/search`（`X-Subscription-Token` ヘッダで認証）

### 6.5 Google Calendar

OAuth2 (Authorization Code) → Calendar API v3。`client_id` / `client_secret` は Google Cloud Console で発行。

### 6.6 Spotify

OAuth2 PKCE フロー（client secret 不要）。Web API でプレイバック制御。

## 7. ビルド・配布

### 7.1 Feature Flags

| Feature | 説明 | ビルドコマンド |
|---------|------|--------------|
| cuda (default) | CUDA対応 Whisper + GUI | `cd src-tauri && cargo build --release` |
| (なし) | CPU専用 | `cd src-tauri && cargo build --release --no-default-features` |

> ⚠️ `src-tauri/.cargo/config.toml` の CUDA 環境変数を読み込むため、`cargo` コマンドは必ず `src-tauri/` ディレクトリで実行すること。

### 7.2 配布バリアント

| バリアント | 対象 | GPU依存 |
|-----------|------|---------|
| CPU版 | 全ユーザー | なし |
| GPU版 (CUDA) | NVIDIA GPU搭載PC | CUDA Toolkit 12.x + GPUドライバー |

### 7.3 主要依存クレート

| カテゴリ | クレート |
|---------|---------|
| フレームワーク | tauri |
| オーディオI/O | cpal |
| 音声再生 | rodio |
| ウェイクワード | rustpotter 3.0 |
| 音声認識 | whisper-rs |
| HTTP | reqwest (json, blocking) |
| シリアライズ | serde / serde_json / toml |
| 時刻 | chrono |
| エラー | anyhow / thiserror |
| ログ | log / env_logger |

## 8. セキュリティ仕様

### 8.1 ネットワーク

- 全HTTPクライアントにタイムアウト設定（接続・読み取り）
- 非localhostエンドポイントに対するセキュリティ警告
- ストリーミング接続は接続タイムアウトのみ

### 8.2 リソース制限

| 制限 | 値 | 対象 |
|------|-----|------|
| LLMレスポンス最大長 | 50,000文字 | ollama.rs, streaming.rs |
| TTS音声最大サイズ | 50MB | voicevox.rs |
| 埋め込み最大次元 | 8,192 | embedder.rs |

### 8.3 ファイルシステム

- シンボリックリンクの検出・拒否（ナレッジファイル読み込み時）
- パス正規化によるディレクトリトラバーサル防止
- 既知モデル名のみダウンロード許可

### 8.4 シークレット管理

- Brave Search API キー、Google OAuth2 シークレット等は `config/settings.toml` に保存される
- `save_api_config` は該当フィールドを行単位で書き換える
- **リポジトリにコミットしないこと**（`.gitignore` で settings.toml を除外するか、ダミー値で管理する運用を推奨）

## 9. エラー処理方針

### 9.1 初期化フェーズ（致命的）

- 音声デバイスが見つからない
- 設定ファイルのバリデーション失敗
- 外部サービス（LLM/TTS）のヘルスチェック失敗
- Whisperモデルのロード失敗

### 9.2 実行フェーズ（非致命的）

- TTS合成失敗 → 該当文をスキップ
- WAVデコード失敗 → 該当セグメントをスキップ
- RAG検索失敗 → 警告ログ、コンテキストなしで続行
- ツール呼び出し失敗 → 警告ログ、ツールなしで LLM 再問い合わせ
- 会話保存失敗 → 警告ログ、次のコマンドへ

### 9.3 エラー型一覧

| モジュール | エラー型 |
|-----------|---------|
| audio/capture | CaptureError |
| audio/playback | PlaybackError |
| stt/whisper | SttError |
| llm/ollama | LlmError |
| tts/voicevox | TtsError |

## 10. パフォーマンス特性

### 10.1 レイテンシ目安

| フェーズ | 時間 | 備考 |
|---------|------|------|
| 起動（モデルロード含む） | 3〜12秒 | Whisperモデルサイズ依存 |
| ウェイクワード検出 | リアルタイム | 常時リングバッファ処理 |
| 録音 | 発話長 + 無音待ち | 通常1〜10秒 |
| STT（Whisper推論） | 0.5〜5秒 | モデル・発話長依存 |
| LLM ツール判定 | ~1秒 | `/api/chat` 1往復 |
| LLM 最初のトークン | モデル依存 | |
| TTS（1文） | 0.5〜2秒 | 文長依存 |

### 10.2 メモリ・VRAM

| 項目 | 容量 |
|------|------|
| リングバッファ | 192KB |
| アプリ本体 | 約50MB |
| Whisper large-v3-turbo | 約3GB VRAM |
| gemma3:4b (Q4) | 約3GB VRAM |
| nomic-embed-text | 約0.3GB VRAM |

## 11. テスト

### 11.1 残存ユニットテスト

| モジュール | 対象 |
|-----------|------|
| pipeline/sentence_splitter.rs | 文境界検出（括弧、句読点、強制分割） |
| rag/mod.rs | JSON抽出、感情バリデーション、後方互換 |
| rag/store.rs | コサイン類似度の計算・エッジケース |

> Intent 分類テスト群は Tool Calling 化に伴いすべて削除済み。

### 11.2 実行

```bash
cd src-tauri && cargo test
```

E2Eテストは未整備（Ollama / VOICEVOX / 音声デバイスのモックが必要）。

## 12. 制限事項

1. **ブロッキングHTTP**: 全HTTP呼び出しが同期（async/awaitなし）
2. **インメモリベクトル検索**: 線形スキャン方式、約10,000件まで実用的
3. **単一音声**: セッション中の話者ID変更は GUI 経由で可（ただし再生中ストリームには非適用）
4. **認証なし**: ローカルエンドポイント前提
5. **Windows専用**: cpal/rodio はクロスプラットフォームだが、動作検証は Windows のみ
6. **Tool Calling はモデル依存**: Ollama 側が tool use に対応したモデル（gemma3 等）でのみ機能
