/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 旧プロファイルからの切替と、SQLite の公開境界を検証する。
//!

use std::fs::{self, File};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use imdex_core::db::{self, PathFormat};
use imdex_core::embedding_profile::{IMAGE, SUMMARY};
use imdex_core::photo::Observation;

use super::{Plan, Published, Staged, vector_bytes};
use crate::source::Source;

const FORMAT: PathFormat = PathFormat::Portable;

///
/// 要約索引だけの切替と別接続から見えるスナップショットを確認する。
/// # 注記
/// 要約2次元・画像512次元を保存して、要約だけ384次元へ切り替える。
/// # 戻り値
/// DB、索引の切替、または検査のエラー。
///
#[test]
fn replaces_only_the_changed_index_and_keeps_reader_snapshot() -> Result<()> {
    /*
     * 旧索引を読む接続と、再構築を行う接続を分ける。
     */
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut writer = indexed_catalog(root, true, false)?;
    let mut reader = Connection::open(root.join("catalog.sqlite3"))?;
    db::register_vec(&reader)?;
    let old_read = reader.transaction()?;
    assert_eq!(shape(&old_read, "summary")?, (2, 8));
    let old_image = embedding(&old_read, "image_vec")?;
    let mut summary_profile = SUMMARY;
    summary_profile.revision = "1111111111111111111111111111111111111111".into();

    /*
     * 切替完了後も既存の読取トランザクションは旧索引を見る。
     */
    let plan = Plan::read(&mut writer, FORMAT, summary_profile.clone(), IMAGE)?;
    let stage = fake_stage(&plan, root)?;
    plan.publish(&mut writer, FORMAT, root, &stage)?;
    assert_eq!(shape(&old_read, "summary")?, (2, 8));
    old_read.commit()?;
    assert_eq!(shape(&reader, "summary")?, (384, 1536));
    assert_eq!(embedding(&reader, "image_vec")?, old_image);
    assert_eq!(embedding(&reader, "summary_vec")?, component(384, 3.0));
    assert_eq!(summary(&reader)?, "registered text");
    assert_eq!(Published::read(&reader, "summary")?.revision,
        summary_profile.revision.as_ref());
    assert!(!Plan::read(&mut writer, FORMAT, summary_profile, IMAGE)?.needed());
    Ok(())
}

///
/// ステージ中の対象競合とファイル実体の変化を検出する。
/// # 注記
/// 画像索引だけを対象に、追加・置換・同じ実体の改名をそれぞれ試す。
/// # 戻り値
/// DB、ファイル実体の確認、または索引公開のエラー。
///
#[test]
fn rejects_a_changed_scope_or_image_but_accepts_the_same_renamed_file()
-> Result<()> {
    /*
     * ステージ後に登録済みの現行集合が増えれば、旧索引を維持する。
     */
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut db = indexed_catalog(root, false, true)?;
    let plan = Plan::read(&mut db, FORMAT, SUMMARY, IMAGE)?;
    let stage = fake_stage(&plan, root)?;
    db.execute_batch(
        "INSERT INTO file_state SELECT 2, x'782e6a7067', generation, present, \
            size_bytes, modified_sec, modified_nsec, processed_generation \
         FROM file_state WHERE file_id = 1; \
         INSERT INTO image_metadata (file_id, source_generation, place_status) \
         VALUES (2, 1, 'no_gps');",
    )?;
    assert!(plan.publish(&mut db, FORMAT, root, &stage).is_err());
    assert_eq!(shape(&db, "image")?, (2, 8));
    db.execute_batch(
        "DELETE FROM image_metadata WHERE file_id = 2; \
         DELETE FROM file_state WHERE file_id = 2;",
    )?;

    /*
     * サイズと時刻が同じでも、読み取り後に別実体へ置換したら拒否する。
     */
    let old = root.join("photo.jpg");
    let replacement = root.join("different.jpg");
    fs::write(&replacement, b"fixture image")?;
    File::options()
        .write(true)
        .open(&replacement)?
        .set_modified(fs::metadata(&old)?.modified()?)?;
    fs::rename(&replacement, &old)?;
    assert!(plan.publish(&mut db, FORMAT, root, &stage).is_err());
    assert_eq!(shape(&db, "image")?, (2, 8));

    /*
     * 同じ実体を改名し、カタログが示す新しいパスで公開する。
     */
    let plan = Plan::read(&mut db, FORMAT, SUMMARY, IMAGE)?;
    let stage = fake_stage(&plan, root)?;
    fs::rename(old, root.join("renamed.jpg"))?;
    db.execute(
        "UPDATE file_state SET relative_path=?1 WHERE file_id=1",
        [b"renamed.jpg".as_slice()],
    )?;
    plan.publish(&mut db, FORMAT, root, &stage)?;
    assert_eq!(shape(&db, "image")?, (512, 2048));
    assert_eq!(embedding(&db, "summary_vec")?, component(384, 1.0));
    assert_eq!(summary(&db)?, "registered text");
    Ok(())
}

