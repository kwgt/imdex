/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 初期化 CLI の共通設定出力を確認する。
//!

use std::fs;
use std::process::Command;

use anyhow::Result;
use tempfile::tempdir;
use toml::Table;

use imdex_core::embedding_profile::{IMAGE, SUMMARY};

///
/// 接続先に応じた設定内容と、公開したファイルの絶対パスを確認する。
/// # 注記
/// ログを無効にして接続先の指定形式ごとに初期化し、生成した TOML と
/// 標準出力を照合する。
/// # 戻り値
/// テストの実行結果。
///
#[test]
fn init_writes_commented_config_and_prints_path() -> Result<()> {
    let cases = [
        (None, "http://127.0.0.1:13305/v1"),
        (Some("lemonade-host"), "http://lemonade-host:13305/v1"),
        (Some("lemonade-host:80"), "http://lemonade-host:80/v1"),
        (Some("[::1]"), "http://[::1]:13305/v1"),
        (Some("[::1]:8080"), "http://[::1]:8080/v1"),
        (Some("https://llm.example.com/api/v2/"),
            "https://llm.example.com/api/v2/"),
    ];
    for (provider, expected_url) in cases {
        /*
         * 相対パスで初期化し、出力を確認する。
         */
        let dir = tempdir()?;
        let photos = dir.path().join("写真");
        fs::create_dir(&photos)?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_imdex"));
        command.current_dir(dir.path())
            .args(["--log-level", "off", "init", "--config-output"])
            .args(["settings/config.toml", "写真"])
            .env("IMDEX_LLM_BASE_URL", "http://ignored.example.com/v1");
        if let Some(provider) = provider {
            command.args(["--llm-provider", provider]);
        }
        let output = command.output()?;
        assert!(output.status.success(), "{output:?}");
        let config_file = dir.path().join("settings/config.toml");
        let config_path = config_file.canonicalize()?;
        let display_path = config_path.display().to_string();
        #[cfg(windows)]
        let display_path = match config_path.components().next() {
            Some(std::path::Component::Prefix(prefix)) => match prefix.kind() {
                std::path::Prefix::VerbatimDisk(_) => {
                    display_path.trim_start_matches(r"\\?\").to_owned()
                }
                std::path::Prefix::VerbatimUNC(_, _) => {
                    format!(r"\\{}", display_path.trim_start_matches(r"\\?\UNC\"))
                }
                _ => display_path,
            },
            _ => display_path,
        };
        assert_eq!(
            String::from_utf8(output.stdout)?,
            format!("設定ファイル \"{display_path}\" を作成しました\n"),
        );
        assert!(photos.join(".imdex/database.sqlite3").is_file());

        /*
         * コメントと TOML に保存された値を確認する。
         */
        let contents = fs::read_to_string(config_file)?;
        assert!(contents.starts_with("#\n# カタログ情報\n#\n[catalog]\n\n"));
        assert!(contents.contains("# 管理対象とするディレクトリのパス\nroot = "));
        assert!(contents.contains("# model = \"gemma4-it-e4b-FLM\""));
        let config: Table = contents.parse()?;
        let root = photos.canonicalize()?;
        assert_eq!(config["catalog"]["root"].as_str(), root.to_str());
        let llm = &config["llm"];
        assert_eq!(llm["provider"].as_str(), Some("openai-compatible"));
        assert_eq!(llm["model"].as_str(), Some("qwen3vl-it-4b-FLM"));
        assert_eq!(llm["base_url"].as_str(), Some(expected_url));
        assert_eq!(llm["output_language"].as_str(), Some("ja"));
        assert_eq!(llm["max_image_pixels"].as_integer(), Some(500_000));
        assert_eq!(llm["prompt_mode"].as_str(), Some("normal"));
        assert_eq!(llm["max_concurrent_requests"].as_integer(), Some(1));
        for (key, profile) in [("image_model", IMAGE), ("text_model", SUMMARY)] {
            let model = &config["embedding"][key];
            assert_eq!(model["name"].as_str(), Some(profile.model_id));
            assert_eq!(model["rev"].as_str(), Some(profile.revision.as_ref()));
        }
        let interval = &config["update"]["interval"];
        assert_eq!(interval["work"].as_integer(), Some(300));
        assert_eq!(interval["rest"].as_integer(), Some(30));
        assert!(contents.contains("SSD が過熱しない環境や HDD では不要"));
    }
    Ok(())
}

///
/// 不正な接続先を指定した場合は初期化に着手する前に失敗する。
/// # 注記
/// 不正な指定を複数与えて、診断と作業領域・設定の不在を確認する。
/// # 戻り値
/// テストの実行結果。
///
#[test]
fn init_rejects_invalid_provider_before_writing_files() -> Result<()> {
    let dir = tempdir()?;
    let photos = dir.path().join("photos");
    fs::create_dir(&photos)?;

    /*
     * 不正な指定を実行し、診断と副作用の有無を確かめる。
     */
    for provider in [
        "", "host:", "host:65536", "host/path", "https:///host",
        "ftp://host", "https://user@host", "https://@host",
        "https://host/v1?q=x", "https://host/v1#fragment",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_imdex"))
            .current_dir(dir.path())
            .args(["init", "--config-output", "config.toml"])
            .args(["--llm-provider", provider, "photos"])
            .output()?;
        assert!(!output.status.success(), "{provider:?}: {output:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr)
            .contains("--llm-provider"));
        assert!(!photos.join(".imdex").exists());
        assert!(!dir.path().join("config.toml").exists());
    }
    Ok(())
}
