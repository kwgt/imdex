/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 選択した REST プロバイダを使って JPEG のメタ情報を生成する。
//!

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use async_openai::Client;
use async_openai::config::Config;
use async_openai::error::OpenAIError;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

mod enrichment;
pub(crate) use enrichment::{missing_fields, needs_enrichment};

/// 初回の画像解析で要求する情報の範囲。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, clap::ValueEnum)]
pub enum PromptMode {
    /// タグ、要約、物体名、推定個数と矩形を求める。
    #[default]
    Full,
    /// タグ、要約、物体名と推定個数を求める。
    Normal,
    /// タグと要約を求める。
    Restricted,
}

///
/// LLM が JPEG から抽出したメタ情報。
///
pub(crate) struct VisualMetadata {
    ///
    /// 撮影対象に分類されたタグ。
    ///
    pub(crate) subject_tags: Vec<String>,
    ///
    /// 背景や配置など撮影状況に分類されたタグ。
    ///
    pub(crate) scene_tags: Vec<String>,
    ///
    /// 要約の空白を整えた非空の本文。
    ///
    pub(crate) summary: String,
    ///
    /// 画像解析に指定した出力言語。
    ///
    pub(crate) summary_language: String,
    ///
    /// 採用可能な物体情報。モデルが返さない場合は欠損。
    ///
    pub(crate) objects: Option<Vec<DetectedObject>>,
}

///
/// 画像中に見える物体について、モデルから採用した情報。
///
#[derive(Deserialize, Serialize)]
pub(crate) struct DetectedObject {
    ///
    /// 物体の表示名。
    ///
    pub(crate) name: String,
    ///
    /// 画像の中に見える個数。推定できた場合のみ。
    ///
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) count: Option<u64>,
    ///
    /// 左上原点、0〜1000 の [左, 上, 右, 下] の矩形。
    ///
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) boxes: Option<Vec<[f64; 4]>>,
}

///
/// 画像解析の OpenAI 互換クライアントと出力条件。
///
pub(crate) struct VisionClient {
    ///
    /// 設定したローカル LLM の API クライアント。
    ///
    client: Client<Endpoint>,
    ///
    /// 接続先で使用する画像解析モデル ID。
    ///
    model: String,
    ///
    /// モデルに渡す出力言語の指定。
    ///
    language: String,
}

impl VisionClient {
    ///
    /// 明示した接続先・モデル・言語でクライアントを作る。
    /// # 引数
    /// * `provider` - 設定の LLM プロバイダ ID。
    /// * `base_url` - Chat Completions API の基点。
    /// * `model` - プロバイダに登録した画像解析モデル ID。
    /// * `language` - 出力言語。
    /// * `api_key` - 認証が必要なときのアプリケーション専用キー。
    /// # 戻り値
    /// クライアント、または未対応の設定や初期化のエラー。
    ///
    pub(crate) fn new(
        provider: &str,
        base_url: &str,
        model: &str,
        language: &str,
        api_key: Option<String>,
    ) -> Result<Self> {
        /*
         * 明示された互換 API の設定だけでクライアントを構成する。
         */
        ensure!(provider == "openai-compatible", "未対応の LLM プロバイダです");
        ensure!(!model.is_empty(), "llm.model にモデル ID を指定してください");
        ensure!(!language.is_empty(), "llm.output_language を指定してください");
        let endpoint = Endpoint::new(base_url, api_key)?;
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("LLM の HTTP クライアントを初期化できません")?;
        let client = Client::with_config(endpoint).with_http_client(http);
        Ok(Self { client, model: model.into(), language: language.into() })
    }

