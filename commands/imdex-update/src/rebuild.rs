/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 固定モデルへのベクトル索引切替を扱う。
//!

use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use toml::Table;

use embedding::Session;
use imdex_core::db::PathFormat;
use imdex_core::embedding_profile::{IMAGE, Profile, SUMMARY};

use crate::catalog::Current;
use crate::source::{Source, Witness};

#[cfg(test)]
mod tests;

///
/// DB に公開されている一種類の Embedding プロファイル。
///
#[derive(Debug, PartialEq, Eq)]
struct Published {
    ///
    /// 登録時に選ばれたモデル ID。
    ///
    id: String,
    ///
    /// 登録ベクトルに対応するモデルのリビジョン。
    ///
    revision: String,
    ///
    /// ベクトルの次元。
    ///
    dimension: i64,
    ///
    /// 索引が使用する距離尺度。
    ///
    metric: String,
}

impl Published {
    ///
    /// DB に公開されているプロファイルを読み込む。
    /// # 引数
    /// * `connection` - プロファイルを照会する SQLite 接続。
    /// * `kind` - DB のプロファイルの種別。
    /// # 戻り値
    /// 公開済みのプロファイル。
    ///
    fn read(connection: &Connection, kind: &str) -> Result<Self> {
        connection
            .query_row(
                "SELECT model_id, model_revision, dimension, metric \
             FROM embedding_profile WHERE kind = ?1",
                [kind],
                |row| {
                    Ok(Self {
                        id: row.get(0)?,
                        revision: row.get(1)?,
                        dimension: row.get(2)?,
                        metric: row.get(3)?,
                    })
                },
            )
            .with_context(|| format!("{kind} プロファイルを読めません"))
    }

    ///
    /// 公開プロファイルが現行の固定モデルに対応するか確認する。
    /// # 引数
    /// * `profile` - 製品が使用する固定プロファイル。
    /// # 戻り値
    /// モデルと索引がすべて一致していれば真。
    ///
    fn matches(&self, profile: &Profile) -> bool {
        self.id == profile.model_id
            && self.revision == profile.revision
            && self.dimension == profile.dimension as i64
            && self.metric == profile.metric
    }
}

///
/// 現行の固定プロファイルへ切り替える索引と再計算の対象。
///
pub(super) struct Plan {
    ///
    /// 作業開始時に公開されていた要約のプロファイル。
    ///
    published_summary: Published,
    ///
    /// 作業開始時に公開されていた画像のプロファイル。
    ///
    published_image: Published,
    ///
    /// 要約索引を置き換える必要がある場合に真。
    ///
    summary: bool,
    ///
    /// 画像索引を置き換える必要がある場合に真。
    ///
    image: bool,
    ///
    /// 索引を公開するときまで現行でなければならない登録済みの対象。
    ///
    candidates: Vec<Candidate>,
}

impl Plan {
    ///
    /// 現在のプロファイルと再構築対象を一つの読取スナップショットで読む。
    /// # 引数
    /// * `connection` - 更新用の既存 DB 接続。
    /// * `format` - DB の相対パス形式。
    /// # 戻り値
    /// 変更が必要な種類と、その種類の再計算に使う登録済み対象。
    ///
    pub(super) fn read(
        connection: &mut Connection,
        format: PathFormat,
    ) -> Result<Self> {
        /*
         * プロファイルが一致している場合は登録済み画像を列挙しない。
         */
        let tx = connection.transaction()?;
        let published_summary = Published::read(&tx, "summary")?;
        let published_image = Published::read(&tx, "image")?;
        let summary = !published_summary.matches(&SUMMARY);
        let image = !published_image.matches(&IMAGE);
        let candidates = if summary || image {
            candidates(&tx, format, summary, image)?
        } else {
            Vec::new()
        };
        tx.commit()?;
        Ok(Self {
            published_summary,
            published_image,
            summary,
            image,
            candidates,
        })
    }

