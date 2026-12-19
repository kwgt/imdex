/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 固定位置の DB を初期化し、既存 DB の互換性を確認する。
//!

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use tempfile::Builder;

use crate::db::{
    PORTABLE_PATH_FORMAT, PathFormat, SCHEMA_VERSION, database_path,
    open_read_only, register_vec,
};
use crate::embedding_profile::{IMAGE, SUMMARY};

const DDL: &str = include_str!("../../sql/schema_v2.sql");

///
/// 固定位置に DB を用意した結果。
///
pub enum Initialization {
    ///
    /// 空の DB を作成して公開した。
    ///
    Created,
    ///
    /// 既存の互換 DB を再利用した。
    ///
    Reused,
}

///
/// 管理ルートの固定位置に利用可能な DB を用意する。
/// # 概要
/// 既存 DB は読取専用で照合し、初回だけ完成済みの新規 DB を公開する。
/// # 引数
/// * `root` - 検証済みの管理ルート。
/// # 戻り値
/// 新規作成または既存 DB の再利用。
///
pub fn initialize(root: &Path) -> Result<Initialization> {
    let path = database_path(root);
    prepare(root, &path)
        .with_context(|| format!("DB を用意できません: {}", path.display()))
}

///
/// 既存 DB の検証または競合を考慮した新規 DB の公開を行う。
/// # 引数
/// * `root` - 管理ルート。
/// * `path` - 固定 DB パス。
/// # 戻り値
/// 固定位置に用意した DB の種類。
///
fn prepare(root: &Path, path: &Path) -> Result<Initialization> {
    /*
     * 既存 DB があればそのまま検証する。
     */
    match fs::symlink_metadata(path) {
        Ok(_) => {
            return validate_existing(root).map(|()| Initialization::Reused);
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("固定 DB パスを確認できません"),
    }

    /*
     * 別名で DB を完成させ、固定位置へ上書きせずに公開する。
     */
    let parent = path
        .parent()
        .context("DB の親ディレクトリを取得できません")?;
    fs::create_dir_all(parent).context("DB の作業領域を作成できません")?;
    let stage = Builder::new()
        .prefix(".imdex-init-db-")
        .tempfile_in(parent)
        .context("初期 DB の一時ファイルを作成できません")?
        .into_temp_path();
    initialize_database(&stage)?;
    match stage.persist_noclobber(path) {
        Ok(()) => Ok(Initialization::Created),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists => {
            validate_existing(root).map(|()| Initialization::Reused)
        }
        Err(err) => Err(err.error).context("完成した DB を公開できません"),
    }
}

///
/// 新規 DB に版付き DDL と既定のカタログ情報を記録する。
/// # 概要
/// DDL・カタログ・プロファイルの確定後に WAL を本体へ反映して閉じる。
/// # 引数
/// * `path` - 新規 DB を作成する一時ファイル。
/// # 戻り値
/// DB 本体を公開できる状態なら Ok。
///
fn initialize_database(path: &Path) -> Result<()> {
    /*
     * 初期化に必要な接続設定と拡張を有効にする。
     */
    let mut db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    register_vec(&db)?;
    db.pragma_update(None, "foreign_keys", true)?;
    let mode: String =
        db.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    ensure!(mode == "wal", "SQLite の WAL を有効にできません");

    /*
     * メタデータを DDL と同じトランザクションで初期化する。
     */
    let transaction = db.transaction()?;
    transaction
        .execute_batch(DDL)
        .context("DB スキーマの作成に失敗しました")?;
    transaction.execute(
        "INSERT INTO catalog (id, schema_version, path_format) \
         VALUES (1, ?1, ?2)",
        params![SCHEMA_VERSION, PORTABLE_PATH_FORMAT],
    )?;
    for (kind, profile) in [("summary", &SUMMARY), ("image", &IMAGE)] {
        transaction.execute(
            "INSERT INTO embedding_profile \
             (kind, model_id, model_revision, dimension, metric) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                kind,
                profile.model_id,
                profile.revision.as_ref(),
                profile.dimension as i64,
                profile.metric,
            ],
        )?;
    }
    transaction.commit()?;

    /*
     * 公開前に WAL を反映し、一時 DB の接続を閉じる。
     */
    let busy: i64 =
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    ensure!(busy == 0, "初期 DB の WAL を反映できません");
    db.close()
        .map_err(|(_, err)| err)
        .context("初期 DB を閉じられません")
}