    ///
    /// JPEG を含む Chat Completions リクエストから情報を抽出する。
    /// # 概要
    /// 検証済みの画像付き要求形式を用い、返却内容をアプリ側で検査する。
    /// # 引数
    /// * `jpeg` - 他の抽出処理と共有する入力 JPEG バイト列。
    /// * `mode` - 初回の画像解析モード。
    /// * `retried` - 再照会した場合に真にする。
    /// # 戻り値
    /// 検査済みのメタ情報、または通信・応答形式のエラー。
    ///
    pub(crate) async fn analyze(
        &self,
        jpeg: &[u8],
        mode: PromptMode,
        retried: &mut bool,
    ) -> Result<VisualMetadata> {
        /*
         * 初回の要求を検証し、構文と空要約の失敗だけを再試行する。
         */
        let image = format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg));
        *retried = false;
        let content = self.complete(&image, &prompt(&self.language, mode)).await?;
        let (mut metadata, used_mode) = match parse_analysis(&content, &self.language) {
            Ok(metadata) => (metadata, mode),
            Err(error @ (AnalysisError::InvalidJson
                | AnalysisError::EmptySummary)) => {
                let retry_mode = match mode {
                    PromptMode::Full => PromptMode::Normal,
                    mode => mode,
                };
                log::warn!("{error}。画像解析を再試行します");
                *retried = true;
                let context = "画像解析の再試行に失敗しました";
                let content = self.complete(&image, &prompt(&self.language, retry_mode))
                    .await.context(context)?;
                (parse_analysis(&content, &self.language).context(context)?, retry_mode)
            }
            Err(error) => return Err(error.into()),
        };

        /*
         * 要求した範囲の物体情報を採用する。
         */
        match used_mode {
            PromptMode::Full => {}
            PromptMode::Normal => {
                for object in metadata.objects.iter_mut().flatten() {
                    object.boxes = None;
                }
            }
            PromptMode::Restricted => metadata.objects = None,
        }
        Ok(metadata)
    }

    ///
    /// 画像付きリクエストを1回送り、応答のテキストを取得する。
    /// # 概要
    /// HTTP 応答から正常に終了した候補の本文を取り出す。
    /// # 引数
    /// * `image` - JPEG を格納した data URL。
    /// * `instruction` - 画像解析に渡す指示。
    /// # 戻り値
    /// 応答テキスト、または通信・応答形式のエラー。
    ///
    async fn complete(
        &self,
        image: &str,
        instruction: &str,
    ) -> Result<String> {
        /*
         * 画像と、出力言語・タグの分類・JSON の形式を同時に送る。
         */
        let request = json!({
            "model": &self.model,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": instruction},
                    {"type": "image_url", "image_url": {"url": image}},
                ],
            }],
            "stream": false,
            "temperature": 0,
        });
        let reply: Completion = self.client.chat().create_byot(&request)
            .await.map_err(completion_error)?;

        /*
         * 途中終了や内容のない応答を除き、登録するフィールドを検査する。
         */
        let choice = reply.choices.into_iter().next()
            .context("画像解析の応答が空です")?;
        ensure!(
            matches!(choice.finish_reason.as_deref(), None | Some("stop")),
            "画像解析の応答が最後まで生成されませんでした"
        );
        choice.message.content
            .context("画像解析の応答にテキストがありません")
    }
}

///
/// 画像解析 LLM の API 基点を検証する。
/// # 引数
/// * `base_url` - 設定に保存する、または設定から取得した API 基点。
/// # 戻り値
/// 検証済みの HTTP(S) URL、または URL の形式エラー。
///
pub fn parse_llm_base_url(base_url: &str) -> Result<Url> {
    let url = Url::parse(base_url).context("llm.base_url が不正です")?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            && url.username().is_empty() && url.password().is_none()
            && url.query().is_none() && url.fragment().is_none(),
        "llm.base_url に HTTP(S) の API 基点を指定してください"
    );
    Ok(url)
}

///
/// API 基点と認証ヘッダーを明示する SDK 用の設定。
///
struct Endpoint {
    ///
    /// チャットのパスを追加する前の入力済み基点。
    ///
    base: String,
    ///
    /// SDK の Config に渡す任意のキー。
    ///
    key: SecretString,
    ///
    /// 検査済みの認証ヘッダー。無認証のときは空。
    ///
    headers: HeaderMap,
}