    ///
    /// プロファイルと索引を切り替える必要があるか判定する。
    /// # 戻り値
    /// どちらかの索引に再構築が必要なら真。
    ///
    pub(super) fn needed(&self) -> bool {
        self.summary || self.image
    }

    ///
    /// 再構築または通常抽出で使うモデルの設定を検査する。
    /// # 引数
    /// * `config` - 合成済みの設定。
    /// * `extract` - 通常抽出も実行する場合に真。
    /// # 戻り値
    /// 使用する種類の設定が対応する固定モデルなら Ok。
    ///
    pub(super) fn validate_config(
        &self,
        config: &Table,
        extract: bool,
    ) -> Result<()> {
        /*
         * 未使用の種別のモデル設定は参照しない。
         */
        if !self.needed() && !extract {
            return Ok(());
        }
        let section = config
            .get("embedding")
            .map(|value| {
                value
                    .as_table()
                    .context("embedding 設定はテーブルで指定してください")
            })
            .transpose()?;
        for (needed, setting, model) in [
            (self.summary || extract, "text_model", SUMMARY.model_id),
            (self.image || extract, "image_model", IMAGE.model_id),
        ] {
            if needed
                && let Some(value) =
                    section.and_then(|table| table.get(setting))
            {
                ensure!(
                    value.as_str() == Some(model),
                    "embedding.{setting} の対応モデルは {model} です"
                );
            }
        }
        Ok(())
    }

