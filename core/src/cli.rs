/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 共通のコマンドライン引数を扱う。
//!

use std::path::{Path, PathBuf};

use clap::Args;

///
/// 各コマンドが共通で受け付けるオプション。
///
#[derive(Args)]
pub struct CommonArgs {
    ///
    /// 使用する設定ファイル。
    ///
    #[arg(short = 'c', long, value_name = "FILE")]
    config: Option<PathBuf>,
    ///
    /// 画像を管理するディレクトリ。直下の .imdex/imdex.sqlite3 を使用する。
    ///
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
}

impl CommonArgs {
    ///
    /// 明示された設定ファイルを参照する。
    /// # 戻り値
    /// 設定ファイルのパス。省略時は None。
    ///
    pub fn config(&self) -> Option<&Path> {
        self.config.as_deref()
    }

    ///
    /// 明示された管理ルートを参照する。
    /// # 戻り値
    /// 管理ルートのパス。省略時は None。
    ///
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }
}
