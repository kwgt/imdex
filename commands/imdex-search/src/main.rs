/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像メタ情報を検索するコマンド。
//!

use std::ffi::OsString;
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::error::ErrorKind;
use clap::{ArgAction, ArgGroup, CommandFactory, Parser};

use imdex_core::cli::CommonArgs;
use imdex_core::config;

mod search;
mod vector;

use search::Search;
use vector::Query;

///
/// 画像メタ情報を検索する。
///
#[derive(Parser)]
#[command(name = "imdex-search", version)]
#[command(group(
    ArgGroup::new("condition").required(true).multiple(true).args([
        "tag", "date_from", "date_to", "place", "near_photo", "query",
        "similar_image",
    ])
))]
#[command(group(
    ArgGroup::new("query_mode").args(["full_text", "semantic"])
))]
struct Args {
    ///
    /// 共通オプション。
    ///
    #[command(flatten)]
    common: CommonArgs,
    ///
    /// 一致させるタグ。複数指定した場合はすべてに一致する。
    ///
    #[arg(long, value_name = "TAG")]
    tag: Vec<String>,
    ///
    /// 撮影日の下限。指定日を範囲に含める。
    ///
    #[arg(long, value_name = "YYYY-MM-DD")]
    date_from: Option<String>,
    ///
    /// 撮影日の上限。指定日を範囲に含める。
    ///
    #[arg(long, value_name = "YYYY-MM-DD")]
    date_to: Option<String>,
    ///
    /// 登録済みの撮影地名に照合する正規表現。
    ///
    #[arg(long, value_name = "REGEX")]
    place: Option<String>,
    ///
    /// 基準写真の ID またはパスと半径。半径の既定値は 1 km。
    ///
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 1..=2,
        value_names = ["PHOTO", "KM"]
    )]
    near_photo: Vec<OsString>,
    ///
    /// 全文検索または意味検索に使う検索文。
    ///
    #[arg(value_name = "QUERY", requires = "query_mode")]
    query: Option<String>,
    ///
    /// 検索文を使って要約を全文検索する。
    ///
    #[arg(long, requires = "query", conflicts_with = "similar_image")]
    full_text: bool,
    ///
    /// 検索文を使って要約を意味検索する。
    ///
    #[arg(long, requires = "query", conflicts_with = "similar_image")]
    semantic: bool,
    ///
    /// 類似検索の入力にする JPEG ファイル。
    ///
    #[arg(long, value_name = "FILE")]
    similar_image: Option<PathBuf>,
    ///
    /// 最大取得件数。
    ///
    #[arg(long, value_name = "N")]
    limit: Option<NonZeroUsize>,
    ///
    /// パスの区切りに NUL を使う。
    ///
    #[arg(long)]
    null: bool,
}

impl Args {
    ///
    /// 基準写真に続けて指定された半径を取り出す。
    ///
    /// # 戻り値
    /// 半径（km）。省略時は 1 km、不正値の場合は None。
    ///
    fn radius(&self) -> Option<f64> {
        let Some(radius) = self.near_photo.get(1) else {
            return Some(1.0);
        };
        radius
            .to_str()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    }
}

///
/// コマンドライン引数を解析して検索処理を実行する。
///
/// # 戻り値
/// コマンドの終了コード。
///
fn main() -> ExitCode {
    /*
     * DB を開く前にコマンドライン引数を検査する。
     */
    let args = Args::parse();
    let search = match Search::parse(&args) {
        Ok(search) => search,
        Err(err) => Args::command()
            .error(ErrorKind::ValueValidation, format!("{err:#}"))
            .exit(),
    };

    /*
     * 検索の実行結果を終了コードに変換する。
     */
    match run(&args, search) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

///
/// メタ情報を検索する処理を実行する。
///
/// # 引数
/// * `args` - 解析済みのコマンドライン引数。
/// * `search` - 検査済みの検索条件。
///
/// # 戻り値
/// 正常に出力できた場合は Ok、設定・検索・出力の失敗はエラー。
///
fn run(args: &Args, search: Search<'_>) -> Result<()> {
    let config = config::load(args.common.config(), args.common.root())?;
    let query = args
        .query
        .as_deref()
        .filter(|_| args.semantic)
        .map(Query::Text)
        .or_else(|| args.similar_image.as_deref().map(Query::Image));
    let paths = search.execute(&config, query)?;
    let delimiter = if args.null { b'\0' } else { b'\n' };
    let mut output = io::stdout().lock();
    for path in paths {
        output.write_all(path.as_os_str().as_encoded_bytes())?;
        output.write_all(&[delimiter])?;
    }
    output.flush()?;
    Ok(())
}
