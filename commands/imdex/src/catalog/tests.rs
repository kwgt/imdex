/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 更新の対象選択を共有 DDL に対して検証する。
//!

use anyhow::{Context, Result, anyhow};
use rusqlite::{Connection, TransactionBehavior};

use imdex_core::db::{self, PathFormat};
use revgeo::Coordinates;

use crate::extract::{Capture, Extracted, Place};
use crate::image_skip::{self, Change};
use crate::llm::VisualMetadata;
use crate::photo::Photo;

use super::{
    Registration, Target, TargetKind, current_extract, current_place_retry, remove,
    select_targets, store, store_place,
};

///
/// 対象を現行世代と処理種別で重複なく選ぶことを確認する。
/// # 注記
/// 空のカタログと、未処理・変更・地名再試行・削除が混在する
/// カタログを選択する。選択後に世代を進め、選択済みの一覧と次の
/// 呼び出しで得る世代を比較する。
/// # 戻り値
/// テスト DB の作成と問い合わせのエラー。
///
#[test]
fn selects_each_action_once_for_the_current_generation() -> Result<()> {
    /*
     * 製品と同じ、対象選択に関係するテーブルを用意する。
     */
    let ddl = include_str!("../../../../core/sql/schema_v2.sql");
    let (tables, _) = ddl
        .split_once("CREATE VIRTUAL TABLE summary_fts")
        .context("共有 DDL に全文索引がありません")?;
    let db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    db.execute_batch(tables)?;
    assert!(select_targets(&db)?.0.is_empty());

    /*
     * 同名の再登録と、地名の有効世代・旧世代を含む状態を作る。
     */
    db.execute_batch(
        "INSERT INTO file_state \
            (file_id, relative_path, generation, present, \
             processed_generation) \
         VALUES \
            (1, x'61', 1, 1, NULL), (2, x'62', 2, 1, 1), \
            (3, x'63', 1, 1, 1), (4, x'64', 1, 1, 1), \
            (5, x'65', 2, 1, 2), (6, x'66', 2, 1, 1), \
            (7, x'61', 2, 0, 1), (8, x'67', 1, 1, 1); \
         INSERT INTO image_metadata (file_id, source_generation, place_status) \
         VALUES (2, 1, 'retry'), (3, 1, 'retry'), (4, 1, 'obtained'), \
                (5, 1, 'retry'), (6, 2, 'retry'), (7, 1, 'retry'), \
                (8, 1, 'not_found');",
    )?;

    /*
     * 1回の選択で処理種別は重複せず、取得後の変更は次の選択へ回る。
     */
    let selected = select_targets(&db)?.0;
    assert_eq!(
        selected,
        [
            Target { file_id: 1, generation: 1, kind: TargetKind::Extract },
            Target { file_id: 2, generation: 2, kind: TargetKind::Extract },
            Target { file_id: 3, generation: 1, kind: TargetKind::RetryPlace },
            Target { file_id: 6, generation: 2, kind: TargetKind::Extract },
            Target { file_id: 7, generation: 2, kind: TargetKind::Remove },
        ],
    );
    db.execute("UPDATE file_state SET generation = 2 WHERE file_id = 3", [])?;
    assert_eq!(selected[2].kind, TargetKind::RetryPlace);
    assert_eq!(selected[2].generation, 1);
    assert_eq!(
        select_targets(&db)?.0[2],
        Target { file_id: 3, generation: 2, kind: TargetKind::Extract },
    );
    Ok(())
}

