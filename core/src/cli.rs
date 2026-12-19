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
/// 既存カタログを開く操作に共通する引数。
///
#[derive(Args)]
pub struct CommonArgs {
    ///
    /// 管理ルートのディレクトリ、または共通設定ファイル。
    ///
    #[arg(value_name = "TARGET-DIR-OR-CONFIG")]
    target: Option<PathBuf>,
}

impl CommonArgs {
    ///
    /// カタログを指定する位置引数を参照する。
    /// # 戻り値
    /// 明示されたパス。省略時は None。
    ///
    pub fn target(&self) -> Option<&Path> {
        self.target.as_deref()
    }
}
