/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 複数接続と書き込み失敗時の状態照合を検証する。
//!

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use super::Snapshot;
use crate::photo::Observation;

const INITIAL: Observation = Observation {
    size: 7,
    modified_sec: 42,
    modified_nsec: 1,
};

///
/// 共有 DDL からファイル状態のテスト用 DB を用意する。
/// # 引数
/// * `path` - テスト専用の SQLite ファイル。
/// # 戻り値
/// スキーマとカタログを用意した接続。
///
fn setup(path: &Path) -> Result<Connection> {
    let ddl = include_str!("../../sql/schema_v1.sql");
    let (file_tables, _) = ddl
        .split_once("CREATE TABLE image_metadata")
        .context("共有 DDL にメタ情報テーブルがありません")?;
    let db = Connection::open(path)?;
    db.execute_batch(file_tables)?;
    db.execute(
        "INSERT INTO catalog (id, schema_version, path_format) \
         VALUES (1, 1, 'portable-utf8-v1')",
        [],
    )?;
    Ok(db)
}

///
/// DB に現存するファイルの状態を取得する。
/// # 引数
/// * `db` - 確認対象の DB。
/// # 戻り値
/// パスと世代のリスト。
///
fn current_paths(db: &Connection) -> Result<Vec<(Vec<u8>, i64)>> {
    let mut query = db.prepare(
        "SELECT relative_path, generation FROM file_state WHERE present = 1 \
         ORDER BY relative_path",
    )?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

///
/// 別接続で先に更新・登録された行が保持されることを検証する。
/// # 注記
/// 共有 DB の初期状態を読み、別接続で世代と新規行を確定する。
/// # 戻り値
/// テスト DB の作成・更新時のエラー。
///
#[test]
fn rejects_observations_older_than_a_committed_update() -> Result<()> {
    /*
     * 走査の開始時点に相当する状態を用意する。
     */
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("catalog.sqlite3");
    let mut db = setup(&path)?;
    let initial = BTreeMap::from([(b"old.jpg".to_vec(), INITIAL)]);
    Snapshot::read(&db)?.apply(&mut db, &initial)?;
    let snapshot = Snapshot::read(&db)?;

    /*
     * 別接続の更新を、古い走査結果の適用より先に確定する。
     */
    let competing = Connection::open(&path)?;
    competing.execute("UPDATE file_state SET generation = 2", [])?;
    competing.execute(
        "INSERT INTO file_state(relative_path,generation,present) VALUES (?1,1,1)",
        params![b"new.jpg".as_slice()],
    )?;
    let error = snapshot
        .apply(&mut db, &BTreeMap::new())
        .expect_err("古い観測を拒否する");
    assert!(error.to_string().contains("再実行"));
    assert_eq!(
        current_paths(&db)?,
        [(b"new.jpg".to_vec(), 1), (b"old.jpg".to_vec(), 2)],
    );
    Ok(())
}

///
/// 差分の途中で失敗しても先に成功した書き込みが残らないことを検証する。
/// # 注記
/// 2件目の登録で失敗するトリガーをテスト DB に置く。
/// # 戻り値
/// テスト用のスキーマ作成時のエラー。
///
#[test]
fn rolls_back_the_whole_difference_on_a_write_failure() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = setup(&dir.path().join("catalog.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_second BEFORE INSERT ON file_state \
         WHEN NEW.relative_path = x'7a2e6a7067' \
         BEGIN SELECT RAISE(ABORT, 'fixture failure'); END",
    )?;
    let observed = BTreeMap::from([
        (b"a.jpg".to_vec(), INITIAL),
        (b"z.jpg".to_vec(), INITIAL),
    ]);
    assert!(Snapshot::read(&db)?.apply(&mut db, &observed).is_err());
    assert!(current_paths(&db)?.is_empty());
    Ok(())
}

///
/// 上書き移動と部分照合で ID・世代・処理済み世代が揃うことを確認する。
/// # 注記
/// 移動先の現存行を置き換え、別範囲のファイルは照合から外す。
/// # 戻り値
/// テスト DB の作成・更新時のエラー。
///
#[test]
fn atomically_relocates_and_tombstones_an_overwritten_destination() -> Result<()>
{
    /*
     * 同じ観測値を持つ移動元、移動先と範囲外のファイルを作る。
     */
    let dir = tempfile::tempdir()?;
    let mut db = setup(&dir.path().join("catalog.sqlite3"))?;
    let from = b"from.jpg".to_vec();
    let to = b"to.jpg".to_vec();
    let outside = b"untouched.jpg".to_vec();
    let before = BTreeMap::from([
        (from.clone(), INITIAL),
        (to.clone(), INITIAL),
        (outside.clone(), INITIAL),
    ]);
    Snapshot::read(&db)?.apply(&mut db, &before)?;
    db.execute("UPDATE file_state SET processed_generation=1", [])?;
    let from_id: i64 = db.query_row(
        "SELECT file_id FROM file_state WHERE relative_path=?",
        [&from],
        |row| row.get(0),
    )?;
    let replaced_id: i64 = db.query_row(
        "SELECT file_id FROM file_state WHERE relative_path=?",
        [&to],
        |row| row.get(0),
    )?;

    /*
     * 移動後の状態と範囲外の保護を照合する。
     */
    let observed = BTreeMap::from([(to.clone(), INITIAL)]);
    let missing = BTreeSet::from([from.clone()]);
    Snapshot::read(&db)?.apply_scoped(
        &mut db,
        &observed,
        &missing,
        &[(from, to.clone())],
    )?;
    let moved: (i64, i64, i64) = db.query_row(
        "SELECT file_id,generation,processed_generation FROM file_state \
         WHERE relative_path=? AND present=1",
        [&to],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    assert_eq!(moved, (from_id, 1, 1));
    let replaced: (i64, i64) = db.query_row(
        "SELECT present,generation FROM file_state WHERE file_id=?",
        [replaced_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(replaced, (0, 2));
    assert_eq!(current_paths(&db)?, [(to, 1), (outside, 1)]);
    Ok(())
}
