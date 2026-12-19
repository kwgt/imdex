/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像付き要求と構造化された画像解析応答を検証する。
//!

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use super::{PromptMode, VisionClient, parse_analysis};

///
/// 任意の物体属性を検査し、タグの分類と要約を保持することを確認する。
/// # 注記
/// 重複タグ、空白タグ、無効な矩形・個数・項目と有効な項目を混在させる。
/// # 戻り値
/// 応答の読み込みまたはテスト結果のシリアル化エラー。
///
#[test]
fn accepts_optional_object_attributes_and_requires_a_summary() -> Result<()> {
    /*
     * 有効な情報と欠損・不正値が混在する応答を検査する。
     */
    let raw = json!({
        "subject_tags": [" 赤 ", "赤", "", "四角形"],
        "scene_tags": ["赤"],
        "summary": " 四角形が見える。 ",
        "objects": [
            {"name": " 四角形 ", "count": 1, "boxes": [
                [0.0, 2, 19.5, 50], [0, 2, 0, 50], [-10, 2, 20, 50],
                [0, 2, 10, 1001], ["0", 2, 10, 50],
            ]},
            {"name": "円", "count": -2, "boxes": "invalid"},
            {"name": " "}, false,
        ],
    });
    let analysis = parse_analysis(&format!("```json\n{raw}\n```"), "ja")?;
    assert_eq!(analysis.subject_tags, ["赤", "四角形"]);
    assert_eq!(analysis.scene_tags, ["赤"]);
    assert_eq!(analysis.summary, "四角形が見える。");
    assert_eq!(analysis.summary_language, "ja");
    assert_eq!(serde_json::to_value(analysis.objects)?, json!([
        {"name": "四角形", "count": 1, "boxes": [[0.0, 2.0, 19.5, 50.0]]},
        {"name": "円"},
    ]));

    /*
     * 空のタグ配列だけは許容し、必須の要約や型が不正ならエラーにする。
     */
    let valid = r#"{"subject_tags":[],"scene_tags":[],"summary":"A tree."}"#;
    let analysis = parse_analysis(valid, "en")?;
    assert!(analysis.subject_tags.is_empty() && analysis.scene_tags.is_empty());
    assert!(analysis.objects.is_none());
    for invalid in [
        r#"{"subject_tags":[],"scene_tags":[]}"#,
        r#"{"subject_tags":[],"scene_tags":[],"summary":" \t "}"#,
        r#"{"subject_tags":[1],"scene_tags":[],"summary":"tree"}"#,
        r#"[[], [], "tree"]"#,
        "not JSON",
    ] {
        assert!(parse_analysis(invalid, "ja").is_err());
    }
    Ok(())
}

///
/// 製品 SDK が JPEG・言語・モデル・必要時の認証を送ることを確認する。
/// # 注記
/// ローカルの試験用 HTTP サーバーで、無認証と Bearer 認証を受信する。
/// # 戻り値
/// 通信、応答、試験サーバーのエラー。
///
#[test]
fn sends_a_jpeg_to_the_configured_openai_compatible_endpoint() -> Result<()> {
    /*
     * 2通りの出力言語と認証状態の要求を受け付ける。
     */
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/v1/", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        let modes = [("日本語", None), ("English", Some("test-key"))];
        for (language, auth) in modes {
            let (stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(stream);
            let (path, authorization, request) = read_request(&mut reader)?;
            assert_eq!(path, "POST /v1/chat/completions HTTP/1.1");
            assert_eq!(authorization, auth.map(|key| format!("Bearer {key}")));
            assert_eq!(request["model"], "vision-test");
            assert_eq!(request["stream"], false);
            let message = &request["messages"][0]["content"];
            let prompt = message[0]["text"].as_str()
                .context("指示がありません")?;
            assert!(prompt.contains(language));
            assert!(prompt.contains("最初に summary"));
            assert!(prompt.contains("\"boxes\""));
            assert_eq!(
                message[1]["image_url"]["url"],
                "data:image/jpeg;base64,/9j/2Q=="
            );
            let content = json!({"summary":"a tree",
                "subject_tags": ["tree"], "scene_tags": [],
                "objects": [{"name": "tree", "boxes": [[1, 2, 3, 4]]}],
            }).to_string();
            write_completion(reader.get_mut(), &content)?;
        }
        Ok(())
    });

    /*
     * 実際の製品クライアントから試験サーバーへ画像付き要求を送信する。
     */
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()?;
    for (language, key) in [("ja", None), ("en", Some("test-key".into()))] {
        let client = VisionClient::new(
            "openai-compatible", &url, "vision-test", language, key,
        )?;
        let mut retried = false;
        let metadata = runtime.block_on(
            client.analyze(b"\xff\xd8\xff\xd9", PromptMode::Full, &mut retried),
        )?;
        assert!(!retried);
        assert_eq!(metadata.summary, "a tree");
        assert_eq!(metadata.summary_language, language);
        assert_eq!(metadata.objects.context("物体情報がありません")?[0].boxes,
            Some(vec![[1.0, 2.0, 3.0, 4.0]]));
    }
    server.join().map_err(|_| anyhow!("HTTP 試験サーバーが失敗しました"))?
}