///
/// 2種類の変更が一部失敗したときのロールバックと再実行を確認する。
/// # 注記
/// 後で処理する画像プロファイルを更新できない状態を作り、エラー後に
/// 両索引が旧状態であることと、再実行時の切替を確かめる。
/// # 戻り値
/// DB、索引の切替、または検査のエラー。
///
#[test]
fn rolls_back_both_indexes_when_the_second_profile_update_fails() -> Result<()>
{
    /*
     * 両方の旧索引を作り、画像のプロファイル確定で失敗させる。
     */
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut db = indexed_catalog(root, true, true)?;
    let plan = Plan::read(&mut db, FORMAT, SUMMARY, IMAGE)?;
    let stage = fake_stage(&plan, root)?;
    db.execute_batch(
        "CREATE TRIGGER fail_image BEFORE UPDATE ON embedding_profile \
         WHEN OLD.kind = 'image' \
         BEGIN SELECT RAISE(ABORT, 'fixture profile failure'); END;",
    )?;
    assert!(plan.publish(&mut db, FORMAT, root, &stage).is_err());
    assert_eq!(shape(&db, "summary")?, (2, 8));
    assert_eq!(shape(&db, "image")?, (2, 8));

    /*
     * 競合したプロファイルを拒否し、最新の対象から作り直す。
     */
    db.execute_batch(
        "DROP TRIGGER fail_image; UPDATE embedding_profile \
         SET model_revision='other-old-revision' WHERE kind='summary';",
    )?;
    assert!(plan.publish(&mut db, FORMAT, root, &stage).is_err());
    let plan = Plan::read(&mut db, FORMAT, SUMMARY, IMAGE)?;
    let stage = fake_stage(&plan, root)?;
    plan.publish(&mut db, FORMAT, root, &stage)?;
    assert_eq!(shape(&db, "summary")?, (384, 1536));
    assert_eq!(shape(&db, "image")?, (512, 2048));
    assert_eq!(summary(&db)?, "registered text");
    Ok(())
}

