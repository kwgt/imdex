/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 管理ルートの DB と設定ファイルを用意する。
//!

use std::fs;
use std::io::{self, Write};

use anyhow::{Context, Result, ensure};

use imdex::parse_llm_base_url;
use imdex_core::logging::RunLogger;
use imdex_core::{config, db, path_output};

use crate::cli::InitArgs;

mod settings;

/// 接続先を省略したときに設定ファイルへ保存する API 基点 URL。
pub(super) const DEFAULT_LLM_BASE_URL: &str = "http://127.0.0.1:13305/v1";

///
/// 初期化時の接続先を検証し、保存する API 基点 URL を決める。
/// # 引数
/// * `address` - ホスト名、IP アドレス、または HTTP(S) URL。
/// # 戻り値
/// 設定ファイルに保存する URL、または入力形式のエラー。
///
fn resolve_base_url(address: &str) -> Result<String> {
    /*
     * URL の解析時に省略・置換され得る文字と空の入力を拒否する。
     */
    ensure!(
        !address.is_empty() && !address.contains('\\')
            && !address.chars().any(|c| c.is_control() || c.is_whitespace()),
        "接続先の形式が不正です"
    );

    /*
     * 完全な URL はそのまま使い、ホスト指定には既定値を補う。
     */
    let base_url = if let Some((_, rest)) = address.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        ensure!(
            !authority.is_empty() && !authority.contains('@')
                && !authority.ends_with(':'),
            "API 基点 URL のホストまたはポートの指定が不正です"
        );
        address.to_owned()
    } else {
        ensure!(
            !address.contains(['/', '@', '?', '#']) && !address.ends_with(':'),
            "ホスト名、IP アドレス、または HTTP(S) URL を指定してください"
        );
        let port_part = address.rsplit_once(']')
            .map_or(address, |(_, suffix)| suffix);
        let port = if port_part.contains(':') { "" } else { ":13305" };
        format!("http://{address}{port}/v1")
    };
    parse_llm_base_url(&base_url)?;
    Ok(base_url)
}

///
/// 設定を事前確認し、DB を準備してから設定を書き込む。
/// # 引数
/// * `args` - 解析済みの CLI 引数。
/// * `logger` - 実行終了まで保持するロガー。
/// # 戻り値
/// 初期化が完了すれば Ok。
///
pub(super) fn run(args: InitArgs, logger: &mut RunLogger) -> Result<()> {
    /*
     * 管理ルート、LLM 接続先、設定の作成先を確認する。
     */
    let root = fs::canonicalize(&args.root).with_context(|| {
        format!("管理ルートを解決できません: {}", args.root.display())
    })?;
    ensure!(
        root.is_dir(),
        "管理ルートはディレクトリで指定してください: {}",
        root.display()
    );
    let base_url = resolve_base_url(&args.llm_provider)
        .context("--llm-provider の指定が不正です")?;
    let destination = config::output_path(args.config_output.as_deref())?;
    let target = settings::prepare(
        &destination, &root, &base_url, args.overwrite,
    )?;

    /*
     * DB を先に確定し、後から設定を公開する。
     */
    fs::create_dir_all(root.join(".imdex"))
        .context("DB の作業領域を作成できません")?;
    logger.start(&root, "imdex-init");
    log::info!("初期化を開始します: {}", root.display());
    match db::initialize(&root)? {
        db::Initialization::Created => log::info!("DB を初期化しました"),
        db::Initialization::Reused => log::info!("既存 DB を再利用しました"),
    }
    let path = target.path().to_owned();
    match target.publish(&root, args.overwrite)? {
        settings::Publication::Created => {
            log::info!("設定ファイルを作成しました: {}", path.display());
        }
        settings::Publication::Replaced => {
            log::info!("設定ファイルを上書きしました: {}", path.display());
        }
    }
    log::info!("初期化が完了しました: {}", root.display());

    /*
     * 公開が成功した設定のパスを標準出力へ書き出す。
     */
    let mut output = io::stdout().lock();
    output.write_all("設定ファイル \"".as_bytes())?;
    output.write_all(path_output::path_bytes(&path).as_ref())?;
    output.write_all("\" を作成しました".as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}
