/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像メタ情報の手動操作を実行する。
//!

use std::fmt::Display;
use std::io::{self, Write};
use std::process::ExitCode;

use anyhow::Result;
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};

use imdex::{run_enrich, run_update};
use imdex_core::{config, logging::RunLogger, path_output};

mod cli;
mod image;
mod init;
mod scan;
mod search;
mod vector;

use cli::{Args, Command, SearchArgs};
use search::Search;
use vector::Query;

///
/// 引数を解析し、実行結果を終了コードに変換する。
/// # 戻り値
/// コマンドの終了コード。
///
fn main() -> ExitCode {
    /*
     * 実行前に検索でのログオプションを検査する。
     */
    let args = Args::parse();
    let is_search = matches!(args.command, Command::Search(_));
    if is_search && args.log_tee {
        argument_error(&["search"], "--log-tee は検索では指定できません");
    }
    let mut logger = RunLogger::new(args.log_level, args.log_tee);

    /*
     * 各操作の結果を既存の診断形式で表示する。
     */
    match run(args.command, &mut logger, args.log_tee) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if is_search {
                let message = format!("{err:#}");
                eprintln!("error: {}", path_output::diagnostic(&message));
            } else {
                logger.error(&err);
            }
            ExitCode::FAILURE
        }
    }
}

///
/// 指定された手動操作を既存の処理へつなぐ。
/// # 引数
/// * `command` - 解析済みの手動操作。
/// * `logger` - 終了まで保持する共通ロガー。
/// * `log_tee` - 標準出力へのログ複製の指定。
/// # 戻り値
/// 操作の結果、または設定・処理のエラー。
///
fn run(
    command: Command,
    logger: &mut RunLogger,
    log_tee: bool,
) -> Result<()> {
    /*
     * 初期化と検索は固有の順序で設定を解決する。
     */
    match command {
        Command::Init(args) => init::run(args, logger),
        Command::Scan(args) => {
            let config = config::load(args.target())?;
            scan::run(&config.root, logger)
        }
        Command::Update(args) => {
            let config = config::load(args.common.target())?;
            let interval = args.interval.map(|seconds| {
                seconds.try_into().expect("--interval には2つの値が必要です")
            });
            run_update(config, args.prompt_mode, interval, logger)
        }
        Command::Enrich(args) => {
            let config = config::load(args.target())?;
            run_enrich(config, logger)
        }
        Command::Search(args) => run_search(&args),
        Command::Image(command) => image::run(command, log_tee),
    }
}

///
/// 検索条件を検査し、該当画像のパスを標準出力へ書き出す。
/// # 概要
/// 引数の誤りを設定・DB の読み込みより先に診断する。
/// # 引数
/// * `args` - 解析済みの検索引数。
/// # 戻り値
/// 検索結果を出力できた場合は Ok、実行失敗時はエラー。
///
fn run_search(args: &SearchArgs) -> Result<()> {
    /*
     * 条件の形式を検査し、実行に使う設定と照会形式を解決する。
     */
    let search = match Search::parse(args) {
        Ok(search) => search,
        Err(err) => argument_error(&["search"], format_args!("{err:#}")),
    };
    let config = config::load(args.common.target())?;
    let query = args.semantic.as_deref().map(Query::Text)
        .or_else(|| args.similar_image.as_deref().map(Query::Image));
    let paths = search.execute(&config, query)?;

    /*
     * パスを表示形式にして、指定の区切りで書き出す。
     */
    let delimiter = if args.null { b'\0' } else { b'\n' };
    let mut output = io::stdout().lock();
    for path in paths {
        output.write_all(path_output::path_bytes(&path).as_ref())?;
        output.write_all(&[delimiter])?;
    }
    output.flush()?;
    Ok(())
}

///
/// コマンドの使用法とともに引数エラーを出す。
/// # 引数
/// * `path` - トップレベルから対象までのサブコマンド名。
/// * `message` - 引数の誤りを説明する診断。
/// # 戻り値
/// 終了コード 2 で終了するため、戻らない。
///
fn argument_error(path: &[&str], message: impl Display) -> ! {
    let mut cli = Args::command();
    cli.build();
    let mut command = &mut cli;
    for name in path {
        command = command.find_subcommand_mut(name)
            .expect("指定したサブコマンドが定義されている");
    }
    command.error(ErrorKind::ValueValidation, message).exit()
}
