/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像の ID とパス指定をカタログの照合キーに変換する。
//!

use std::path::{self, Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::types::Value;

use imdex_core::db::PathFormat;

///
/// カタログ内の画像指定。
///
pub enum Photo {
    /// ファイル ID。
    Id(i64),
    /// 起動時の作業ディレクトリを基準とするパス。
    Path(PathBuf),
}

impl Photo {
    ///
    /// CLI の画像指定を解釈する。
    /// # 引数
    /// * `value` - ファイル ID またはパス。
    /// * `option` - 診断に使う引数名。
    /// * `subject` - 診断に使う画像の呼称。
    /// # 戻り値
    /// 画像指定。空のパスや不正な ID はエラー。
    ///
    pub fn parse(value: &Path, option: &str, subject: &str) -> Result<Self> {
        if let Some(id) = value.to_str().and_then(|s| s.strip_prefix("id:")) {
            ensure!(
                id.bytes().all(|byte| byte.is_ascii_digit()),
                "{option} のファイル ID は正の整数を指定してください"
            );
            let id = id.parse::<i64>().ok().filter(|&id| id > 0)
                .with_context(|| {
                    format!("{option} のファイル ID は正の整数を指定してください")
                })?;
            return Ok(Self::Id(id));
        }
        ensure!(!value.as_os_str().is_empty(),
            "{option} に{subject}を指定してください");
        Ok(Self::Path(value.to_owned()))
    }

    ///
    /// ID または相対パスから SQLite の照合キーを得る。
    /// # 引数
    /// * `format` - カタログのパス形式。
    /// * `root` - 管理ルート。
    /// * `outside_root` - 管理ルート外を示す診断。
    /// # 戻り値
    /// file_state の照合列名と検索値。
    ///
    pub fn key(
        &self,
        format: PathFormat,
        root: &Path,
        outside_root: &'static str,
    ) -> Result<(&'static str, Value)> {
        match self {
            Self::Id(id) => Ok(("file_id", Value::Integer(*id))),
            Self::Path(path) => {
                let path = normalized(&path::absolute(path)?);
                let root = normalized(root);
                let relative = path.strip_prefix(&root).context(outside_root)?;
                Ok(("relative_path", Value::Blob(format.encode(relative)?)))
            }
        }
    }
}

///
/// 絶対パスのドット要素を解決する。
/// # 引数
/// * `path` - 比較に使う絶対パス。
/// # 戻り値
/// ドット要素を取り除いた絶対パス。
///
fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => result.push(part.as_os_str()),
        }
    }
    result
}