///
/// 対象の応答だけが矩形なしで再試行され、最終結果が保持されることを検証する。
/// # 概要
/// 同じクライアントで複数の入力の応答を確認する。
/// # 注記
/// 構文破損・空要約・再試行後の破損・必須項目不足・HTTP 400 を返す。
/// # 戻り値
/// 試験通信、応答、シリアル化の結果。
///
#[test]
fn retries_only_invalid_json_and_empty_summary_once() -> Result<()> {
    /*
     * 破損した矩形と空要約を返し、再試行では矩形の指示が消えるか確認する。
     */
    const BROKEN: &str = r#"{"summary":"木", "subject_tags":[],
        "scene_tags":[], "objects":[{"name":"木","boxes":[[0,1,2,3]}]}"#;
    const EMPTY: &str = r#"{"summary":" ", "subject_tags":[],"scene_tags":[]}"#;
    const RECOVERED: &str = r#"{"summary":"木が見える","subject_tags":["木"],
        "scene_tags":[],"objects":[{"name":"木","count":1,"boxes":[[0,1,2,3]]}]}"#;
    const BAD_FIELDS: &str = r#"{"summary":"木", "subject_tags":[]}"#;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        /*
         * 各要求の種類と順序を確認し、試験用の応答を返す。
         */
        use PromptMode::{Full, Normal, Restricted};
        for (mode, response) in [
            (Full, Some(BROKEN)), (Normal, Some(RECOVERED)),
            (Full, Some(EMPTY)), (Normal, Some(RECOVERED)),
            (Normal, Some(RECOVERED)), (Normal, Some(EMPTY)),
            (Normal, Some(RECOVERED)), (Restricted, Some(RECOVERED)),
            (Restricted, Some(EMPTY)), (Restricted, Some(RECOVERED)),
            (Full, Some(EMPTY)), (Normal, Some(BROKEN)),
            (Full, Some(BAD_FIELDS)), (Full, None),
        ] {
            let (stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(stream);
            let (_, _, request) = read_request(&mut reader)?;
            let prompt = request["messages"][0]["content"][0]["text"].as_str()
                .context("指示がありません")?;
            assert_eq!(prompt.contains("\"boxes\""), mode == Full);
            assert_eq!(prompt.contains("\"objects\""), mode != Restricted);
            assert_eq!(request["messages"][0]["content"][1]["image_url"]["url"],
                "data:image/jpeg;base64,/9j/2Q==");
            match response {
                Some(content) => write_completion(reader.get_mut(), content)?,
                None => {
                    let body = r#"{"error":{"message":"private"}}"#;
                    write!(reader.get_mut(), "HTTP/1.1 400 Bad Request\r\n\
                        Content-Length: {}\r\nContent-Type: application/json\r\n\
                        Connection: close\r\n\r\n{body}", body.len())?;
                }
            }
        }
        Ok(())
    });

    /*
     * 成功時に矩形を保存しないことと、失敗診断の内容を検査する。
     */
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()?;
    let client = VisionClient::new(
        "openai-compatible", &url, "vision-test", "ja", None,
    )?;
    let jpeg = b"\xff\xd8\xff\xd9";
    use PromptMode::{Full, Normal, Restricted};
    for (mode, expected_retry) in [
        (Full, true), (Full, true), (Normal, false), (Normal, true),
        (Restricted, false), (Restricted, true),
    ] {
        let mut retried = false;
        let metadata = runtime.block_on(
            client.analyze(jpeg, mode, &mut retried),
        )?;
        assert_eq!(retried, expected_retry);
        assert_eq!(metadata.summary, "木が見える");
        if mode == Restricted {
            assert!(metadata.objects.is_none());
        } else {
            assert_eq!(serde_json::to_value(metadata.objects)?,
                json!([{"name":"木","count":1}]));
        }
    }
    for (expected, expected_retry) in [
        ("再試行に失敗", true), ("JSON の構造が不正", false),
        ("400 Bad Request", false),
    ] {
        let mut retried = false;
        let error = runtime.block_on(client.analyze(jpeg, Full, &mut retried))
            .err().context("失敗の応答が受理されました")?;
        assert_eq!(retried, expected_retry);
        let diagnostic = format!("{error:#}");
        assert!(diagnostic.contains(expected), "{diagnostic}");
        assert!(!diagnostic.contains("private"));
    }
    server.join().map_err(|_| anyhow!("HTTP 試験サーバーが失敗しました"))?
}