impl Endpoint {
    ///
    /// 画像付きリクエストの基点と任意の認証を確定する。
    /// # 引数
    /// * `base_url` - 設定で指定した API 基点。
    /// * `api_key` - 任意のアプリケーション専用キー。
    /// # 戻り値
    /// 検証済み設定、または URL や認証のエラー。
    ///
    fn new(base_url: &str, api_key: Option<String>) -> Result<Self> {
        /*
         * 設定で指定された HTTP(S) の基点だけを使う。
         */
        let url = parse_llm_base_url(base_url)?;

        /*
         * 設定済みの場合だけ Bearer 認証を使う。
         */
        let key = api_key.unwrap_or_default();
        let mut headers = HeaderMap::new();
        if !key.is_empty() {
            let mut value = HeaderValue::from_str(&format!("Bearer {key}"))
                .context("IMDEX_LLM_API_KEY の形式が不正です")?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        let base = url.as_str().trim_end_matches('/').to_string();
        Ok(Self { base, key: key.into(), headers })
    }
}

impl Config for Endpoint {
    ///
    /// 認証を指定した場合の HTTP ヘッダーを返す。
    /// # 戻り値
    /// API 呼び出しに付与するヘッダー。
    ///
    fn headers(&self) -> HeaderMap {
        self.headers.clone()
    }

    ///
    /// 基点に SDK が指定した API の相対パスを追加する。
    /// # 引数
    /// * `path` - SDK によるスラッシュ付き API パス。
    /// # 戻り値
    /// HTTP 要求の URL。
    ///
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    ///
    /// SDK に共通クエリを渡す。
    /// # 戻り値
    /// 空のクエリ一覧。
    ///
    fn query(&self) -> Vec<(&str, &str)> {
        Vec::new()
    }

    ///
    /// 共通の API 基点を返す。
    /// # 戻り値
    /// 設定で指定された URL。
    ///
    fn api_base(&self) -> &str {
        &self.base
    }

