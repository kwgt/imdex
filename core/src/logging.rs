/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! コマンド共通の処理ログとローテーションを扱う。
//!

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use flexi_logger::{
    Cleanup, Criterion, FileSpec, Logger, LoggerHandle, Naming,
};

const ROTATE_SIZE: u64 = 2_000_000;
const HISTORY: usize = 9;
const CURRENT: &str = "rCURRENT";

#[cfg(test)]
mod tests;

///
/// コマンドの実行中だけログ出力先とロックを保持する。
///
#[derive(Default)]
pub struct RunLogger {
    ///
    /// 起動したロガー。終了時の明示フラッシュに使う。
    ///
    handle: Option<LoggerHandle>,
    ///
    /// ファイル出力時に保持するコマンド単位のロック。
    ///
    file_lock: Option<File>,
}

impl RunLogger {
    ///
    /// 管理ルートのコマンドログを開始する。
    /// # 概要
    /// ログのファイルを確保できない実行は標準エラーへ記録する。
    /// # 引数
    /// * `root` - 解決済みの管理ルート。
    /// * `command` - コマンド名。ログとロックの名前に使う。
    /// # 戻り値
    /// なし。
    ///
    pub fn start(&mut self, root: &Path, command: &str) {
        /*
         * コマンド単位のロックを取得し、ログファイルを開く。
         */
        let dir = directory(root);
        match start_file(&dir, command) {
            Ok((handle, lock)) => {
                self.handle = Some(handle);
                self.file_lock = Some(lock);
            }
            Err(err) => {
                /*
                 * 処理を続け、今回のログは標準エラーへ記録する。
                 */
                eprintln!("WARN ログを標準エラーに記録します: {err:#}");
                match logger().log_to_stderr().start() {
                    Ok(handle) => self.handle = Some(handle),
                    Err(err) => eprintln!("WARN ロガーを開始できません: {err}"),
                }
            }
        }
    }

    ///
    /// 処理エラーをファイル出力と既存の診断先へ記録する。
    /// # 引数
    /// * `error` - 発生したエラー。原因の連鎖も記録する。
    /// # 戻り値
    /// なし。
    ///
    pub fn error(&self, error: &anyhow::Error) {
        if self.file_lock.is_some() {
            log::error!("{error:#}");
        }
        eprintln!("ERROR {error:#}");
    }

    ///
    /// 続行できる問題を処理ログと CLI の診断先に記録する。
    /// # 引数
    /// * `message` - 対象と継続理由を示す診断メッセージ。
    /// # 戻り値
    /// なし。
    ///
    pub fn warn(&self, message: &str) {
        if self.file_lock.is_some() {
            log::warn!("{message}");
        }
        eprintln!("WARN {message}");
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
/// ログディレクトリ内でコマンドが使用する名前を判定する。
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
/// 環境変数から記録するレベルを選ぶ。
/// # 戻り値
/// 出力先を設定する前のロガー。
///
fn logger() -> Logger {
    Logger::try_with_env_or_str("info")
        .unwrap_or_else(|err| {
            eprintln!(
                "WARN RUST_LOG を解釈できないため INFO を使用します: {err}"
            );
            Logger::try_with_str("info").expect("INFO は有効なログレベル")
        })
        .format(flexi_logger::detailed_format)
}

///
/// 排他的にファイルロガーを開始する。
/// # 概要
/// 作業領域内にだけログディレクトリを作り、既存ログへの追記を開始する。
/// # 引数
/// * `dir` - ログディレクトリ。
/// * `command` - コマンド名。
/// # 戻り値
/// ロガーと終了まで保持するロック。
///
fn start_file(dir: &Path, command: &str) -> Result<(LoggerHandle, File)> {
    /*
     * 既存の作業領域の中にログディレクトリを用意する。
     */
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            ensure!(
                dir.is_dir(),
                "ログの保存先がディレクトリではありません: {}",
                dir.display()
            );
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!("ログディレクトリを作成できません: {}", dir.display())
            });
        }
    }

    /*
     * 同じコマンドの別実行と、ファイルの書き込み・ローテーションを分離する。
     */
    let lock_path = dir.join(format!("{command}.lock"));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| {
            format!("ログのロックを開けません: {}", lock_path.display())
        })?;
    lock.try_lock().with_context(|| {
        format!("ログのロックを取得できません: {}", lock_path.display())
    })?;
    let spec = file_spec(dir, command);
    check_current_file(&spec.as_pathbuf(Some(CURRENT)))?;
    let handle = file_output(logger(), spec).start().with_context(|| {
        format!("ログファイルを開けません: {}", dir.display())
    })?;
    Ok((handle, lock))
}

///
/// 現行ログに追記できることを起動時に確認する。
/// # 引数
/// * `path` - ローテーション前のログファイル。
/// # 戻り値
/// ロガーが使うファイルを開ける場合に Ok。
///
fn check_current_file(path: &Path) -> Result<()> {
    let check = || -> Result<()> {
        let mut options = OpenOptions::new();
        options.append(true);
        match fs::symlink_metadata(path) {
            Ok(info) => {
                ensure!(info.is_file(), "ログに通常ファイルを使用できません")
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                options.create_new(true);
            }
            Err(err) => return Err(err.into()),
        }
        options.open(path)?;
        Ok(())
    };
    check().with_context(|| format!("現行ログを開けません: {}", path.display()))
}

///
/// ローテーションに使うファイルの名前を指定する。
/// # 引数
/// * `dir` - ログディレクトリ。
/// * `command` - ログファイルのベース名。
/// # 戻り値
/// 事前確認とロガーで共有する指定。
///
fn file_spec(dir: &Path, command: &str) -> FileSpec {
    FileSpec::default()
        .directory(dir)
        .basename(command)
        .suppress_timestamp()
}

///
/// ローテーション付きのファイル出力を設定する。
/// # 引数
/// * `logger` - レベルを設定済みのロガー。
/// * `spec` - ログの出力ファイルの指定。
/// # 戻り値
/// ファイル出力を設定したロガー。
///
fn file_output(logger: Logger, spec: FileSpec) -> Logger {
    logger
        .log_to_file(spec)
        .append()
        .rotate(
            Criterion::Size(ROTATE_SIZE),
            Naming::Numbers,
            Cleanup::KeepLogFiles(HISTORY),
        )
        .cleanup_in_background_thread(false)
}
