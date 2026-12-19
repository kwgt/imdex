/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 管理ディレクトリの変更を監視するコマンド。
//!

use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;

use imdex_core::cli::CommonArgs;
use imdex_core::{config, logging::RunLogger};

mod events;
mod watch;
#[cfg(windows)]
mod windows_service;

///
/// 管理ディレクトリの変更を監視する。
///
#[derive(Parser)]
#[command(name = "imdex-watch", version)]
struct Args {
    ///
    /// 共通オプション。
    ///
    #[command(flatten)]
    common: CommonArgs,
    /// Windows サービス制御マネージャーから監視を起動する。
    #[cfg(windows)]
    #[arg(long)]
    win_service: bool,
}

///
/// コマンドライン引数を解析して管理ディレクトリの変更を監視する。
///
/// # 戻り値
/// コマンドの終了コード。
///
fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::args_os().skip(1).take_while(|arg| arg != "--")
        .any(|arg| arg == "--win-service")
    {
        return windows_service::dispatch();
    }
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
/// ディレクトリを監視する処理を実行する。
///
/// # 引数
/// * `args` - 解析済みのコマンドライン引数。
/// * `logger` - 終了時まで保持するロガー。
///
/// # 戻り値
/// 正常停止した場合は Ok、監視を継続できなければエラー。
///
fn run(args: Args, logger: &mut RunLogger) -> Result<()> {
    let config = config::load(args.common.target())?;
    let stop = watch::stop_signal()?;
    watch::run(&config.root, logger, &stop, None)
}
