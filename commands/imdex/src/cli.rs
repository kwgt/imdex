/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 手動操作のコマンドライン引数を定義する。
//!

use std::ffi::OsString;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;

use clap::{ArgAction, ArgGroup, Args as CliArgs, Parser, Subcommand};

use imdex::PromptMode;
use imdex_core::cli::CommonArgs;

use crate::init::DEFAULT_LLM_BASE_URL;

///
/// 画像メタ情報のカタログを管理する。
///
#[derive(Parser)]
#[command(
    name = "imdex",
    version,
    propagate_version = true,
    disable_help_subcommand = true
)]
pub(super) struct Args {
    /// 通常ログのレベル。省略時は RUST_LOG または info。
    #[arg(
        long,
        global = true,
        value_name = "LEVEL",
        value_parser = ["error", "warn", "info", "debug", "trace", "off"]
    )]
    pub(super) log_level: Option<String>,
    /// 通常ログを標準出力にも出す。検索・スキップ一覧では使用不可。
    #[arg(long, global = true)]
    pub(super) log_tee: bool,
    /// 実行する手動操作。
    #[command(subcommand)]
    pub(super) command: Command,
}

///
/// 手動操作ごとの引数。
///
#[derive(Subcommand)]
pub(super) enum Command {
    /// 管理ルートと DB を初期化する。
    Init(InitArgs),
    /// 管理ディレクトリを走査する。
    Scan(CommonArgs),
    /// 画像メタ情報を更新する。
    Update(UpdateArgs),
    /// 画像の欠損した物体情報を補間する。
    Enrich(CommonArgs),
    /// 画像メタ情報を検索する。
    Search(SearchArgs),
    /// 画像を管理する。
    #[command(subcommand)]
    Image(ImageCommand),
}

///
/// 画像管理のサブコマンド。
///
#[derive(Subcommand)]
pub(super) enum ImageCommand {
    /// 現行世代のスキップ設定を管理する。
    #[command(subcommand)]
    Skip(SkipCommand),
}

///
/// スキップ設定を操作するサブコマンド。
///
#[derive(Subcommand)]
pub(super) enum SkipCommand {
    /// 指定した画像の現行世代をスキップする。
    Set(SkipSetArgs),
    /// 有効なスキップ設定を一覧表示する。
    List(SkipListArgs),
    /// 指定した画像の現行世代のスキップ設定を解除する。
    Clear(SkipPhotoArgs),
}

///
/// 画像指定と共通のカタログ指定。
///
#[derive(CliArgs)]
pub(super) struct SkipPhotoArgs {
    /// 共通のカタログ指定。
    #[command(flatten)]
    pub(super) common: CommonArgs,
    /// ファイルパスまたは id:<ファイルID>。
    #[arg(long, value_name = "PHOTO")]
    pub(super) photo: PathBuf,
}

///
/// スキップ設定と任意の理由。
///
#[derive(CliArgs)]
pub(super) struct SkipSetArgs {
    /// 画像指定と共通のカタログ指定。
    #[command(flatten)]
    pub(super) target: SkipPhotoArgs,
    /// スキップする理由。
    #[arg(long, value_name = "TEXT")]
    pub(super) reason: Option<String>,
}

///
/// 有効なスキップ設定の出力形式。
///
#[derive(CliArgs)]
pub(super) struct SkipListArgs {
    /// 共通のカタログ指定。
    #[command(flatten)]
    pub(super) common: CommonArgs,
    /// jsonl を指定すると JSON Lines を出力する。既定は表。
    #[arg(long, value_name = "FORMAT", value_parser = ["jsonl"])]
    pub(super) format: Option<String>,
}

