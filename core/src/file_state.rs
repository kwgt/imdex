/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 現行のファイル状態と、その照合結果の更新を扱う。
//!

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use crate::db::PathFormat;
use crate::{photo::Observation, reconcile};

#[cfg(test)]
mod tests;

///
/// 照合開始時に DB から取得したファイル状態。
///
#[derive(PartialEq, Eq)]
pub struct Snapshot {
    ///
    /// カタログのパス形式。
    ///
    format: PathFormat,
    ///
    /// 現存する相対パスと状態の組。
    ///
    rows: BTreeMap<Vec<u8>, State>,
}

///
/// 確定した走査結果の種類。
///
#[derive(Debug)]
pub enum ChangeKind {
    ///
    /// 新規登録。
    ///
    Added,
    ///
    /// 観測値の変更または欠損値の補記による世代更新。
    ///
    Modified,
    ///
    /// 保存した観測値と一致。
    ///
    Unchanged,
    ///
    /// 確認済みの欠落。
    ///
    Missing,
}

///
/// 確定した1件の走査結果。
///
#[derive(Debug)]
pub struct Change<'a> {
    ///
    /// 相対パス BLOB。
    ///
    pub path: &'a [u8],
    ///
    /// 確定した処理の種類。
    ///
    pub kind: ChangeKind,
    ///
    /// 現存する候補から取得した観測値。欠落時は None。
    ///
    pub observed: Option<&'a Observation>,
}

///
/// 既存の現存行を特定する情報と、直前の観測値。
///
#[derive(Clone, PartialEq, Eq)]
struct State {
    ///
    /// ファイル ID。
    ///
    id: i64,
    ///
    /// ファイル行の現行世代。
    ///
    generation: i64,
    ///
    /// DB に保存されたサイズ・更新時刻の秒とナノ秒。
    ///
    observation: (Option<i64>, Option<i64>, Option<i64>),
}

///
/// 照合中に別の処理がファイル状態を更新した場合のエラー。
///
#[derive(Debug)]
pub struct ConcurrentChange;

impl std::fmt::Display for ConcurrentChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "走査中に DB のファイル状態が変わりました。再実行してください",
        )
    }
}

impl std::error::Error for ConcurrentChange {}

impl Snapshot {
    ///
    /// 短い読取トランザクションでカタログと状態を取得する。
    /// # 引数
    /// * `db` - 固定位置の既存 DB 接続。
    /// # 戻り値
    /// 照合の基準となる状態。
    ///
    pub fn read(db: &Connection) -> Result<Self> {
        let transaction = db.unchecked_transaction()?;
        let snapshot = read_snapshot(&transaction)?;
        transaction.commit()?;
        Ok(snapshot)
    }

    ///
    /// カタログのパス形式を取り出す。
    /// # 戻り値
    /// 相対パス BLOB を変換する形式。
    ///
    pub fn path_format(&self) -> PathFormat {
        self.format
    }

    ///
    /// 照合開始時に現存した相対パスを列挙する。
    /// # 戻り値
    /// 保存済みの相対パス BLOB の列。
    ///
    pub fn paths(&self) -> impl Iterator<Item = &[u8]> {
        self.rows.keys().map(Vec::as_slice)
    }

