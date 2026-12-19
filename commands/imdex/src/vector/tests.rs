/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! ベクトル検索の順位とプロファイルを検証する。
//!

use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, params};

use imdex_core::config::Config;

use super::{KNN_LIMIT, Query, register};

///
/// 簡易ベクトル索引と、同距離を含む候補を作る。
/// # 引数
/// * `query` - 試験する検索方式。
/// # 戻り値
/// テスト用接続と照会ベクトル。
///
fn catalog(query: Query<'_>) -> Result<(Connection, Vec<f32>)> {
    /*
     * 選択した方式の索引とプロファイルを用意する。
     */
    let connection = Connection::open_in_memory()?;
    register(&connection)?;
    let (kind, _, table, profile) = query.index();
    connection.execute_batch(&format!(
        "CREATE TABLE file_state (file_id INTEGER PRIMARY KEY, relative_path BLOB);
         CREATE TABLE embedding_profile (
             kind TEXT PRIMARY KEY, model_id TEXT, model_revision TEXT,
             dimension INTEGER, metric TEXT
         );
         CREATE VIRTUAL TABLE {table} USING vec0(
             embedding float[{}] distance_metric=cosine
         );",
        profile.dimension,
    ))?;
    connection.execute(
        "INSERT INTO embedding_profile VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            kind,
            profile.model_id,
            profile.revision.as_ref(),
            profile.dimension as i64,
            profile.metric,
        ],
    )?;

    /*
     * 同距離、対象外、索引なしの候補を用意する。
     */
    for (id, path, x, y) in [
        (1, "excluded", 1.0_f32, 0.0_f32),
        (2, "best", 0.9, 0.43589),
        (6, "z-tie", 0.8, 0.6),
        (7, "a-tie", 0.8, 0.6),
        (8, "unindexed", 0.0, 1.0),
    ] {
        let mut vector = vec![0.0_f32; profile.dimension];
        vector[..2].copy_from_slice(&[x, y]);
        connection.execute(
            "INSERT INTO file_state VALUES (?1, ?2)",
            params![id, path.as_bytes()],
        )?;
        if id != 8 {
            let bytes: Vec<_> = vector
                .iter()
                .flat_map(|value| value.to_ne_bytes())
                .collect();
            connection.execute(
                &format!(
                    "INSERT INTO {table}(rowid, embedding) VALUES (?1, ?2)"
                ),
                params![id, bytes],
            )?;
        }
    }
    let mut vector = vec![0.0_f32; profile.dimension];
    vector[0] = 1.0;
    Ok((connection, vector))
}

///
/// 両方式で対象外の近い候補を除き、件数境界の同距離を解決する。
/// # 注記
/// 同距離の候補のパスを入れ替え、上位2件の順位を比較する。
/// # 戻り値
/// 試験 DB の生成・問合せエラー。
///
#[test]
fn ranks_filtered_candidates_and_resolves_boundary_ties() -> Result<()> {
    for query in [Query::Text("桜"), Query::Image(Path::new("sample.jpg"))] {
        let (connection, vector) = catalog(query)?;
        let candidates = |first: &str, second: &str| {
            vec![
                (2, b"best".to_vec()),
                (6, first.as_bytes().to_vec()),
                (7, second.as_bytes().to_vec()),
                (8, b"unindexed".to_vec()),
            ]
        };
        assert_eq!(
            query.rank(
                &connection,
                &vector,
                candidates("z-tie", "a-tie"),
                Some(2)
            )?,
            [b"best".to_vec(), b"a-tie".to_vec()],
        );
        connection.execute(
            "UPDATE file_state SET relative_path = ?1 WHERE file_id = 6",
            [b"0-tie"],
        )?;
        connection.execute(
            "UPDATE file_state SET relative_path = ?1 WHERE file_id = 7",
            [b"9-tie"],
        )?;
        assert_eq!(
            query.rank(
                &connection,
                &vector,
                candidates("0-tie", "9-tie"),
                Some(2)
            )?,
            [b"best".to_vec(), b"0-tie".to_vec()],
        );
        assert_eq!(
            query.rank(
                &connection,
                &vector,
                candidates("0-tie", "9-tie"),
                None
            )?,
            [b"best".to_vec(), b"0-tie".to_vec(), b"9-tie".to_vec()],
        );
        let mut large = candidates("0-tie", "9-tie");
        large.extend(
            (100..100 + KNN_LIMIT as i64)
                .map(|id| (id, format!("unindexed/{id}").into_bytes())),
        );
        assert_eq!(
            query.rank(&connection, &vector, large, Some(KNN_LIMIT + 1))?,
            [b"best".to_vec(), b"0-tie".to_vec(), b"9-tie".to_vec()],
        );
        assert!(
            query
                .rank(&connection, &vector, Vec::new(), None)?
                .is_empty()
        );
    }
    Ok(())
}

///
/// 異なる距離尺度と欠損した索引を診断し、登録が他の接続に波及しないことを検証する。
/// # 注記
/// プロファイルの距離尺度を書き換え、元に戻した後で索引を削除する。
/// # 戻り値
/// 試験 DB の生成・問合せエラー。
///
#[test]
fn reports_profile_and_index_errors_on_the_vector_connection() -> Result<()> {
    let query = Query::Text("桜");
    let (connection, _) = catalog(query)?;
    let mut config = Config {
        root: PathBuf::new(),
        values: Default::default(),
    };
    query.check(&connection, &config)?;
    let revision = "1111111111111111111111111111111111111111";
    config.values = format!(
        "[embedding]\ntext_model = {{ name = \"{}\", rev = \"{revision}\" }}",
        embedding::SUMMARY.model_id,
    ).parse()?;
    let error = query.check(&connection, &config).expect_err("リビジョンの不一致");
    assert!(error.to_string().contains("imdex update"));
    connection.execute("UPDATE embedding_profile SET model_revision = ?1",
        [revision])?;
    assert_eq!(query.check(&connection, &config)?.revision.as_ref(), revision);
    connection.execute("UPDATE embedding_profile SET metric = 'l2'", [])?;
    let error = query
        .check(&connection, &config)
        .expect_err("距離尺度の不一致");
    assert!(error.to_string().contains("距離尺度"));
    connection.execute("UPDATE embedding_profile SET metric = 'cosine'", [])?;
    connection.execute("DROP TABLE summary_vec", [])?;
    let error = query.check(&connection, &config).expect_err("索引の欠損");
    assert!(error.to_string().contains("ベクトル索引"));
    let ordinary = Connection::open_in_memory()?;
    assert!(ordinary.prepare("SELECT vec_version()").is_err());
    Ok(())
}
