/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 管理ディレクトリを走査するコマンド。
//!

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;

use imdex_core::cli::CommonArgs;
use imdex_core::config;
use imdex_core::logging::RunLogger;

mod scan;

///
/// 管理ディレクトリを走査する。
///
#[derive(Parser)]
#[command(name = "imdex-scan", version)]
struct Args {
    ///
    /// 共通オプション。
    ///
    #[command(flatten)]
    common: CommonArgs,
}

///
/// コマンドライン引数を解析して管理ディレクトリを走査する。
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
/// ディレクトリを走査する処理を実行する。
///
/// # 引数
/// * `args` - 解析済みのコマンドライン引数。
/// * `logger` - 実行終了まで保持するロガー。
///
/// # 戻り値
/// 走査と状態の確定が成功すれば Ok。
///
fn run(args: Args, logger: &mut RunLogger) -> Result<()> {
    let config = config::load(args.common.config(), args.common.root())?;
    scan::run(&config.root, logger)
}