///
/// 固定位置にある DB が現在の読取・登録契約に合うか確認する。
/// # 概要
/// スキーマ・索引・モデル情報を同じ読取スナップショットで照合する。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// DB を再利用できる場合に Ok。
///
fn validate_existing(root: &Path) -> Result<()> {
    /*
     * カタログと既存データの構造を検査する。
     */
    let mut db = open_read_only(root)?;
    register_vec(&db)?;
    let transaction = db.transaction()?;
    PathFormat::read(&transaction)?;
    let count: i64 =
        transaction
            .query_row("SELECT count(*) FROM catalog", [], |row| row.get(0))?;
    ensure!(count == 1, "DB の catalog が単一行ではありません");
    let checked: String =
        transaction.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    ensure!(checked == "ok", "DB の整合性検査に失敗しました: {checked}");
    for (table, columns) in [
        (
            "file_state",
            "file_id,relative_path,generation,present,size_bytes,\
             modified_sec,modified_nsec,processed_generation",
        ),
        (
            "image_metadata",
            "file_id,source_generation,captured_local,offset_minutes,latitude,\
             longitude,place_name,place_status,summary,summary_language,objects_json",
        ),
        ("image_tags", "file_id,kind,tag"),
        ("update_skip", "file_id,generation,reason"),
    ] {
        transaction
            .prepare(&format!("SELECT {columns} FROM {table} LIMIT 0"))
            .with_context(|| {
                format!("必須テーブルまたは列を読み込めません: {table}")
            })?;
    }

    /*
     * 検索に必要な索引を現在の契約と照合する。
     */
    for (table, name, columns, unique, partial) in [
        (
            "file_state",
            "file_state_live_path",
            &["relative_path"][..],
            true,
            true,
        ),
        (
            "image_metadata",
            "image_metadata_date",
            &["captured_local"][..],
            false,
            false,
        ),
        (
            "image_tags",
            "image_tags_lookup",
            &["tag", "file_id"][..],
            false,
            false,
        ),
    ] {
        validate_index(&transaction, table, name, columns, (unique, partial))?;
    }
    let fts = normalized_definition(&transaction, "summary_fts", "table")?;
    ensure!(
        fts.contains("usingfts5(summary,")
            && fts.contains("tokenize=trigramcase_sensitive1"),
        "DB の全文索引 summary_fts の定義に対応していません"
    );
    for (kind, table) in [("summary", "summary_vec"), ("image", "image_vec")] {
        validate_vector_index(&transaction, kind, table)?;
    }
    Ok(())
}

///
/// 通常索引の対象列とフラグを確認する。
/// # 引数
/// * `db` - 読取スナップショット。
/// * `table` - 索引の対象テーブル名。
/// * `name` - 索引名。
/// * `expected` - 必須の列名と順序。
/// * `flags` - ユニーク索引と部分索引の期待値。
/// # 戻り値
/// 索引が要求を満たす場合に Ok。
///
fn validate_index(
    db: &Connection,
    table: &str,
    name: &str,
    expected: &[&str],
    flags: (bool, bool),
) -> Result<()> {
    let actual = db.query_row(
        "SELECT \"unique\", partial FROM pragma_index_list(?1) WHERE name = ?2",
        params![table, name],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?;
    ensure!(
        actual == Some(flags),
        "DB に互換性のある索引がありません: {name}"
    );
    let mut statement =
        db.prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")?;
    let columns = statement
        .query_map([name], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(columns == expected, "DB の索引列が一致しません: {name}");
    if flags.1 {
        let sql = normalized_definition(db, name, "index")?;
        ensure!(
            sql.replace(['(', ')'], "").ends_with("wherepresent=1"),
            "DB の部分索引条件が一致しません: {name}"
        );
    }
    Ok(())
}

///
/// ベクトル索引と保存済みプロファイルの組を確認する。
/// # 引数
/// * `db` - 読取スナップショット。
/// * `kind` - カタログのプロファイル種別。
/// * `table` - ベクトル索引名。
/// # 戻り値
/// 索引とプロファイルが整合すれば Ok。
///
fn validate_vector_index(
    db: &Connection,
    kind: &str,
    table: &str,
) -> Result<()> {
    let profile: (String, String, i64, String) = db
        .query_row(
            "SELECT model_id, model_revision, dimension, metric \
         FROM embedding_profile WHERE kind = ?",
            [kind],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .with_context(|| {
            format!("DB の {kind} の embedding_profile を読み込めません")
        })?;
    let (model, revision, dimension, metric) = profile;
    let sql = normalized_definition(db, table, "table")?;
    ensure!(
        !model.is_empty()
            && !revision.is_empty()
            && dimension > 0
            && metric == "cosine"
            && sql.contains(&format!(
                "usingvec0(embeddingfloat[{dimension}]distance_metric=cosine)"
            )),
        "DB のベクトル索引とプロファイルが一致しません: {table}"
    );
    Ok(())
}

///
/// 初版が使うスキーマ定義を照合用に正規化する。
/// # 引数
/// * `db` - 読取スナップショット。
/// * `name` - SQLite スキーマのオブジェクト名。
/// * `kind` - オブジェクト種別。
/// # 戻り値
/// 大文字小文字・引用符・空白を除いて比較できる SQL 定義。
///
fn normalized_definition(
    db: &Connection,
    name: &str,
    kind: &str,
) -> Result<String> {
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE type = ?1 AND name = ?2",
            params![kind, name],
            |row| row.get(0),
        )
        .with_context(|| {
            format!("DB の必須スキーマ定義がありません: {name}")
        })?;
    Ok(sql
        .chars()
        .filter(|ch| {
            !ch.is_ascii_whitespace() && !matches!(ch, '\'' | '"' | '`')
        })
        .map(|ch| ch.to_ascii_lowercase())
        .collect())
}