///
/// 管理ルートの初期化に使用する引数。
///
#[derive(CliArgs)]
pub(super) struct InitArgs {
    /// 管理する既存の画像ディレクトリ。
    #[arg(value_name = "TARGET-DIR")]
    pub(super) root: PathBuf,
    /// 作成する共通設定ファイル。
    #[arg(long, value_name = "FILE")]
    pub(super) config_output: Option<PathBuf>,
    /// 画像解析 LLM の接続先。ホスト名、IP アドレス、または API 基点 URL。
    #[arg(long, value_name = "ADDRESS", default_value = DEFAULT_LLM_BASE_URL)]
    pub(super) llm_provider: String,
    /// 共通設定全体を上書きする。既存の LLM 等の値も置き換わる。
    #[arg(long)]
    pub(super) overwrite: bool,
}

///
/// 画像メタ情報の更新に使用する引数。
///
#[derive(CliArgs)]
pub(super) struct UpdateArgs {
    /// 共通のカタログ指定。
    #[command(flatten)]
    pub(super) common: CommonArgs,
    /// 初回に画像解析で要求する情報の範囲。
    #[arg(long, value_enum, value_name = "MODE")]
    pub(super) prompt_mode: Option<PromptMode>,
    /// SSD の過熱を抑えるための稼働時間と休止時間（秒）。
    #[arg(long, num_args = 2, value_names = ["WORK", "REST"], action = ArgAction::Set)]
    pub(super) interval: Option<Vec<NonZeroU64>>,
}

///
/// 画像メタ情報の検索条件と出力指定。
///
#[derive(CliArgs)]
#[command(group(
    ArgGroup::new("condition").required(true).multiple(true).args([
        "tag", "date_from", "date_to", "place", "near_photo", "full_text",
        "semantic", "similar_image",
    ])
))]
#[command(group(
    ArgGroup::new("query_mode").args(["full_text", "semantic", "similar_image"])
))]
pub(super) struct SearchArgs {
    /// 共通のカタログ指定。
    #[command(flatten)]
    pub(super) common: CommonArgs,
    /// 一致させるタグ。複数指定した場合はすべてに一致する。
    #[arg(long, value_name = "TAG")]
    pub(super) tag: Vec<String>,
    /// 撮影日の下限。指定日を範囲に含める。
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub(super) date_from: Option<String>,
    /// 撮影日の上限。指定日を範囲に含める。
    #[arg(long, value_name = "YYYY-MM-DD")]
    pub(super) date_to: Option<String>,
    /// 登録済みの撮影地名に照合する正規表現。
    #[arg(long, value_name = "REGEX")]
    pub(super) place: Option<String>,
    /// 基準写真の ID またはパスと半径。半径の既定値は 1 km。
    #[arg(
        long,
        action = ArgAction::Set,
        num_args = 1..=2,
        allow_negative_numbers = true,
        value_names = ["PHOTO", "KM"],
        long_help = "基準写真の ID またはパスと半径。半径の既定値は 1 km。\n\
            半径を省略してカタログを続ける場合は、間に -- または別のオプションを置く。"
    )]
    pub(super) near_photo: Vec<OsString>,
    /// 検索文を使って要約を全文検索する。
    #[arg(long, value_name = "QUERY")]
    pub(super) full_text: Option<String>,
    /// 検索文を使って要約を意味検索する。
    #[arg(long, value_name = "QUERY")]
    pub(super) semantic: Option<String>,
    /// 類似検索の入力にする JPEG ファイル。
    #[arg(long, value_name = "FILE")]
    pub(super) similar_image: Option<PathBuf>,
    /// 最大取得件数。
    #[arg(long, value_name = "N")]
    pub(super) limit: Option<NonZeroUsize>,
    /// パスの区切りに NUL を使う。
    #[arg(long)]
    pub(super) null: bool,
}

impl SearchArgs {
    ///
    /// 基準写真に続けて指定された半径を取り出す。
    /// # 戻り値
    /// 半径（km）。省略時は 1 km、不正値の場合は None。
    ///
    pub(super) fn radius(&self) -> Option<f64> {
        let Some(radius) = self.near_photo.get(1) else {
            return Some(1.0);
        };
        radius
            .to_str()
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    }
}