    ///
    /// SDK に認証キーを返す。
    /// # 戻り値
    /// 取得済みのキー。無認証の場合は空。
    ///
    fn api_key(&self) -> &SecretString {
        &self.key
    }
}

///
/// 互換 API の画像解析応答で使用するフィールド。
///
#[derive(Deserialize)]
struct Completion {
    ///
    /// モデルの応答候補。
    ///
    choices: Vec<Choice>,
}

///
/// 画像を解析した結果の候補。
///
#[derive(Deserialize)]
struct Choice {
    ///
    /// 応答が終わった理由。
    ///
    finish_reason: Option<String>,
    ///
    /// 応答の本文を含むメッセージ。
    ///
    message: Message,
}

///
/// 互換 API が返した本文。
///
#[derive(Deserialize)]
struct Message {
    ///
    /// モデルが生成した JSON テキスト。
    ///
    content: Option<String>,
}

///
/// JSON テキストを読み込む際に型を確認する主要フィールド。
///
#[derive(Deserialize)]
struct Analysis {
    ///
    /// 撮影対象タグの文字列配列。
    ///
    subject_tags: Vec<String>,
    ///
    /// 撮影状況タグの文字列配列。
    ///
    scene_tags: Vec<String>,
    ///
    /// 要約の本文。
    ///
    summary: String,
    ///
    /// 任意の物体情報。各項目は別に検査する。
    ///
    #[serde(default)]
    objects: Value,
}

///
/// 写真の可視情報を定めた JSON 形状で返すようにモデルへ指示する。
/// # 引数
/// * `language` - タグ・要約・物体名の出力言語。
/// * `mode` - 画像解析で要求する情報の範囲。
/// # 戻り値
/// 画像付き要求に含める指示。
///
fn prompt(language: &str, mode: PromptMode) -> String {
    /*
     * 要約を先頭の必須項目とし、タグの分類と出力言語を指定する。
     */
    let language = match language {
        "ja" => "日本語 (ja)",
        "en" => "English (en)",
        other => other,
    };
    let mut prompt = format!(concat!(
        "画像に実際に見える内容だけを説明してください。",
        "最初に summary を書き、写真の内容を表す一文を必ず入れてください。",
        "summary の空文字列、空白、null は禁止です。",
        "subject_tags は主な物体、scene_tags は背景や配置などの撮影状況です。",
        "物体が見える場合は撮影対象タグを1個以上返してください。",
        "{}の出力言語は {} です。",
    ), if mode == PromptMode::Restricted { "タグと要約" } else {
        "タグ、要約、物体名"
    }, language);

    /*
     * モードに応じた出力フィールドを指定する。
     */
    prompt.push_str(match mode {
        PromptMode::Full => concat!(
            "個数と矩形は推定できる場合だけ返してください。",
            "矩形は左上原点で0〜1000の [x_min,y_min,x_max,y_max] です。",
            "この順番の JSON オブジェクト1個だけを返してください。",
            r#"{"summary":"…","subject_tags":["…"],"scene_tags":["…"],"#,
            r#""objects":[{"name":"…","count":1,"boxes":[[0,0,100,100]]}]}"#,
        ),
        PromptMode::Normal => concat!(
            "objects には物体名 name と、",
            "分かる場合は正の整数の個数 count を入れてください。",
            "画像内の位置や矩形座標は出力しないでください。",
            "この順番の JSON オブジェクト1個だけを返してください。",
            r#"{"summary":"…","subject_tags":["…"],"scene_tags":["…"],"#,
            r#""objects":[{"name":"…","count":1}]}"#,
        ),
        PromptMode::Restricted => concat!(
            "物体一覧・個数・矩形の専用フィールドは出力しないでください。",
            "この順番の JSON オブジェクト1個だけを返してください。",
            r#"{"summary":"…","subject_tags":["…"],"scene_tags":["…"]}"#,
        ),
    });
    prompt
}

///
/// 構造化された画像解析応答を受理できない理由。
///
#[derive(Debug)]
enum AnalysisError {
    /// 応答本文が JSON として不正。
    InvalidJson,
    /// 応答がオブジェクトでない、または必須フィールドが不正。
    InvalidFields,
    /// 要約が空、または空白のみ。
    EmptySummary,
}

impl fmt::Display for AnalysisError {
    ///
    /// 応答本文を含まない診断を出力する。
    /// # 引数
    /// * `f` - 診断の出力先。
    /// # 戻り値
    /// 診断の出力結果。
    ///
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidJson => "画像解析の JSON の構文が不正です",
            Self::InvalidFields => "画像解析の JSON の構造が不正です",
            Self::EmptySummary => "画像解析の要約が空です",
        })
    }
}

impl std::error::Error for AnalysisError {}

///
/// 構造化応答の必須フィールドと任意の物体情報を検査する。
/// # 引数
/// * `content` - 画像解析のテキスト応答。
/// * `language` - 応答で指定した出力言語。
/// # 戻り値
/// 登録する情報、または必須フィールド・形式のエラー。
///
fn parse_analysis(
    content: &str,
    language: &str,
) -> std::result::Result<VisualMetadata, AnalysisError> {
    /*
     * JSON オブジェクト1個を受け付ける。単一のコードフェンスも扱う。
     */
    let content = strip_fence(content);
    let raw: Analysis = serde_json::from_str(content).map_err(|error| {
        if error.is_syntax() || error.is_eof()
            || serde_json::from_str::<Value>(content).is_err()
        {
            AnalysisError::InvalidJson
        } else {
            AnalysisError::InvalidFields
        }
    })?;
    if !content.trim_start().starts_with('{') {
        return Err(AnalysisError::InvalidFields);
    }
    let summary = raw.summary.trim();
    if summary.is_empty() {
        return Err(AnalysisError::EmptySummary);
    }

    /*
     * 任意フィールドの不正値は除き、利用できるものだけを保持する。
     */
    let objects = validated_array(&raw.objects, object);
    Ok(VisualMetadata {
        subject_tags: tags(raw.subject_tags),
        scene_tags: tags(raw.scene_tags),
        summary: summary.to_string(),
        summary_language: language.to_string(),
        objects,
    })
}