    ///
    /// 完了した走査で得た観測を DB へ反映する。
    /// # 概要
    /// 書き込み開始時に最新の状態を照合し、差分全体を一体で登録する。
    /// # 引数
    /// * `db` - 固定位置の既存 DB 接続。
    /// * `observed` - 完了範囲で現存する相対パスと観測値。
    /// # 戻り値
    /// DB の確定後に返すファイルごとの結果。
    ///
    pub fn apply<'a>(
        &'a self,
        db: &mut Connection,
        observed: &'a BTreeMap<Vec<u8>, Observation>,
    ) -> Result<Vec<Change<'a>>> {
        /*
         * 書き込みを確保した後で、先行処理による変更を検出する。
         */
        let transaction = self.begin_update(db)?;

        /*
         * 観測した追加・変更と、完了した走査で確認した欠落を反映する。
         */
        let mut changes = Vec::with_capacity(observed.len());
        for (path, value) in observed {
            let kind = match self.rows.get(path) {
                None => {
                    insert(&transaction, path, value)?;
                    ChangeKind::Added
                }
                Some(state) if !state.matches(value) => {
                    update(&transaction, path, state, Some(value))?;
                    ChangeKind::Modified
                }
                Some(_) => ChangeKind::Unchanged,
            };
            changes.push(Change {
                path,
                kind,
                observed: Some(value),
            });
        }
        for (path, state) in &self.rows {
            if !observed.contains_key(path) {
                update(&transaction, path, state, None)?;
                changes.push(Change {
                    path,
                    kind: ChangeKind::Missing,
                    observed: None,
                });
            }
        }
        transaction
            .commit()
            .context("ファイル状態を確定できません")?;
        Ok(changes)
    }

    ///
    /// 確認済みの部分範囲と移動を一体で反映する。
    /// # 概要
    /// 移動元の ID を引き継ぎ、明示された確認範囲だけを更新する。
    /// # 引数
    /// * `db` - 書き込みに使う接続。
    /// * `observed` - 対象範囲にある現存候補。
    /// * `missing` - 確認済みの欠落パス。
    /// * `moves` - 同じ実体と確認した移動元・移動先の組。
    /// # 戻り値
    /// DB が確定した追加・変更・欠落の結果。
    ///
    pub fn apply_scoped<'a>(
        &'a self,
        db: &mut Connection,
        observed: &'a BTreeMap<Vec<u8>, Observation>,
        missing: &'a BTreeSet<Vec<u8>>,
        moves: &[(Vec<u8>, Vec<u8>)],
    ) -> Result<Vec<Change<'a>>> {
        /*
         * 移動後も現存するパスの集合を確認する。
         */
        let from: BTreeSet<_> =
            moves.iter().map(|(path, _)| path.as_slice()).collect();
        let to: BTreeSet<_> =
            moves.iter().map(|(_, path)| path.as_slice()).collect();
        ensure!(
            from.len() == moves.len()
                && to.len() == moves.len()
                && from.is_disjoint(&to),
            "移動の対応が一意ではありません"
        );
        ensure!(
            moves.iter().all(|(_, new)| observed.contains_key(new)),
            "移動先の現存を確認できません"
        );
        if self.format == PathFormat::Portable {
            let retained = self.rows.keys().filter(|path| {
                !from.contains(path.as_slice()) && !missing.contains(*path)
            });
            reconcile::validate_portable(retained.chain(observed.keys()))?;
        }

        /*
         * 既存行の置換・移動と、観測差分を同じトランザクションで処理する。
         */
        let tx = self.begin_update(db)?;
        let mut rows = self.rows.clone();
        let mut changes = Vec::new();
        for (old, new) in moves {
            let moved =
                rows.remove(old).context("移動元の現存行がありません")?;
            if let Some(replaced) = rows.remove(new) {
                update(&tx, new, &replaced, None)?;
            }
            relocate(&tx, old, new, &moved)?;
            rows.insert(new.clone(), moved);
        }
        for (path, value) in observed {
            let kind = match rows.get(path) {
                None => {
                    insert(&tx, path, value)?;
                    ChangeKind::Added
                }
                Some(state) if !state.matches(value) => {
                    update(&tx, path, state, Some(value))?;
                    ChangeKind::Modified
                }
                Some(_) => continue,
            };
            changes.push(Change {
                path,
                kind,
                observed: Some(value),
            });
        }
        for path in missing {
            if !observed.contains_key(path)
                && let Some(state) = rows.get(path)
            {
                update(&tx, path, state, None)?;
                changes.push(Change {
                    path,
                    kind: ChangeKind::Missing,
                    observed: None,
                });
            }
        }
        tx.commit().context("ファイル状態を確定できません")?;
        Ok(changes)
    }

    ///
    /// 書き込みを確保し、観測開始後に DB が変わっていないことを確認する。
    /// # 引数
    /// * `db` - 書き込みに使う接続。
    /// # 戻り値
    /// 観測を適用できる状態のトランザクション。
    ///
    fn begin_update<'a>(
        &self,
        db: &'a mut Connection,
    ) -> Result<Transaction<'a>> {
        let transaction = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .context(
                "ファイル状態の更新を開始できません。再実行してください",
            )?;
        if *self != read_snapshot(&transaction)? {
            return Err(ConcurrentChange.into());
        }
        Ok(transaction)
    }
}

///
/// 同一実体の移動先を、ID・世代を保持したまま記録する。
/// # 引数
/// * `db` - 書き込みトランザクション。
/// * `old` - 移動元のパス。
/// * `new` - 移動先のパス。
/// * `state` - 照合開始時の状態。
/// # 戻り値
/// 対象行を移動できれば Ok。
///
fn relocate(
    db: &Connection,
    old: &[u8],
    new: &[u8],
    state: &State,
) -> Result<()> {
    let count = db.execute(
        "UPDATE file_state SET relative_path = ?4 \
         WHERE file_id = ?1 AND relative_path = ?2 AND generation = ?3 AND present = 1",
        params![state.id, old, state.generation, new],
    ).context("移動先のファイル状態を記録できません")?;
    if count != 1 {
        return Err(ConcurrentChange.into());
    }
    Ok(())
}