///
/// 現行世代の設定と、更新の選択・着手・確定の照合を確認する。
/// # 注記
/// 別接続で設定・解除し、選択済みの対象を照合する。要処理、処理済み、
/// 削除済みの状態を混在させ、理由保持と世代変更後の整理も調べる。
/// # 戻り値
/// カタログの初期化・操作・照合のエラー。
///
#[test]
fn rechecks_skips_after_selection_and_counts_only_pending_live_files() -> Result<()> {
    /* 現行世代の抽出と地名再試行、処理済みと削除を混在させる。 */
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    db::initialize(root)?;
    let mut connection = db::open_read_write(root)?;
    connection.execute_batch(
        "INSERT INTO file_state \
             (file_id, relative_path, generation, present, processed_generation) \
         VALUES (1, x'61', 1, 1, NULL), (2, x'62', 1, 1, 1), \
                (3, x'63', 1, 1, 1), (4, x'64', 2, 0, 1); \
         INSERT INTO image_metadata \
             (file_id, source_generation, latitude, longitude, place_status) \
         VALUES (2, 1, 35, 135, 'retry'), (3, 1, NULL, NULL, 'no_gps'); \
         INSERT INTO update_skip (file_id, generation) VALUES (4, 1);",
    )?;
    let (selected, skipped) = select_targets(&connection)?;
    assert_eq!(skipped, 0);
    let [extract, retry, deleted] = selected.as_slice() else {
        panic!("抽出・地名再試行・削除が各1件必要です: {selected:?}");
    };
    assert_eq!(deleted.kind, TargetKind::Remove);

    /* 選択後に設定すると、着手と書き込み時の照合で保留する。 */
    let photo = Photo::Id(1);
    image_skip::change(root, &photo, Change::Set(Some("保留")))?;
    image_skip::change(root, &photo, Change::Set(None))?;
    assert_eq!(image_skip::list(root)?[0].reason.as_deref(), Some("保留"));
    image_skip::change(root, &Photo::Id(2), Change::Set(None))?;
    image_skip::change(root, &Photo::Id(3), Change::Set(None))?;
    assert!(!image_skip::can_process(&connection, extract.file_id, 1)?);
    assert!(current_place_retry(&connection, retry)?.is_none());
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    assert!(current_extract(&tx, PathFormat::Portable, extract)?.is_none());
    assert!(current_place_retry(&tx, retry)?.is_none());
    tx.rollback()?;
    let (remaining, skipped) = select_targets(&connection)?;
    assert_eq!(remaining.as_slice(), std::slice::from_ref(deleted));
    assert_eq!(skipped, 2);

    /* 解除や世代変更の後は、次の選択で残りの処理を対象に戻す。 */
    image_skip::change(root, &Photo::Id(2), Change::Clear)?;
    assert!(current_place_retry(&connection, retry)?.is_some());
    connection.execute("UPDATE file_state SET generation = 2 WHERE file_id = 1", [])?;
    let (next, skipped) = select_targets(&connection)?;
    assert_eq!(skipped, 0);
    assert_eq!(next[0].file_id, extract.file_id);
    assert_eq!(next[0].generation, 2);
    assert_eq!(next[0].kind, TargetKind::Extract);
    assert!(!image_skip::can_process(&connection, extract.file_id, 1)?);
    assert!(image_skip::can_process(&connection, extract.file_id, 2)?);
    image_skip::remove_old(&connection)?;
    let remaining = connection.query_row(
        "SELECT count(*) FROM update_skip WHERE file_id = 1", [],
        |row| row.get::<_, i64>(0),
    )?;
    assert_eq!(remaining, 0);
    Ok(())
}

///
/// 世代の確定直前に失敗したとき、メタ情報と全索引が戻ることを確認する。
/// # 注記
/// 実際の SQLite 拡張を登録し、旧世代の5種類の情報をコミットする。
/// 新しい世代を書き込んで最後の状態更新だけをトリガーで失敗させる。
/// # 戻り値
/// DB の初期化や検査のエラー。
///
#[test]
fn rolls_back_all_indexes_when_generation_update_fails() -> Result<()> {
    /*
     * 実際の FTS とベクトル索引へ旧世代を保存する。
     */
    let mut connection = indexed_catalog()?;
    connection.execute_batch(
        "INSERT INTO file_state (relative_path, generation, present) \
         VALUES (x'612e6a7067', 1, 1)",
    )?;
    let first = select_targets(&connection)?.0.remove(0);
    let old = registration("old summary", "old", 1.0)?;
    let tx =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    store(&tx, &first, &old)?;
    tx.commit()?;

    /*
     * 全索引を書き換えた後の世代確定を失敗させる。
     */
    connection.execute_batch(
        "UPDATE file_state SET generation = 2 WHERE file_id = 1; \
         CREATE TRIGGER fail_generation BEFORE UPDATE OF processed_generation \
         ON file_state BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
    )?;
    let second = select_targets(&connection)?.0.remove(0);
    let next = registration("new summary", "new", 2.0)?;
    let tx =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    assert!(store(&tx, &second, &next).is_err());
    drop(tx);

    /*
     * メタ情報・タグ・全文・両ベクトル・処理済み世代をすべて確認する。
     */
    let row = connection.query_row(
        "SELECT m.source_generation, m.summary, \
                (SELECT tag FROM image_tags WHERE file_id = 1), \
                (SELECT summary FROM summary_fts WHERE rowid = 1), \
                (SELECT embedding FROM summary_vec WHERE rowid = 1), \
                (SELECT embedding FROM image_vec WHERE rowid = 1), \
                (SELECT processed_generation FROM file_state \
                 WHERE file_id = 1) \
         FROM image_metadata AS m WHERE m.file_id = 1",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?,
            row.get::<_, Vec<u8>>(4)?, row.get::<_, Vec<u8>>(5)?,
            row.get::<_, i64>(6)?)),
    )?;
    assert_eq!(row, (1, "old summary".into(), "old".into(),
        "old summary".into(), old.summary, old.image, 1));
    assert_eq!(select_targets(&connection)?.0, [second]);
    Ok(())
}