    ///
    /// 変更する種類の全件を別領域で再計算してから公開する。
    /// # 引数
    /// * `connection` - sqlite-vec を登録済みの接続。
    /// * `format` - DB の相対パス形式。
    /// * `root` - 正規化した管理ルート。
    /// * `session` - 通常登録でも再利用する Embedding セッション。
    /// # 戻り値
    /// 必要な索引切替を確定できれば Ok。
    ///
    pub(super) fn rebuild(
        &self,
        connection: &mut Connection,
        format: PathFormat,
        root: &Path,
        session: &mut Session,
    ) -> Result<()> {
        if !self.needed() {
            return Ok(());
        }
        let staged = self
            .candidates
            .iter()
            .map(|candidate| {
                stage(candidate, root, session).with_context(|| {
                    format!("索引再構築の画像 ID={}", candidate.id)
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.publish(connection, format, root, &staged)
    }

    ///
    /// 古いプロファイルと対象集合を照合し、両索引を一度に公開する。
    /// # 引数
    /// * `connection` - sqlite-vec を登録済みの接続。
    /// * `format` - DB の相対パス形式。
    /// * `root` - 正規化した管理ルート。
    /// * `staged` - DB 外で全件作ったベクトルと画像照合情報。
    /// # 戻り値
    /// 切替済みなら Ok。入力の競合または書込み時は Err。
    ///
    fn publish(
        &self,
        connection: &mut Connection,
        format: PathFormat,
        root: &Path,
        staged: &[Staged],
    ) -> Result<()> {
        /*
         * 変更の確定を直列化し、旧プロファイルと現行の対象を照合する。
         */
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            Published::read(&tx, "summary")? == self.published_summary
                && Published::read(&tx, "image")? == self.published_image,
            "索引再構築中にプロファイルが変わりました。更新を再実行してください"
        );
        let current = candidates(&tx, format, self.summary, self.image)?;
        confirm(&self.candidates, &current, staged, root)?;

        /*
         * 検査した全行と、該当するプロファイルを一度のコミットで公開する。
         */
        if self.summary {
            replace(
                &tx,
                "summary",
                "summary_vec",
                &SUMMARY,
                current.iter().zip(staged).filter_map(|(row, vectors)| {
                    vectors.summary.as_deref().map(|vector| (row.id, vector))
                }),
            )?;
        }
        if self.image {
            replace(
                &tx,
                "image",
                "image_vec",
                &IMAGE,
                current.iter().zip(staged).filter_map(|(row, vectors)| {
                    vectors
                        .image
                        .as_ref()
                        .map(|(_, vector)| (row.id, vector.as_slice()))
                }),
            )?;
        }
        tx.commit().context("ベクトル索引の切替を確定できません")
    }
}

///
/// 再構築が対象とする、現存し処理済みのファイル世代。
///
struct Candidate {
    ///
    /// 索引の行 ID に対応するファイル ID。
    ///
    id: i64,
    ///
    /// 既存のメタ情報が属する現行世代。
    ///
    generation: i64,
    ///
    /// 要約索引を切り替える際に使用する保存済み本文。
    ///
    summary: Option<String>,
    ///
    /// 画像索引を切り替える際に使用する現行パスと観測値。
    ///
    source: Option<Current>,
}

///
/// 公開 DB への書込みを始める前に用意した1ファイル分の登録値。
///
struct Staged {
    ///
    /// 要約のベクトル。保存済み要約がない場合は None。
    ///
    summary: Option<Vec<u8>>,
    ///
    /// 画像の実体照合情報と再計算した画像ベクトル。
    ///
    image: Option<(Witness, Vec<u8>)>,
}

///
/// 保存済みメタ情報と現行状態が対応する全件を取得する。
/// # 引数
/// * `connection` - 開始時または公開前のスナップショット。
/// * `format` - DB の相対パス形式。
/// * `summary` - 要約本文を読む場合に真。
/// * `image` - 画像のパスと観測値を読む場合に真。
/// # 戻り値
/// ID 順の現行登録済みファイルと再計算に必要な値。
///
fn candidates(
    connection: &Connection,
    format: PathFormat,
    summary: bool,
    image: bool,
) -> Result<Vec<Candidate>> {
    /*
     * ファイル状態と登録世代の一致を索引の公開条件と揃える。
     */
    let mut statement = connection.prepare(
        "SELECT f.file_id, f.generation, m.summary, f.relative_path, \
                f.size_bytes, f.modified_sec, f.modified_nsec \
         FROM file_state AS f \
         JOIN image_metadata AS m ON f.file_id = m.file_id \
         WHERE f.present = 1 AND f.processed_generation = f.generation \
               AND m.source_generation = f.generation \
         ORDER BY f.file_id",
    )?;
    let mut rows = statement.query([])?;
    let mut result = Vec::new();

    /*
     * 変更する種類で必要な入力だけを取り出す。
     */
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let source = if image {
            let path: Vec<u8> = row.get(3)?;
            Some(
                Current::from_catalog(
                    format,
                    &path,
                    [row.get(4)?, row.get(5)?, row.get(6)?],
                )
                .with_context(|| format!("索引再構築の画像 ID={id}"))?,
            )
        } else {
            None
        };
        result.push(Candidate {
            id,
            generation: row.get(1)?,
            summary: if summary { row.get(2)? } else { None },
            source,
        });
    }
    Ok(result)
}

///
/// 保存済みの要約と現行 JPEG から、変更が必要なベクトルを生成する。
/// # 引数
/// * `candidate` - 読取スナップショットの1ファイル。
/// * `root` - 管理ルート。
/// * `session` - 使用するモデルを共有する Embedding セッション。
/// # 戻り値
/// 公開前の別領域に保持するベクトル。
///
fn stage(
    candidate: &Candidate,
    root: &Path,
    session: &mut Session,
) -> Result<Staged> {
    /*
     * 本文が欠損する互換カタログには要約ベクトルを追加しない。
     */
    let summary = candidate
        .summary
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(|value| {
            session
                .text_vector(&format!("passage: {value}"))
                .map(vector_bytes)
        })
        .transpose()?;
    let image = candidate
        .source
        .as_ref()
        .map(|current| {
            let source = Source::read(root, current)?.context(
                "再構築対象の画像を確認できません。再スキャンしてください",
            )?;
            let vector = vector_bytes(session.image_vector(&source.jpeg)?);
            Ok::<_, anyhow::Error>((source.into_witness()?, vector))
        })
        .transpose()?;
    Ok(Staged { summary, image })
}

///
/// ベクトルを sqlite-vec と共有するバイナリ形式にする。
/// # 引数
/// * `vector` - 生成済みのベクトル。
/// # 戻り値
/// SQLite の BLOB にバインドするバイト列。
///
fn vector_bytes(vector: Vec<f32>) -> Vec<u8> {
    vector.into_iter().flat_map(f32::to_ne_bytes).collect()
}

///
/// 公開前に対象集合と元の画像・要約を確認する。
/// # 引数
/// * `previous` - 再計算開始時の対象集合。
/// * `current` - 書込みトランザクションで取り直した対象集合。
/// * `staged` - 公開予定のベクトルと画像照合情報。
/// * `root` - 管理ルート。
/// # 戻り値
/// 現行世代と再計算の入力が対応した場合は Ok。
///
fn confirm(
    previous: &[Candidate],
    current: &[Candidate],
    staged: &[Staged],
    root: &Path,
) -> Result<()> {
    /*
     * 追加・変更・削除により現行の登録済み集合が変わった場合は切替を断念する。
     */
    ensure!(
        previous.len() == current.len() && previous.len() == staged.len(),
        "索引再構築中に対象が変わりました。更新を再実行してください"
    );
    for ((old, new), vectors) in previous.iter().zip(current).zip(staged) {
        ensure!(
            old.id == new.id
                && old.generation == new.generation
                && old.summary == new.summary,
            "索引再構築中に登録済み状態が変わりました。更新を再実行してください"
        );
        if let Some((witness, _)) = &vectors.image {
            let source =
                new.source.as_ref().context("現行の画像情報がありません")?;
            ensure!(
                witness.matches(root, source)?,
                "画像 ID={} が変わりました。更新を再実行してください",
                new.id
            );
        }
    }
    Ok(())
}

///
/// 変更する1種類の索引とそのプロファイルを置き換える。
/// # 引数
/// * `tx` - 全種類の索引更新を保持するトランザクション。
/// * `kind` - プロファイルの種別。
/// * `table` - 製品が使用する固定の vec0 テーブル名。
/// * `profile` - 切替先の固定プロファイル。
/// * `rows` - ステージで作成した ID とベクトルの組。
/// # 戻り値
/// 索引の作成・登録とプロファイル更新の結果。
///
fn replace<'a>(
    tx: &Transaction<'_>,
    kind: &str,
    table: &str,
    profile: &Profile,
    rows: impl Iterator<Item = (i64, &'a [u8])>,
) -> Result<()> {
    /*
     * 次元が異なる旧索引も、切替先の定義で作り直す。
     */
    tx.execute_batch(&format!(
        "DROP TABLE IF EXISTS {table}; \
        CREATE VIRTUAL TABLE {table} USING vec0(\
        embedding float[{}] distance_metric={})",
        profile.dimension, profile.metric
    ))
    .with_context(|| format!("{table} を作り直せません"))?;
    let mut insert = tx.prepare(&format!(
        "INSERT INTO {table} (rowid, embedding) VALUES (?1, ?2)"
    ))?;
    for (id, vector) in rows {
        insert.execute(params![id, vector])?;
    }

    /*
     * 公開する索引と同じトランザクションでプロファイルを反映する。
     */
    let changed = tx.execute(
        "UPDATE embedding_profile SET model_id = ?2, model_revision = ?3, \
         dimension = ?4, metric = ?5 WHERE kind = ?1",
        params![
            kind,
            profile.model_id,
            profile.revision,
            profile.dimension as i64,
            profile.metric
        ],
    )?;
    ensure!(changed == 1, "{kind} プロファイルを更新できません");
    Ok(())
}
