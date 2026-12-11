/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! ベクトル索引の読取契約を確認し、対象画像の順位を求める。
//!

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};

use embedding::Profile;
use imdex_core::config::Config;
pub(super) use imdex_core::db::register_vec as register;

const DEFAULT_LIMIT: usize = 20;
// sqlite-vec 0.1.9 が受け付ける KNN の最大件数。
const KNN_LIMIT: usize = 4096;

#[cfg(test)]
mod tests;

///
/// 照会ベクトルの入力。
///
#[derive(Clone, Copy)]
pub(super) enum Query<'a> {
    ///
    /// 要約の意味検索で使うテキスト。
    ///
    Text(&'a str),
    ///
    /// 画像類似検索で使う JPEG。
    ///
    Image(&'a Path),
}

impl Query<'_> {
    ///
    /// 照会に対応するカタログの索引名とモデル情報を得る。
    /// # 戻り値
    /// プロファイル種別、設定項目名、索引名、モデル情報。
    ///
    fn index(
        &self,
    ) -> (&'static str, &'static str, &'static str, &'static Profile) {
        match self {
            Self::Text(_) => {
                ("summary", "text_model", "summary_vec", &embedding::SUMMARY)
            }
            Self::Image(_) => {
                ("image", "image_model", "image_vec", &embedding::IMAGE)
            }
        }
    }

    ///
    /// 設定、索引、保存済みプロファイルの互換性を検査する。
    /// # 概要
    /// モデルの初期化に先立ち、読取スナップショットの契約を確認する。
    /// # 引数
    /// * `connection` - 使用する読取スナップショット。
    /// * `config` - 解決済みの共通設定とローカル設定。
    /// # 戻り値
    /// 互換性がない場合や索引欠損の場合はエラー。
    ///
    pub(super) fn check(
        self,
        connection: &Connection,
        config: &Config,
    ) -> Result<()> {
        /*
         * 選択した検索方式の設定と索引を確認する。
         */
        let (kind, setting, table, profile) = self.index();
        if let Some(section) = config.values.get("embedding") {
            let section = section
                .as_table()
                .context("embedding 設定はテーブルで指定してください")?;
            if let Some(model) = section.get(setting) {
                let model = model.as_str().with_context(|| {
                    format!("embedding.{setting} を文字列で指定してください")
                })?;
                ensure!(
                    model == profile.model_id,
                    "embedding.{setting} のモデルに対応していません: {model}（対応モデル {}）",
                    profile.model_id,
                );
            }
        }
        connection
            .prepare(&format!("SELECT rowid, embedding FROM {table} LIMIT 0"))
            .with_context(|| format!("ベクトル索引 {table} を開けません"))?;

        /*
         * カタログのモデル契約を照合する。
         */
        let metadata: Option<(String, String, i64, String)> = connection
            .query_row(
                "SELECT model_id, model_revision, dimension, metric \
             FROM embedding_profile WHERE kind = ?",
                [kind],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .context("DB の embedding_profile を読み込めません")?;
        let (model, revision, dimension, metric) =
            metadata.with_context(|| {
                format!("DB に {kind} の embedding_profile がありません")
            })?;
        for (field, actual, expected) in [
            ("モデル ID", model.as_str(), profile.model_id),
            ("リビジョン", revision.as_str(), profile.revision),
            (
                "次元",
                &dimension.to_string(),
                &profile.dimension.to_string(),
            ),
            ("距離尺度", metric.as_str(), profile.metric),
        ] {
            ensure!(
                actual == expected,
                "{table} の{field}が一致しません（DB: {actual}、検索: {expected}）。索引を再構築してください",
            );
        }
        Ok(())
    }

    ///
    /// 固定リビジョンのモデルで照会ベクトルを作る。
    /// # 戻り値
    /// 選択されたモードの単一ベクトル、または推論エラー。
    ///
    pub(super) fn embed(self) -> Result<Vec<f32>> {
        match self {
            Self::Text(text) => {
                embedding::text_vector(&format!("query: {text}"))
            }
            Self::Image(path) => embedding::image_vector(path),
        }
    }

    ///
    /// 対象 ID の範囲内で上位のパスを決める。
    /// # 概要
    /// KNN で得た結果を距離とパスで並べ、境界の同距離は対象全体で再評価する。
    /// # 引数
    /// * `connection` - 対象 ID を得た読取スナップショット。
    /// * `vector` - 照会ベクトル。
    /// * `candidates` - 条件を満たしたファイル ID と相対パス。
    /// * `limit` - CLI で明示された上位件数。
    /// # 戻り値
    /// 順位順の相対パス。
    ///
    pub(super) fn rank(
        self,
        connection: &Connection,
        vector: &[f32],
        candidates: Vec<(i64, Vec<u8>)>,
        limit: Option<usize>,
    ) -> Result<Vec<Vec<u8>>> {
        /*
         * 選別済み ID と照会ベクトルを SQL にバインドする。
         */
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let (_, _, table, _) = self.index();
        let limit = limit.unwrap_or(DEFAULT_LIMIT).min(candidates.len());
        let mut paths: BTreeMap<_, _> = candidates.into_iter().collect();
        let ids = format!(
            "[{}]",
            paths
                .keys()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
        let blob: Vec<_> = vector
            .iter()
            .flat_map(|value| value.to_ne_bytes())
            .collect();

        /*
         * KNN を実行し、境界の同距離・上限超過時に距離を直接評価する。
         */
        let knn = (limit < KNN_LIMIT)
            .then(|| nearest(connection, table, &blob, &ids, limit + 1))
            .transpose()?;
        let ranked = if let Some(mut rows) = knn.filter(|rows| {
            rows.len() <= limit || rows[limit - 1].1 < rows[limit].1
        }) {
            rows.sort_unstable_by(|(left, a), (right, b)| {
                a.total_cmp(b)
                    .then_with(|| paths.get(left).cmp(&paths.get(right)))
            });
            rows.into_iter().take(limit).map(|(id, _)| id).collect()
        } else {
            rank_by_distance(connection, table, &blob, &ids, limit)?
        };
        ranked
            .into_iter()
            .map(|id| {
                paths
                    .remove(&id)
                    .context("ベクトル索引が対象外のファイル ID を返しました")
            })
            .collect()
    }
}

///
/// 選別した候補から KNN の距離付き結果を取得する。
/// # 引数
/// * `connection` - 読取スナップショット。
/// * `table` - 検索モードに対応する固定の索引名。
/// * `vector` - 照会ベクトルの BLOB。
/// * `ids` - 選別済み ID の JSON 配列。
/// * `limit` - 同距離判定用の1件を含む件数。
/// # 戻り値
/// ファイル ID と距離。
///
fn nearest(
    connection: &Connection,
    table: &str,
    vector: &[u8],
    ids: &str,
    limit: usize,
) -> Result<Vec<(i64, f64)>> {
    let sql = format!(
        "SELECT rowid, distance FROM {table} \
         WHERE embedding MATCH ?1 AND k = ?2 \
         AND rowid IN (SELECT value FROM json_each(?3)) ORDER BY distance"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement
        .query_map(params![vector, limit as i64, ids], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    rows.collect::<rusqlite::Result<_>>()
        .context("コサイン距離を取得できません")
}

///
/// 絞り込み済みの全候補を距離とパス順で評価する。
/// # 引数
/// * `connection` - 読取スナップショット。
/// * `table` - 検索モードに対応する固定の索引名。
/// * `vector` - 照会ベクトルの BLOB。
/// * `ids` - 選別済み ID の JSON 配列。
/// * `limit` - 返す最大件数。
/// # 戻り値
/// 距離とパスで順序付けたファイル ID。
///
fn rank_by_distance(
    connection: &Connection,
    table: &str,
    vector: &[u8],
    ids: &str,
    limit: usize,
) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT v.rowid FROM {table} AS v JOIN file_state AS f ON f.file_id = v.rowid \
         WHERE f.file_id IN (SELECT value FROM json_each(?2)) \
         ORDER BY vec_distance_cosine(v.embedding, ?1), f.relative_path LIMIT ?3"
    );
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut statement = connection.prepare(&sql)?;
    let rows =
        statement.query_map(params![vector, ids, limit], |row| row.get(0))?;
    rows.collect::<rusqlite::Result<_>>()
        .context("同距離候補を順位付けできません")
}
