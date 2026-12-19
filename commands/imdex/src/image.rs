/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像コマンドの検証とスキップ設定の出力を行う。
//!

use std::io::{self, Write};

use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;

use imdex::image_skip::{self, Change, Setting};
use imdex::photo::Photo;
use imdex_core::config;

use crate::argument_error;
use crate::cli::{ImageCommand, SkipCommand, SkipListArgs, SkipPhotoArgs};

///
/// 引数を検証し、画像コマンドを実行する。
/// # 概要
/// 引数エラーを先に診断し、操作ごとにカタログを解決する。
/// # 引数
/// * `command` - 解析済みの画像コマンド。
/// * `log_tee` - 標準出力へのログ複製の指定。
/// # 戻り値
/// 実行結果。引数エラーは終了コード2で終了する。
///
pub(super) fn run(command: ImageCommand, log_tee: bool) -> Result<()> {
    let ImageCommand::Skip(command) = command;
    match command {
        /* 理由を検証してから設定または解除する。 */
        SkipCommand::Set(args) => {
            let reason = args.reason.as_deref();
            if reason.is_some_and(|reason| reason.trim().is_empty()) {
                argument_error(&["image", "skip", "set"],
                    "--reason は空白だけにできません");
            }
            change(args.target, "set", Change::Set(reason))
        }
        SkipCommand::Clear(args) => change(args, "clear", Change::Clear),
        /* 一覧の標準出力は一覧結果専用とする。 */
        SkipCommand::List(args) => {
            if log_tee {
                argument_error(&["image", "skip", "list"],
                    "--log-tee はスキップ一覧では指定できません");
            }
            list(args)
        }
    }
}

///
/// 設定・解除する画像とカタログを解決する。
/// # 引数
/// * `args` - 画像とカタログの指定。
/// * `operation` - 引数エラー診断で表示する操作名。
/// * `change` - 設定または解除。
/// # 戻り値
/// 設定・解除の結果。画像指定の構文エラーは終了コード2で終了する。
///
fn change(args: SkipPhotoArgs, operation: &str, change: Change<'_>) -> Result<()> {
    let photo = Photo::parse(&args.photo, "--photo", "画像").unwrap_or_else(|err| {
        argument_error(&["image", "skip", operation], format_args!("{err:#}"))
    });
    let config = config::load(args.common.target())?;
    image_skip::change(&config.root, &photo, change)
}

///
/// 有効なスキップ設定の一覧を標準出力に書く。
/// # 引数
/// * `args` - カタログと表示形式の指定。
/// # 戻り値
/// 一覧の取得と出力の結果。
///
fn list(args: SkipListArgs) -> Result<()> {
    /* 設定がない場合は見出しも出さない。 */
    let config = config::load(args.common.target())?;
    let settings = image_skip::list(&config.root)?;
    if settings.is_empty() {
        return Ok(());
    }
    /* 指定された形式で現在のパスと理由を表示する。 */
    let mut output = io::stdout().lock();
    if args.format.is_some() {
        for setting in settings {
            json_line(&mut output, setting)?;
        }
    } else {
        writeln!(output, "ファイル ID | 世代 | 相対パス | 理由")?;
        for setting in settings {
            let path = match std::str::from_utf8(&setting.relative_path) {
                Ok(path) => table_cell(path),
                Err(_) => format!(
                    "Base64({})", STANDARD.encode(&setting.relative_path),
                ),
            };
            let reason = table_cell(setting.reason.as_deref().unwrap_or_default());
            writeln!(
                output, "{} | {} | {path} | {reason}",
                setting.file_id, setting.generation,
            )?;
        }
    }
    output.flush()?;
    Ok(())
}

///
/// 端末の制御文字と列区切りを表のセル内でエスケープする。
/// # 引数
/// * `text` - セルに表示する値。
/// # 戻り値
/// 1行のセルに表示できる文字列。
///
fn table_cell(text: &str) -> String {
    text.escape_debug().to_string().replace('|', "\\|")
}

///
/// 設定を JSON Lines の1行として出力する。
/// # 引数
/// * `output` - 出力先。
/// * `setting` - 現行世代の設定。
/// # 戻り値
/// 1行の書き出し結果。
///
fn json_line(output: &mut impl Write, setting: Setting) -> Result<()> {
    let path = std::str::from_utf8(&setting.relative_path).ok();
    let mut row = json!({
        "file_id": setting.file_id,
        "generation": setting.generation,
        "relative_path": path,
        "reason": setting.reason,
    });
    if path.is_none() {
        row["relative_path_base64"] =
            json!(STANDARD.encode(&setting.relative_path));
    }
    writeln!(output, "{row}")?;
    Ok(())
}