///
/// 解析本文を Chat Completions の成功応答で返す。
/// # 引数
/// * `stream` - HTTP 応答の書き込み先。
/// * `content` - モデルが返した解析本文。
/// # 戻り値
/// HTTP 応答の書き込み結果。
///
fn write_completion(stream: &mut impl Write, content: &str) -> Result<()> {
    let body = json!({"choices": [{"finish_reason": "stop",
        "message": {"content": content}}]}).to_string();
    write!(stream, "HTTP/1.1 200 OK\r\n\
           Content-Length: {}\r\nContent-Type: application/json\r\n\
           Connection: close\r\n\r\n{body}", body.len())?;
    Ok(())
}

///
/// 試験サーバーが受け取った要求行、認証、JSON 本体を読む。
/// # 引数
/// * `reader` - クライアントから接続された TCP ストリーム。
/// # 戻り値
/// 要求行、任意の認証ヘッダーと JSON 本体。
///
fn read_request(
    reader: &mut impl BufRead,
) -> Result<(String, Option<String>, Value)> {
    /*
     * 要求行と必要なヘッダーを読み取る。
     */
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut content_length = 0;
    let mut authorization = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse()?;
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(value.trim().to_string());
            }
        }
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body)?;
    Ok((request_line.trim_end().to_string(), authorization,
        serde_json::from_slice(&body)?))
}

///
/// 明示的な空配列と不正値を除いて空になった配列を区別する。
/// # 注記
/// 物体リストと矩形の両方で、空・未取得のシリアル化を確かめる。
/// # 戻り値
/// 応答の検証またはシリアル化の結果。
///
#[test]
fn preserves_only_explicit_empty_arrays() -> Result<()> {
    let source = |objects: Value| json!({
        "summary": "木が見える",
        "subject_tags": [],
        "scene_tags": [],
        "objects": objects,
    }).to_string();
    let invalid = parse_analysis(&source(json!([{"name":""}])), "ja")?;
    assert!(invalid.objects.is_none());
    let empty = parse_analysis(&source(json!([])), "ja")?;
    assert_eq!(serde_json::to_value(empty.objects)?, json!([]));

    let partial = parse_analysis(&source(json!([
        {"name":"木", "boxes":[]},
        {"name":"葉", "boxes":[[1, 2, 1, 4]]},
        {"name":"根"},
    ])), "ja")?;
    assert_eq!(serde_json::to_value(partial.objects)?, json!([
        {"name":"木", "boxes":[]}, {"name":"葉"}, {"name":"根"},
    ]));
    Ok(())
}

///
/// 補間には full の初回プロンプトを使い、有効な物体リストを選ぶ。
/// # 注記
/// 固定応答のサーバーに全体照会を4回行い、リストあり、空配列、
/// 記載なし、壊れた JSON を確認する。
/// # 戻り値
/// 試験用 HTTP サーバーとの通信結果。
///
#[test]
fn enrichment_requires_a_full_response_without_fallback() -> Result<()> {
    const BODY: &str = r#"{"summary":"木","subject_tags":[],"scene_tags":[]"#;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        /*
         * 毎回同じ full の指示を受け、応答の物体リストだけを変える。
         */
        for suffix in [
            r#","objects":[{"name":"木","count":1,"boxes":[[0,0,30,40]]}]}"#,
            r#","objects":[]}"#,
            "}",
            "",
        ] {
            let (stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(stream);
            let (_, _, request) = read_request(&mut reader)?;
            assert_eq!(request["messages"][0]["content"][0]["text"],
                       super::prompt("ja", PromptMode::Full));
            write_completion(reader.get_mut(), &format!("{BODY}{suffix}"))?;
        }
        Ok(())
    });

    /*
     * full の成功時は空配列も採用し、応答不正時は失敗を返す。
     */
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()?;
    let client = VisionClient::new(
        "openai-compatible", &url, "vision-test", "ja", None,
    )?;
    let jpeg = b"\xff\xd8\xff\xd9";
    let objects = runtime.block_on(client.enrich(jpeg))?;
    assert_eq!(serde_json::to_value(objects)?, json!([
        {"name":"木","count":1,"boxes":[[0.0,0.0,30.0,40.0]]}
    ]));
    assert!(runtime.block_on(client.enrich(jpeg))?.is_empty());
    assert!(runtime.block_on(client.enrich(jpeg)).is_err());
    assert!(runtime.block_on(client.enrich(jpeg)).is_err());
    server.join().map_err(|_| anyhow!("HTTP 試験サーバーが失敗しました"))?
}
