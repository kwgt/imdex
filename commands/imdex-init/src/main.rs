/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 管理ルートの DB と共通設定を用意する。
//!

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::Parser;

use imdex_core::logging::RunLogger;
use imdex_core::{config, db};

mod settings;

///
/// 管理ルートの初期化に使用するオプション。
///
#[derive(Parser)]
#[command(name = "imdex-init", version)]
struct Args {
    ///
    /// 管理する既存の画像ディレクトリ。
    ///
    #[arg(value_name = "DIR")]
    root: PathBuf,
    ///
    /// 作成する共通設定ファイル。
    ///
    #[arg(short = 'c', long, value_name = "FILE")]
    config: Option<PathBuf>,
    ///
    /// 既存の共通設定を全体置換する。LLM 等の設定値も置き換わる。
    ///
    #[arg(long)]
    overwrite: bool,
}

///
/// 管理ルートの初期化を実行する。
/// # 戻り値
/// CLI の終了コード。
///
fn main() -> ExitCode {
    let mut logger = RunLogger::default();
    match run(Args::parse(), &mut logger) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            logger.error(&err);
            ExitCode::FAILURE
        }
    }
}

///
/// 設定を事前確認し、DB を準備してから設定を書き込む。
/// # 引数
/// * `args` - 解析済みの CLI 引数。
/// * `logger` - 実行終了まで保持するロガー。
/// # 戻り値
/// 初期化が完了すれば Ok。
///
fn run(args: Args, logger: &mut RunLogger) -> Result<()> {
    /*
     * 管理ルートと設定の作成先を確認する。
     */
    let root = fs::canonicalize(&args.root).with_context(|| {
        format!("管理ルートを解決できません: {}", args.root.display())
    })?;
    ensure!(
        root.is_dir(),
        "管理ルートはディレクトリで指定してください: {}",
        root.display()
    );
    let destination = config::output_path(args.config.as_deref())?;
    let target = settings::prepare(&destination, &root, args.overwrite)?;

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
            log::info!("共通設定を作成しました: {}", path.display());
        }
        settings::Publication::Replaced => {
            log::info!("共通設定を上書きしました: {}", path.display());
        }
    }
    log::info!("初期化が完了しました: {}", root.display());
    Ok(())
}