impl State {
    ///
    /// 観測値が現行行の保存値と完全に一致するか確認する。
    /// # 引数
    /// * `value` - 今回観測したサイズと更新時刻。
    /// # 戻り値
    /// 保存値が揃い、すべて一致する場合に真。
    ///
    fn matches(&self, value: &Observation) -> bool {
        self.observation
            == (
                Some(value.size),
                Some(value.modified_sec),
                Some(value.modified_nsec),
            )
    }
}

///
/// 同じトランザクションからカタログと全現存行を読み込む。
/// # 引数
/// * `db` - 読取または書き込みのスナップショット。
/// # 戻り値
/// その時点で現存するファイル状態。
///
fn read_snapshot(db: &Connection) -> Result<Snapshot> {
    /*
     * カタログと現存パスを一意にする索引を確認する。
     */
    let format = PathFormat::read(db)?;
    let index: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_index_list('file_state') \
         WHERE name = 'file_state_live_path' AND \"unique\" = 1 AND partial = 1)",
        [],
        |row| row.get(0),
    )?;
    ensure!(index, "DB に現存パスの部分ユニーク索引がありません");

    /*
     * 現存行を読み、連続して照合するために相対パスで保持する。
     */
    let mut statement = db.prepare(
        "SELECT relative_path, file_id, generation, size_bytes, modified_sec, \
                modified_nsec, processed_generation \
         FROM file_state WHERE present = 1",
    ).context("DB のファイル状態を読み込めません")?;
    let found = statement.query_map([], |row| {
        Ok((
            row.get(0)?,
            State {
                id: row.get(1)?,
                generation: row.get(2)?,
                observation: (row.get(3)?, row.get(4)?, row.get(5)?),
            },
        ))
    })?;
    let mut rows = BTreeMap::new();
    for row in found {
        let (path, state) = row?;
        ensure!(
            rows.insert(path, state).is_none(),
            "DB の現存パスが重複しています"
        );
    }
    Ok(Snapshot { format, rows })
}

///
/// 新規パスを現存の世代1として登録する。
/// # 引数
/// * `db` - 書き込みトランザクション。
/// * `path` - 新規候補の相対パス BLOB。
/// * `value` - サイズと更新時刻。
/// # 戻り値
/// 新規 ID の行を登録できれば Ok。
///
fn insert(db: &Connection, path: &[u8], value: &Observation) -> Result<()> {
    db.execute(
        "INSERT INTO file_state \
         (relative_path, generation, present, size_bytes, modified_sec, modified_nsec) \
         VALUES (?1, 1, 1, ?2, ?3, ?4)",
        params![path, value.size, value.modified_sec, value.modified_nsec],
    ).context("新規ファイルの状態を登録できません")?;
    Ok(())
}

///
/// 同じ ID・パス・世代の現存行を変更または欠落として更新する。
/// # 引数
/// * `db` - 書き込みトランザクション。
/// * `path` - 既存の相対パス BLOB。
/// * `state` - 照合開始時の状態。
/// * `value` - 新しい観測値。欠落を確認したときは None。
/// # 戻り値
/// 期待した現存行を更新できれば Ok。
///
fn update(
    db: &Connection,
    path: &[u8],
    state: &State,
    value: Option<&Observation>,
) -> Result<()> {
    let generation = state
        .generation
        .checked_add(1)
        .context("ファイル状態の世代番号が上限に達しました")?;
    let count = if let Some(value) = value {
        db.execute(
            "UPDATE file_state SET generation = ?4, size_bytes = ?5, \
             modified_sec = ?6, modified_nsec = ?7 \
             WHERE file_id = ?1 AND relative_path = ?2 \
             AND generation = ?3 AND present = 1",
            params![
                state.id,
                path,
                state.generation,
                generation,
                value.size,
                value.modified_sec,
                value.modified_nsec
            ],
        )
    } else {
        db.execute(
            "UPDATE file_state SET generation = ?4, present = 0 \
             WHERE file_id = ?1 AND relative_path = ?2 \
             AND generation = ?3 AND present = 1",
            params![state.id, path, state.generation, generation],
        )
    }
    .context("既存ファイルの状態を更新できません")?;
    ensure!(
        count == 1,
        "走査中に DB のファイル状態が変わりました。再実行してください"
    );
    Ok(())
}
