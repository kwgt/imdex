/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像メタ情報を更新するコマンド。
//!

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;

use imdex_core::cli::CommonArgs;
use imdex_core::config;
use imdex_core::logging::RunLogger;

use imdex_update::{PromptMode, run_update};

///
/// 画像メタ情報を更新する。
///
#[derive(Parser)]
#[command(name = "imdex-update", version)]
struct Args {
    ///
    /// 共通オプション。
    ///
    #[command(flatten)]
    common: CommonArgs,
    /// 初回に画像解析で要求する情報の範囲。
    #[arg(long, value_enum, value_name = "MODE")]
    prompt_mode: Option<PromptMode>,
}

///
/// コマンドライン引数を解析して画像メタ情報を更新する。
///
/// # 戻り値
/// コマンドの終了コード。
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
/// メタ情報を更新する処理を実行する。
///
/// # 引数
/// * `args` - 解析済みのコマンドライン引数。
/// * `logger` - コマンド終了まで保持する共通ロガー。
///
/// # 戻り値
/// 更新が完了すれば Ok、または設定と処理のエラー。
///
fn run(args: Args, logger: &mut RunLogger) -> Result<()> {
    let config = config::load(args.common.config(), args.common.root())?;
    run_update(config, args.prompt_mode, logger)
}
