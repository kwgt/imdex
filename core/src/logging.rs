/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! コマンド共通の処理ログとローテーションを扱う。
//!

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use flexi_logger::{Logger, LoggerHandle};

use crate::path_output;

const DIAGNOSTIC_TARGET: &str = concat!(module_path!(), "::diagnostic");

mod file;
#[cfg(test)]
mod tests;

use self::file::SharedLog;

///
/// コマンドの実行中だけログ出力先を保持する。
///
#[derive(Default)]
pub struct RunLogger {
    ///
    /// 手動操作で明示されたログレベル。
    ///
    level: Option<String>,
    ///
    /// 通常ログを標準出力にも記録するか。
    ///
    tee: bool,
    ///
    /// 起動したロガー。終了時の明示フラッシュに使う。
    ///
    handle: Option<LoggerHandle>,
    ///
    /// 診断を共通ログにも書き込めるようファイル出力を開始済みか。
    ///
    file_logging: bool,
}

impl RunLogger {
    ///
    /// 手動操作のログ設定を保持する。
    /// # 引数
    /// * `level` - 検査済みのログレベル。省略時は環境変数を使う。
    /// * `tee` - ファイルの通常ログを標準出力にも出すか。
    /// # 戻り値
    /// 出力開始前のロガー。
    ///
    pub fn new(level: Option<String>, tee: bool) -> Self {
        Self { level, tee, handle: None, file_logging: false }
    }

    ///
    /// 管理ルートの共通ログを開始する。
    /// # 概要
    /// ログのファイルを確保できない実行は標準エラーへ記録する。
    /// # 引数
    /// * `root` - 解決済みの管理ルート。
    /// * `command` - 各ログ行に記録するコマンド名。
    /// # 戻り値
    /// なし。
    ///
    pub fn start(&mut self, root: &Path, command: &str) {
        if let Err(err) = self.start_required(root, command) {
            let message = format!("{err:#}");
            eprintln!("WARN ログを標準エラーに記録します: {}",
                path_output::diagnostic(&message));
            match logger(self.level.as_deref()).log_to_stderr().start() {
                Ok(handle) => self.handle = Some(handle),
                Err(err) => eprintln!("WARN ロガーを開始できません: {err}"),
            }
        }
    }

    ///
    /// ファイルへのログ出力を開始し、確保できない場合は呼び出し元へ返す。
    /// # 引数
    /// * `root` - 解決済みの管理ルート。
    /// * `command` - 各ログ行に記録するコマンド名。
    /// # 戻り値
    /// ロガーの起動結果。
    ///
    pub fn start_required(&mut self, root: &Path, command: &str) -> Result<()> {
        let dir = directory(root);
        let writer = SharedLog::new(&dir, command, self.tee)?;
        self.handle = Some(logger(self.level.as_deref())
            .log_to_writer(Box::new(writer)).start().with_context(|| {
                format!("ファイルロガーを開始できません: {}", dir.display())
            })?);
        self.file_logging = true;
        Ok(())
    }

    ///
    /// 処理エラーをファイル出力と既存の診断先へ記録する。
    /// # 引数
    /// * `error` - 発生したエラー。原因の連鎖も記録する。
    /// # 戻り値
    /// なし。
    ///
    pub fn error(&self, error: &anyhow::Error) {
        if self.file_logging {
            log::error!(target: DIAGNOSTIC_TARGET, "{error:#}");
        }
        let message = format!("{error:#}");
        eprintln!("ERROR {}", path_output::diagnostic(&message));
    }

    ///
    /// 続行できる問題を処理ログと CLI の診断先に記録する。
    /// # 引数
    /// * `message` - 対象と継続理由を示す診断メッセージ。
    /// # 戻り値
    /// なし。
    ///
    pub fn warn(&self, message: &str) {
        if self.file_logging {
            log::warn!(target: DIAGNOSTIC_TARGET, "{message}");
        }
        eprintln!("WARN {}", path_output::diagnostic(message));
    }
}

impl Drop for RunLogger {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.shutdown();
        }
    }
}

///
/// 管理ルートのログディレクトリを得る。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// ログディレクトリのパス。
///
pub fn directory(root: &Path) -> PathBuf {
    root.join(".imdex").join("log")
}

///
/// ログディレクトリ内の共通ログと旧コマンドログの名前を判定する。
/// # 引数
/// * `path` - 照合するファイルのパス。
/// # 戻り値
/// コマンドのログまたはログ用ロックに当たる場合に真。
///
pub fn is_managed_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    if file::is_shared_name(&name) {
        return true;
    }
    if !name.starts_with("imdex-") {
        return false;
    }
    if name.ends_with(".lock") {
        return true;
    }
    name.strip_suffix(".log")
        .and_then(|stem| stem.rsplit_once("_r"))
        .is_some_and(|(_, suffix)| {
            suffix == "current"
                || (!suffix.is_empty()
                    && suffix.bytes().all(|b| b.is_ascii_digit()))
        })
}

///
/// 明示指定、環境変数、既定値の順でログレベルを選ぶ。
/// # 引数
/// * `level` - CLI で検査済みの明示レベル。
/// # 戻り値
/// 出力先を設定する前のロガー。
///
fn logger(level: Option<&str>) -> Logger {
    let logger = match level {
        Some(level) => Logger::try_with_str(level),
        None => Logger::try_with_env_or_str("info"),
    };
    logger
        .unwrap_or_else(|err| {
            eprintln!(
                "WARN RUST_LOG を解釈できないため INFO を使用します: {err}"
            );
            Logger::try_with_str("info").expect("INFO は有効なログレベル")
        })
        .format(flexi_logger::detailed_format)
}
