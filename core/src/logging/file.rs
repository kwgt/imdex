/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! プロセス間で共有するログの追記とローテーションを行う。
//!

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process;

use anyhow::{Context, Result};
use flexi_logger::DeferredNow;
use flexi_logger::writers::LogWriter;

use super::DIAGNOSTIC_TARGET;

pub(super) const CURRENT: &str = "log_rCURRENT.txt";
pub(super) const LOCK: &str = "log.lock";
pub(super) const ROTATE_SIZE: u64 = 2_000_000;
pub(super) const HISTORY: usize = 9;

///
/// 共通ログの名前を照合する。
/// # 引数
/// * `name` - 小文字に正規化済みのファイル名。
/// # 戻り値
/// 現行・履歴ログまたは共有ロックの名前なら真。
///
pub(super) fn is_shared_name(name: &str) -> bool {
    name == LOCK || name.eq_ignore_ascii_case(CURRENT)
        || archive_index(name).is_some()
}

///
/// 書き込み時に短時間だけ共通ログを占有する出力先。
///
pub(super) struct SharedLog {
    /// 現行ログと履歴のディレクトリ。
    dir: PathBuf,
    /// ログの各行に付けるコマンド名。
    command: String,
    /// 通常ログを標準出力にも書くか。
    tee: bool,
}

impl SharedLog {
    ///
    /// 作業領域に共通ログを用意し、追記できることを確認する。
    /// # 引数
    /// * `dir` - 管理ルート内のログ用ディレクトリ。
    /// * `command` - 実行しているコマンド名。
    /// * `tee` - 通常ログを標準出力にも書くか。
    /// # 戻り値
    /// 利用可能な出力先、またはディレクトリ・ファイルのエラー。
    ///
    pub(super) fn new(dir: &Path, command: &str, tee: bool) -> Result<Self> {
        let create = fs::create_dir(dir);
        if !matches!(&create, Err(err)
            if err.kind() == ErrorKind::AlreadyExists && dir.is_dir())
        {
            create.with_context(|| format!(
                "ログディレクトリを作成できません: {}", dir.display(),
            ))?;
        }
        let lock_path = dir.join(LOCK);
        let _lock = lock_file(&lock_path).with_context(|| {
            format!("ログのロックを取得できません: {}", lock_path.display())
        })?;
        let current = dir.join(CURRENT);
        open_current(&current).with_context(|| {
            format!("現行ログを開けません: {}", current.display())
        })?;
        Ok(Self { dir: dir.to_owned(), command: command.into(), tee })
    }

    ///
    /// 1件を共有ロックの内側で追記し、必要ならローテーションする。
    /// # 引数
    /// * `line` - 改行まで含めたログの1件分。
    /// # 戻り値
    /// 追記とローテーションの結果。
    ///
    pub(super) fn append(&self, line: &[u8]) -> io::Result<()> {
        let _lock = lock_file(&self.dir.join(LOCK))?;
        let path = self.dir.join(CURRENT);
        let mut file = open_current(&path)?;
        if file.metadata()?.len() >= ROTATE_SIZE {
            /*
             * Windows でも名前を移せるよう、現行ファイルを先に閉じる。
             */
            drop(file);
            let rotated = rotate(&self.dir, &path);
            open_current(&path)?.write_all(line)?;
            return rotated;
        }
        file.write_all(line)
    }
}

impl LogWriter for SharedLog {
    ///
    /// 追記する行を整形し、必要なら標準出力にも複製する。
    /// # 引数
    /// * `now` - ログの時刻。
    /// * `record` - ログの内容。
    /// # 戻り値
    /// ファイルおよび標準出力への書き込み結果。
    ///
    fn write(
        &self,
        now: &mut DeferredNow,
        record: &log::Record<'_>,
    ) -> io::Result<()> {
        /*
         * 複数行のメッセージにも各行の送り元を付けてまとめて追記する。
         */
        let mut body = Vec::new();
        flexi_logger::detailed_format(&mut body, now, record)?;
        let sender = format!("[{} pid={}] ", self.command, process::id());
        let mut lines = Vec::with_capacity(sender.len() + body.len() + 1);
        for line in body.split(|&byte| byte == b'\n') {
            lines.extend_from_slice(sender.as_bytes());
            lines.extend_from_slice(line);
            lines.push(b'\n');
        }
        let file_result = self.append(&lines);
        if self.tee && record.target() != DIAGNOSTIC_TARGET {
            io::stdout().lock().write_all(&lines)?;
        }
        file_result
    }

    ///
    /// 標準出力へ複製したログをフラッシュする。
    /// # 戻り値
    /// フラッシュの結果。
    ///
    fn flush(&self) -> io::Result<()> {
        if self.tee {
            io::stdout().flush()?;
        }
        Ok(())
    }
}

///
/// 起動時の確認と各追記に使う排他ロックを取る。
/// # 引数
/// * `path` - ローテーションされないロックファイルのパス。
/// # 戻り値
/// 閉じるまでロックを保持するファイル。
///
fn lock_file(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(true)
        .create(true).truncate(false).open(path)?;
    file.lock()?;
    Ok(file)
}

///
/// ロック保有中に現行の通常ファイルを追記用に開く。
/// # 引数
/// * `path` - 現行ログのパス。
/// # 戻り値
/// 追記用のファイル、または型や権限のエラー。
///
fn open_current(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true);
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {}
        Ok(_) => {
            return Err(io::Error::other("ログに通常ファイルを使用できません"));
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            options.create_new(true);
        }
        Err(err) => return Err(err),
    }
    options.open(path)
}

///
/// 現行ログを連番で保存し、最も新しい履歴を所定の本数残す。
/// # 概要
/// ロックの内側で履歴を数え、既存の番号の次を使って名前を移す。
/// # 引数
/// * `dir` - 履歴ログを置くディレクトリ。
/// * `current` - 現行ログのパス。
/// # 戻り値
/// 履歴への移動と古い履歴の整理結果。
///
fn rotate(dir: &Path, current: &Path) -> io::Result<()> {
    /*
     * 共通ログの履歴名だけを調べ、次の番号を選ぶ。
     */
    let mut archives = Vec::new();
    let mut latest = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if let Some(number) = archive_index(&name) {
            latest = Some(latest.map_or(number, |last: u64| last.max(number)));
            if entry.file_type()?.is_file() {
                archives.push((number, entry.path()));
            }
        }
    }
    let next = match latest {
        Some(number) => number.checked_add(1)
            .ok_or_else(|| io::Error::other("ログの履歴番号を使い切りました"))?,
        None => 0,
    };
    fs::rename(current, dir.join(format!("log_r{next:05}.txt")))?;

    /*
     * 旧世代のコマンド別ログは対象から外し、共有ログの履歴だけを整理する。
     */
    archives.sort_unstable_by_key(|(number, _)| *number);
    let obsolete = (archives.len() + 1).saturating_sub(HISTORY);
    for (_, archive) in archives.into_iter().take(obsolete) {
        fs::remove_file(archive)?;
    }
    Ok(())
}

///
/// 履歴のファイル名から連番を取り出す。
/// # 引数
/// * `name` - 小文字に正規化済みのファイル名。
/// # 戻り値
/// 共通ログの履歴番号、または対象外なら None。
///
fn archive_index(name: &str) -> Option<u64> {
    let number = name.strip_prefix("log_r")?.strip_suffix(".txt")?;
    if number.len() >= 5 && number.bytes().all(|byte| byte.is_ascii_digit()) {
        return number.parse().ok();
    }
    None
}