///
/// 地名再試行で現行世代だけを選び、地名以外を保持することを確認する。
/// # 注記
/// 地名一時失敗の初回登録の後、世代の競合と該当なしへの更新を試す。
/// # 戻り値
/// DB の初期化、更新または検査のエラー。
///
#[test]
fn retries_only_place_for_the_current_processed_generation() -> Result<()> {
    /*
     * 初回に地名以外が確定し、次回の対象が地名だけになるよう登録する。
     */
    let mut connection = indexed_catalog()?;
    connection.execute_batch(
        "INSERT INTO file_state (relative_path, generation, present) \
         VALUES (x'612e6a7067', 1, 1)",
    )?;
    let first = select_targets(&connection)?.0.remove(0);
    let mut value = registration("saved summary", "saved", 1.0)?;
    let coordinates = Coordinates::new(35.5, 139.5);
    value.extracted.capture.coordinates = coordinates;
    value.extracted.place = Place::Retry(anyhow!("一時失敗"));
    let tx = connection.transaction()?;
    store(&tx, &first, &value)?;
    tx.commit()?;
    let retry = select_targets(&connection)?.0.remove(0);
    assert_eq!(retry.kind, TargetKind::RetryPlace);
    assert!(current_place_retry(&connection, &retry)? == coordinates);

    /*
     * 他の世代に進んだ対象を拒否し、同じ世代であれば地名だけを確定する。
     */
    let tx = connection.transaction()?;
    tx.execute("UPDATE file_state SET generation = 2 WHERE file_id = 1", [])?;
    assert!(current_place_retry(&tx, &retry)?.is_none());
    tx.rollback()?;
    let tx = connection.transaction()?;
    store_place(&tx, &retry, &Place::NotFound)?;
    tx.commit()?;
    assert!(select_targets(&connection)?.0.is_empty());

    /*
     * 状態以外の登録結果は維持され、両索引のベクトルも変わらない。
     */
    let row = connection.query_row(
        "SELECT m.place_status, m.place_name, m.summary, \
                (SELECT tag FROM image_tags WHERE file_id = 1), \
                (SELECT summary FROM summary_fts WHERE rowid = 1), \
                (SELECT embedding FROM summary_vec WHERE rowid = 1), \
                (SELECT embedding FROM image_vec WHERE rowid = 1), \
                (SELECT processed_generation FROM file_state \
                 WHERE file_id = 1) \
         FROM image_metadata AS m WHERE m.file_id = 1",
        [],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?, row.get::<_, String>(3)?,
            row.get::<_, String>(4)?, row.get::<_, Vec<u8>>(5)?,
            row.get::<_, Vec<u8>>(6)?, row.get::<_, i64>(7)?)),
    )?;
    assert_eq!(row, ("not_found".into(), None, "saved summary".into(),
        "saved".into(), "saved summary".into(), value.summary, value.image, 1));
    Ok(())
}