///
/// 現行または旧次元の索引と登録済みファイル1件を用意する。
/// # 引数
/// * `root` - 試験用の管理領域。
/// * `summary_old` - 要約索引を旧プロファイルにする場合に真。
/// * `image_old` - 画像索引を旧プロファイルにする場合に真。
/// # 戻り値
/// WAL と sqlite-vec を利用する試験接続。
///
fn indexed_catalog(
    root: &Path,
    summary_old: bool,
    image_old: bool,
) -> Result<Connection> {
    /*
     * 旧プロファイルを再現するため、共有 DDL の必要な次元だけ変える。
     */
    let db = Connection::open(root.join("catalog.sqlite3"))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "foreign_keys", true)?;
    db::register_vec(&db)?;
    let mut ddl =
        include_str!("../../../../core/sql/schema_v2.sql").to_string();
    if summary_old {
        ddl = ddl.replace("float[384]", "float[2]");
    }
    if image_old {
        ddl = ddl.replace("float[512]", "float[2]");
    }
    db.execute_batch(&ddl)?;

    /*
     * 同じ世代のメタ情報と、元の索引ベクトルを設定する。
     */
    let path = root.join("photo.jpg");
    fs::write(&path, b"fixture image")?;
    let observation = Observation::read(&fs::metadata(path)?)?;
    db.execute(
        "INSERT INTO file_state VALUES \
         (1, x'70686f746f2e6a7067', 1, 1, ?1, ?2, ?3, 1)",
        params![
            observation.size,
            observation.modified_sec,
            observation.modified_nsec
        ],
    )?;
    db.execute_batch(
        "INSERT INTO image_metadata \
         (file_id, source_generation, place_status, summary) \
         VALUES (1, 1, 'no_gps', 'registered text');",
    )?;
    for (kind, table, old, profile) in [
        ("summary", "summary_vec", summary_old, &embedding::SUMMARY),
        ("image", "image_vec", image_old, &embedding::IMAGE),
    ] {
        let dimension = if old { 2 } else { profile.dimension };
        let (id, rev) = if old {
            ("old-fixture", "fixture-revision")
        } else {
            (profile.model_id, profile.revision.as_ref())
        };
        db.execute(
            "INSERT INTO embedding_profile VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, id, rev, dimension as i64, profile.metric],
        )?;
        db.execute(
            &format!("INSERT INTO {table} (rowid, embedding) VALUES (1, ?1)"),
            [component(dimension, 1.0)],
        )?;
    }
    Ok(db)
}

///
/// 実行する種類だけ固定値とファイル実体をステージして切替を試験する。
/// # 引数
/// * `plan` - 試験対象の再構築計画。
/// * `root` - 試験用の管理領域。
/// # 戻り値
/// 公開手順だけを試すためのベクトル。
///
fn fake_stage(plan: &Plan, root: &Path) -> Result<Vec<Staged>> {
    let row = &plan.candidates[0];
    let image = row
        .source
        .as_ref()
        .map(|source| {
            let witness = Source::read(root, source)?
                .context("画像がありません")?
                .into_witness()?;
            Ok::<_, anyhow::Error>((witness, component(512, 4.0)))
        })
        .transpose()?;
    Ok(vec![Staged {
        summary: row.summary.as_ref().map(|_| component(384, 3.0)),
        image,
    }])
}

///
/// 指定の次元と値で試験ベクトルを作る。
/// # 引数
/// * `dimension` - 要素の数。
/// * `value` - 各要素に入れる値。
/// # 戻り値
/// SQLite に保存するベクトル。
///
fn component(dimension: usize, value: f32) -> Vec<u8> {
    vector_bytes(vec![value; dimension])
}

///
/// 公開プロファイルの次元とベクトル長の両方を取得する。
/// # 引数
/// * `db` - 試験接続または読取スナップショット。
/// * `kind` - 要約または画像のプロファイル種別。
/// # 戻り値
/// 次元数とバイト長。
///
fn shape(db: &Connection, kind: &str) -> Result<(i64, usize)> {
    Ok((
        Published::read(db, kind)?.dimension,
        embedding(db, &format!("{kind}_vec"))?.len(),
    ))
}

///
/// 対応するテーブルの試験ベクトルを取得する。
/// # 引数
/// * `db` - 試験接続。
/// * `table` - 試験用の vec0 テーブル。
/// # 戻り値
/// 先頭のベクトル。
///
fn embedding(db: &Connection, table: &str) -> Result<Vec<u8>> {
    let sql = format!("SELECT embedding FROM {table} WHERE rowid = 1");
    Ok(db.query_row(&sql, [], |row| row.get(0))?)
}

///
/// 索引切替とは独立した保存済み要約を読む。
/// # 引数
/// * `db` - 試験接続。
/// # 戻り値
/// 先頭画像の登録済み要約。
///
fn summary(db: &Connection) -> Result<String> {
    Ok(db.query_row(
        "SELECT summary FROM image_metadata WHERE file_id = 1",
        [],
        |row| row.get(0),
    )?)
}
