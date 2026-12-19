/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! Windows サービス用の独立した試験カタログを作成・照合する。
//!

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use serde_json::{Value, json};

use imdex_core::db::{self, Initialization, PathFormat};

///
/// 試験カタログの作成・観測・検証用データの設定を実行する。
/// # 戻り値
/// 操作結果。引数エラーと DB エラーは失敗。
///
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let action = args.next().context("操作名が必要です")?;
    let root = PathBuf::from(args.next().context("試験管理ルートが必要です")?);
    match action.to_str() {
        Some("init") => ensure!(matches!(db::initialize(&root)?, Initialization::Created),
            "既存カタログは試験用に初期化できません"),
        Some("state") => println!("{}", serde_json::to_string(&state(&root)?)?),
        Some("seed") => {
            let path = PathBuf::from(args.next().context("試験画像の相対パスが必要です")?);
            seed(&root, &path)?;
        }
        _ => bail!("service_test_catalog init|state|seed ROOT [PHOTO]"),
    }
    Ok(())
}

///
/// 同じスナップショットの現存・世代・設定・登録状態を観測する。
/// # 引数
/// * `root` - 試験管理ルート。
/// # 戻り値
/// パス順の状態記録。
///
fn state(root: &Path) -> Result<Vec<Value>> {
    /* 現行世代との一致を一つの読み取り問い合わせで確認する。 */
    let db = db::open_read_only(root)?;
    PathFormat::read(&db)?;
    let mut query = db.prepare(
        "SELECT f.file_id, CAST(f.relative_path AS TEXT), f.generation, f.present, \
                f.processed_generation, s.reason, s.file_id IS NOT NULL, \
                m.file_id IS NOT NULL \
         FROM file_state f \
         LEFT JOIN update_skip s ON s.file_id=f.file_id AND s.generation=f.generation AND f.present=1 \
         LEFT JOIN image_metadata m ON m.file_id=f.file_id AND m.source_generation=f.generation \
                                     AND f.generation=f.processed_generation AND f.present=1 \
         ORDER BY f.relative_path, f.file_id",
    )?;
    let rows = query.query_map([], |r| Ok(json!({
        "id": r.get::<_, i64>(0)?, "path": r.get::<_, String>(1)?,
        "generation": r.get::<_, i64>(2)?, "present": r.get::<_, bool>(3)?,
        "processed_generation": r.get::<_, Option<i64>>(4)?,
        "reason": r.get::<_, Option<String>>(5)?, "skipped": r.get::<_, bool>(6)?,
        "registered": r.get::<_, bool>(7)?,
    })))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

///
/// 試験画像の現行世代に、照合用のタグとスキップ設定を置く。
/// # 引数
/// * `root` - 試験管理ルート。
/// * `path` - 監視により登録された画像の相対パス。
/// # 戻り値
/// 試験用の登録・設定を確定した結果。
///
fn seed(root: &Path, path: &Path) -> Result<()> {
    /* 監視側が確定した現存行の ID と世代を保持する。 */
    let mut db = db::open_read_write(root)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let key = PathFormat::read(&tx)?.encode(path)?;
    let (id, generation): (i64, i64) = tx.query_row(
        "SELECT file_id, generation FROM file_state WHERE relative_path=?1 AND present=1",
        [key], |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    /* 実機試験で移動後の一覧とタグ検索を照合できるようにする。 */
    tx.execute(
        "INSERT INTO image_metadata (file_id,source_generation,place_status,summary,summary_language) \
         VALUES (?1,?2,'no_gps','OP4 service fixture','en')", params![id, generation],
    )?;
    tx.execute("INSERT INTO image_tags VALUES (?1,'subject','op4-service-fixture')", [id])?;
    tx.execute("UPDATE file_state SET processed_generation=?2 WHERE file_id=?1", params![id, generation])?;
    tx.execute("INSERT INTO update_skip VALUES (?1,?2,'op4-service-reason')", params![id, generation])?;
    tx.commit()?;
    Ok(())
}
