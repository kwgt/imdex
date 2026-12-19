/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! カタログ内の現行世代に対するスキップ設定を扱う。
//!

use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params,
};

use imdex_core::db::{self, PathFormat};

use crate::photo::Photo;

///
/// 現行世代のスキップ設定に対する操作。
///
pub enum Change<'a> {
    /// 設定する。理由を省略した再設定では既存の理由を保持する。
    Set(Option<&'a str>),
    /// 解除する。設定がなければ成功とする。
    Clear,
}

///
/// 一覧に表示する現行世代のスキップ設定。
///
pub struct Setting {
    /// カタログ内のファイル ID。
    pub file_id: i64,
    /// 現行世代。
    pub generation: i64,
    /// カタログに保存した相対パスのバイト列。
    pub relative_path: Vec<u8>,
    /// 設定理由。指定されていなければ None。
    pub reason: Option<String>,
}

///
/// 現存する画像のスキップ設定を変更する。
/// # 概要
/// 書き込み権を確保してから現行世代を解決し、同じトランザクションで
/// 設定または解除を確定する。
/// # 引数
/// * `root` - 管理ルート。
/// * `photo` - 画像指定。
/// * `change` - 設定または解除。
/// # 戻り値
/// 変更を確定できた場合は Ok。
///
pub fn change(root: &Path, photo: &Photo, change: Change<'_>) -> Result<()> {
    /* 書き込み前に理由を検証し、現行世代を取得する。 */
    if let Change::Set(Some(reason)) = &change {
        ensure!(!reason.trim().is_empty(), "--reason は空白だけにできません");
    }
    let mut connection = db::open_read_write(root)?;
    let transaction =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let format = PathFormat::read(&transaction)?;
    let (id, generation) = current(&transaction, format, root, photo)?;

    /* 同じ世代への理由なしの再設定では理由を引き継ぐ。 */
    match change {
        Change::Set(reason) => transaction.execute(
            "INSERT INTO update_skip (file_id, generation, reason) \
             VALUES (?1, ?2, ?3) ON CONFLICT(file_id, generation) \
             DO UPDATE SET reason = coalesce(excluded.reason, update_skip.reason)",
            params![id, generation, reason],
        )?,
        Change::Clear => transaction.execute(
            "DELETE FROM update_skip WHERE file_id = ?1 AND generation = ?2",
            params![id, generation],
        )?,
    };
    transaction.commit()?;
    Ok(())
}

///
/// 有効な設定と現在の相対パスを読み取る。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// 相対パスのバイト列で昇順に並べた設定一覧。
///
pub fn list(root: &Path) -> Result<Vec<Setting>> {
    /* 読取スナップショットで形式・現存・世代を照合する。 */
    let mut connection = db::open_read_only(root)?;
    let transaction = connection.transaction()?;
    PathFormat::read(&transaction)?;
    let mut query = transaction.prepare(
        "SELECT s.file_id, s.generation, f.relative_path, s.reason \
         FROM update_skip s JOIN file_state f USING (file_id, generation) \
         WHERE f.present = 1 ORDER BY f.relative_path",
    )?;
    /* 表示に必要な値を取得してからトランザクションを閉じる。 */
    let rows = query.query_map([], |row| {
        Ok(Setting {
            file_id: row.get(0)?,
            generation: row.get(1)?,
            relative_path: row.get(2)?,
            reason: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

///
/// 書き込みトランザクションから現存する画像の ID と世代を得る。
/// # 引数
/// * `connection` - 書き込みトランザクション。
/// * `format` - カタログのパス形式。
/// * `root` - 管理ルート。
/// * `photo` - 画像指定。
/// # 戻り値
/// 現存する画像の ID と世代。該当する行がなければエラー。
///
fn current(
    connection: &Connection,
    format: PathFormat,
    root: &Path,
    photo: &Photo,
) -> Result<(i64, i64)> {
    let (column, value) =
        photo.key(format, root, "指定した画像が管理ルート内にありません")?;
    let sql = format!(
        "SELECT file_id, generation FROM file_state \
         WHERE present = 1 AND {column} = ?1"
    );
    connection.query_row(&sql, [value], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?.context("指定した画像がカタログに現存しません")
}

///
/// 選んだ画像が現行世代で処理可能か確認する。
/// # 引数
/// * `connection` - 照合に使用する DB 接続。
/// * `file_id` - 選んだ画像の ID。
/// * `generation` - 選んだ世代。
/// # 戻り値
/// 現存し、同じ世代で有効な設定がなければ真。
///
pub(super) fn can_process(
    connection: &Connection,
    file_id: i64,
    generation: i64,
) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM file_state f \
         WHERE f.file_id = ?1 AND f.generation = ?2 AND f.present = 1 \
           AND NOT EXISTS (SELECT 1 FROM update_skip s \
                           WHERE s.file_id = f.file_id \
                             AND s.generation = f.generation))",
        params![file_id, generation],
        |row| row.get(0),
    )?)
}

///
/// 世代が進んだファイルの旧設定を整理する。
/// # 引数
/// * `connection` - 更新ロックを保持する実行の書き込み接続。
/// # 戻り値
/// 旧世代の設定を整理できた場合は Ok。
///
pub(super) fn remove_old(connection: &Connection) -> Result<()> {
    connection.execute(
        "DELETE FROM update_skip WHERE EXISTS \
         (SELECT 1 FROM file_state f WHERE f.file_id = update_skip.file_id \
          AND f.generation <> update_skip.generation AND f.present = 1)",
        [],
    )?;
    Ok(())
}
