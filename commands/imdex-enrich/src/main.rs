/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像の欠損した物体情報を補間するコマンド。
//!

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;

use imdex_core::cli::CommonArgs;
use imdex_core::config;
use imdex_core::logging::RunLogger;

use imdex_update::run_enrich;

///
/// 画像の欠損した物体情報を補間する。
///
#[derive(Parser)]
#[command(name = "imdex-enrich", version)]
struct Args {
    ///
    /// 共通オプション。
    ///
    #[command(flatten)]
    common: CommonArgs,
}

///
/// コマンドライン引数を解析して画像の欠損した物体情報を補間する。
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
/// 物体情報を補間する処理を実行する。
///
/// # 引数
/// * `args` - 解析済みのコマンドライン引数。
/// * `logger` - コマンド終了まで保持する共通ロガー。
///
/// # 戻り値
/// 補間が完了すれば Ok、または設定と処理のエラー。
///
fn run(args: Args, logger: &mut RunLogger) -> Result<()> {
    let config = config::load(args.common.config(), args.common.root())?;
    run_enrich(config, logger)
}