/// JSON 本文から単一のコードフェンスを外す。
fn strip_fence(content: &str) -> &str {
    let content = content.trim();
    content.strip_prefix("```json\n")
        .or_else(|| content.strip_prefix("```\n"))
        .and_then(|content| content.strip_suffix("```"))
        .unwrap_or(content)
}

/// 空配列を保持し、非空配列の全要素が不正なら欠損とする。
fn validated_array<T>(
    value: &Value,
    parse: impl Fn(&Value) -> Option<T>,
) -> Option<Vec<T>> {
    let supplied = value.as_array()?;
    let valid: Vec<_> = supplied.iter().filter_map(parse).collect();
    (supplied.is_empty() || !valid.is_empty()).then_some(valid)
}

///
/// 同じ分類にある空白タグと重複を取り除く。
/// # 引数
/// * `raw` - モデル応答のタグ配列。
/// # 戻り値
/// トリム後の非空タグ。出現順を維持する。
///
fn tags(raw: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    raw.into_iter().filter_map(|tag| {
        let tag = tag.trim();
        (!tag.is_empty() && seen.insert(tag.to_owned())).then(|| tag.to_owned())
    }).collect()
}

///
/// 物体名と、妥当な個数・矩形だけを返す。
/// # 引数
/// * `value` - 画像解析結果の物体1件。
/// # 戻り値
/// 物体名を持つ情報。物体名が無効なら None。
///
fn object(value: &Value) -> Option<DetectedObject> {
    let name = value.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let boxes = value.get("boxes").and_then(|value| validated_array(value, bounds));
    Some(DetectedObject {
        name: name.to_string(),
        count: positive_count(value),
        boxes,
    })
}

/// 有効な推定個数を応答から取得する。
fn positive_count(value: &Value) -> Option<u64> {
    value.get("count").and_then(Value::as_u64).filter(|n| *n > 0)
}

///
/// 画像中の範囲に収まる面積のある矩形を読み取る。
/// # 引数
/// * `value` - 左、上、右、下の座標配列。
/// # 戻り値
/// 0〜1000 の座標で示す正規化矩形。無効な場合は None。
///
fn bounds(value: &Value) -> Option<[f64; 4]> {
    let [left, top, right, bottom] = value.as_array()?.as_slice() else {
        return None;
    };
    let [left, top, right, bottom] = [
        left.as_f64()?, top.as_f64()?, right.as_f64()?, bottom.as_f64()?,
    ];
    let values = [left, top, right, bottom];
    (left < right && top < bottom
        && values.iter().all(|n| (0.0..=1000.0).contains(n)))
        .then_some(values)
}

///
/// リクエスト本体や応答本文を含まない診断に変換する。
/// # 引数
/// * `error` - SDK が返したエラー。
/// # 戻り値
/// 通信・HTTP ステータス・応答形式を区別した診断。
///
fn completion_error(error: OpenAIError) -> anyhow::Error {
    match error {
        OpenAIError::ApiError(response) => {
            anyhow!("画像解析 API の HTTP エラー: {}", response.status_code)
        }
        OpenAIError::Reqwest(error) if error.is_timeout() => {
            anyhow!("画像解析 API の応答がタイムアウトしました")
        }
        OpenAIError::Reqwest(error) if error.is_connect() => {
            anyhow!("画像解析 API に接続できません")
        }
        OpenAIError::Reqwest(error) if error.is_decode() => {
            anyhow!("画像解析 API の応答をデコードできません")
        }
        OpenAIError::Reqwest(error) if error.is_body() => {
            anyhow!("画像解析 API の応答本文を読み取れません")
        }
        OpenAIError::Reqwest(error) if error.is_request() => {
            anyhow!("画像解析 API のリクエスト送信または応答受信に失敗しました")
        }
        OpenAIError::Reqwest(_) => {
            anyhow!("画像解析 API の HTTP 通信に失敗しました")
        }
        OpenAIError::JSONDeserialize(_, _) => {
            anyhow!("画像解析 API の応答形式が不正です")
        }
        _ => anyhow!("画像解析 API の呼び出しに失敗しました"),
    }
}