///
/// 削除後処理のロールバックと同名の現存 ID の保持を確認する。
/// # 注記
/// 移動先を置き換えた場合と同様に、削除旧行と現存行に同じパスを記録し、
/// 状態行の消去を失敗させてから再実行する。
/// # 戻り値
/// DB の初期化、更新または検査のエラー。
///
#[test]
fn removes_only_the_deleted_id_and_rolls_back_all_related_rows() -> Result<()> {
    /*
     * 削除された ID と、同じパスの現存 ID の両方に索引を置く。
     */
    let mut connection = indexed_catalog()?;
    connection.execute_batch(
        "INSERT INTO file_state (relative_path, generation, present) \
         VALUES (x'612e6a7067', 1, 1)",
    )?;
    let old = select_targets(&connection)?.0.remove(0);
    let tx = connection.transaction()?;
    store(&tx, &old, &registration("old summary", "old", 1.0)?)?;
    tx.commit()?;
    connection.execute_batch(
        "UPDATE file_state SET present = 0, generation = 2 WHERE file_id = 1; \
         INSERT INTO file_state (relative_path, generation, present) \
         VALUES (x'612e6a7067', 1, 1);",
    )?;
    let targets = select_targets(&connection)?.0;
    let deleted = &targets[0];
    let replacement = &targets[1];
    let tx = connection.transaction()?;
    store(&tx, replacement, &registration("new summary", "new", 2.0)?)?;
    tx.commit()?;
    assert!(deleted.file_id < replacement.file_id);
    assert!(remove(&mut connection, &old)?.is_none());
    assert!(remove(&mut connection, replacement)?.is_none());

    /*
     * 最後の状態行での失敗は全索引を保持し、再実行で旧 ID だけを消す。
     */
    connection.execute_batch(
        "CREATE TRIGGER fail_remove BEFORE DELETE ON file_state \
         BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
    )?;
    assert!(remove(&mut connection, deleted).is_err());
    let both = [deleted.file_id, replacement.file_id];
    assert_registered_ids(&connection, &both)?;
    connection.execute_batch("DROP TRIGGER fail_remove")?;
    let path = remove(&mut connection, deleted)?;
    assert_eq!(path.as_deref(), Some(b"a.jpg".as_slice()));
    assert!(remove(&mut connection, deleted)?.is_none());
    assert_registered_ids(&connection, &[replacement.file_id])?;
    Ok(())
}

///
/// 共有 DDL のテーブルと検索索引を使用する試験接続を作る。
/// # 戻り値
/// sqlite-vec 付き試験接続。
///
fn indexed_catalog() -> Result<Connection> {
    let connection = Connection::open_in_memory()?;
    connection.pragma_update(None, "foreign_keys", true)?;
    db::register_vec(&connection)?;
    let ddl = include_str!("../../../../core/sql/schema_v2.sql");
    connection.execute_batch(ddl)?;
    Ok(connection)
}

///
/// 状態・メタ情報・タグ・全検索索引で保持している ID を比較する。
/// # 引数
/// * `connection` - 試験用カタログ。
/// * `expected` - 全テーブルの保持 ID の昇順リスト。
/// # 戻り値
/// すべてを確認できた場合は Ok。
///
fn assert_registered_ids(
    connection: &Connection,
    expected: &[i64],
) -> Result<()> {
    /*
     * テーブルと仮想テーブルでは、ファイル ID を表す列が異なる。
     */
    for (column, table) in [
        ("file_id", "file_state"), ("file_id", "image_metadata"),
        ("file_id", "image_tags"), ("rowid", "summary_fts"),
        ("rowid", "summary_vec"), ("rowid", "image_vec"),
    ] {
        let sql = format!("SELECT {column} FROM {table} ORDER BY {column}");
        let mut query = connection.prepare(&sql)?;
        let found = query.query_map([], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(found, expected, "{table}");
    }
    Ok(())
}

///
/// 本文・タグとベクトルの置き換えを確認するための登録値を作る。
/// # 引数
/// * `summary` - 保存する要約文。
/// * `tag` - 保存する撮影対象タグ。
/// * `component` - ベクトルの各要素の値。
/// # 戻り値
/// 保存用のテスト値。
///
fn registration(
    summary: &str,
    tag: &str,
    component: f32,
) -> Result<Registration> {
    let extracted = Extracted {
        capture: Capture::default(),
        place: Place::NoGps,
        visual: VisualMetadata {
            subject_tags: vec![tag.into()], scene_tags: Vec::new(),
            summary: summary.into(),
            summary_language: "en".into(),
            objects: None,
        },
    };
    Registration::new(extracted, &[component; 384], &[component; 512])
}
