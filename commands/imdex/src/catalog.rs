/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! カタログから処理対象とその世代を選ぶ。
//!

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params,
};

use imdex_core::db::PathFormat;
use imdex_core::photo::Observation;
use revgeo::Coordinates;

use crate::extract::{Extracted, Place};

#[cfg(test)]
mod tests;

///
/// 対象の現行状態に対して行う処理。
///
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TargetKind {
    ///
    /// 未処理または変更済みの現存行から抽出する。
    ///
    Extract,
    ///
    /// 抽出済みの現行世代について地名だけを再取得する。
    ///
    RetryPlace,
    ///
    /// 削除済み行に関連するメタ情報と索引を整理する。
    ///
    Remove,
}

impl TargetKind {
    ///
    /// 診断に使用する処理種別の名称を返す。
    /// # 戻り値
    /// 対象の処理種別を示す文言。
    ///
    pub(super) fn description(&self) -> &'static str {
        match self {
            Self::Extract => "抽出",
            Self::RetryPlace => "地名再試行",
            Self::Remove => "削除後処理",
        }
    }
}

///
/// 対象選択時点のファイル ID、世代、処理種別。
///
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Target {
    ///
    /// スキャン・監視が割り当てたファイル ID。
    ///
    pub(super) file_id: i64,
    ///
    /// 対象を選んだ時点の現行世代。
    ///
    pub(super) generation: i64,
    ///
    /// 対象に対して実行する処理。
    ///
    pub(super) kind: TargetKind,
}

///
/// 1つの読取スナップショットから、この実行の処理対象を選ぶ。
/// # 概要
/// 削除、抽出、地名再試行を分け、同じ ID と世代は1回だけ選ぶ。
/// # 引数
/// * `connection` - 初期化済み DB の接続。
/// # 戻り値
/// ID 順の対象と、設定によって除外した現存ファイルの件数。
///
pub(super) fn select_targets(
    connection: &Connection,
) -> Result<(Vec<Target>, usize)> {
    /*
     * 旧世代の地名再試行状態は抽出対象の判定に影響させない。
     */
    let mut query = connection
        .prepare(
            "SELECT f.file_id, f.generation, f.present, \
                    f.processed_generation IS NOT f.generation, \
                    EXISTS (SELECT 1 FROM update_skip s \
                            WHERE s.file_id = f.file_id \
                              AND s.generation = f.generation) \
             FROM file_state AS f \
             WHERE f.present = 0 \
                OR f.processed_generation IS NOT f.generation \
                OR EXISTS (SELECT 1 FROM image_metadata AS m \
                           WHERE m.file_id = f.file_id \
                             AND m.source_generation = f.generation \
                             AND m.place_status = 'retry') \
             ORDER BY f.file_id",
        )
        .context("更新対象の問い合わせを準備できません")?;

    /*
     * 削除済み行と未処理世代を優先し、地名再試行と重複させない。
     */
    let targets = query.query_map([], |row| {
        let present = row.get::<_, bool>(2)?;
        let needs_extract = row.get::<_, bool>(3)?;
        let kind = match (present, needs_extract) {
            (false, _) => TargetKind::Remove,
            (true, true) => TargetKind::Extract,
            (true, false) => TargetKind::RetryPlace,
        };
        let skipped = present && row.get::<_, bool>(4)?;
        Ok((Target {
            file_id: row.get(0)?,
            generation: row.get(1)?,
            kind,
        }, skipped))
    })?;
    /* 現行世代の候補に限ってファイルごとに一度数える。 */
    let mut selected = Vec::new();
    let mut skipped = 0;
    for row in targets {
        let (target, excluded) = row.context("更新対象を読み込めません")?;
        if excluded {
            skipped += 1;
        } else {
            selected.push(target);
        }
    }
    Ok((selected, skipped))
}

///
/// ファイル状態が示す現在の相対パスと観測値。
///
pub(super) struct Current {
    ///
    /// 現在カタログに記録されているルート基準のパス。
    ///
    pub(super) path: PathBuf,
    ///
    /// 現行世代を確定したスキャン・監視の観測値。
    ///
    pub(super) observed: Observation,
}

impl Current {
    ///
    /// カタログのパスと観測値をファイル照合に使う形式へ変換する。
    /// # 引数
    /// * `format` - DB のパス形式。
    /// * `path` - DB の相対パス BLOB。
    /// * `observation` - サイズ、時刻の秒部とナノ秒部。
    /// # 戻り値
    /// 現行の相対パスと観測値、または観測値・パスのエラー。
    ///
    pub(super) fn from_catalog(
        format: PathFormat,
        path: &[u8],
        observation: [Option<i64>; 3],
    ) -> Result<Self> {
        let [Some(size), Some(modified_sec), Some(modified_nsec)] = observation
        else {
            anyhow::bail!("観測値がありません。再スキャンしてください");
        };
        Ok(Self {
            path: format.decode(path)?,
            observed: Observation { size, modified_sec, modified_nsec },
        })
    }
}

///
/// 選択した抽出対象が引き続き処理可能かを確認する。
/// # 概要
/// パスは現在の状態行から解決するため、同じ世代の改名にも対応する。
/// # 引数
/// * `connection` - 通常接続または保存用トランザクション。
/// * `format` - DB の相対パス形式。
/// * `target` - 選択したファイル ID と世代。
/// # 戻り値
/// 現行のパスと観測値。対象が変化した場合は None、観測値不備は Err。
///
pub(super) fn current_extract(
    connection: &Connection,
    format: PathFormat,
    target: &Target,
) -> Result<Option<Current>> {
    /*
     * 同じ現存世代で未処理のものだけを取得する。
     */
    let row = connection.query_row(
        "SELECT relative_path, size_bytes, modified_sec, modified_nsec \
         FROM file_state f WHERE f.file_id = ?1 AND f.generation = ?2 \
         AND f.present = 1 AND f.processed_generation IS NOT f.generation \
         AND NOT EXISTS (SELECT 1 FROM update_skip s \
                         WHERE s.file_id = f.file_id \
                           AND s.generation = f.generation)",
        params![target.file_id, target.generation],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Option<i64>>(1)?,
            row.get::<_, Option<i64>>(2)?, row.get::<_, Option<i64>>(3)?)),
    ).optional().context("更新対象の現在の状態を確認できません")?;
    let Some((path, size, modified_sec, modified_nsec)) = row else {
        return Ok(None);
    };

    /*
     * 写真との照合に必要な観測値を取り出す。
     */
    Current::from_catalog(format, &path, [size, modified_sec, modified_nsec])
        .map(Some)
}

///
/// 現行世代の地名再試行に使う登録済み座標を取得する。
/// # 概要
/// 登録済みの本文と索引は地名の結果が得られた後も保持する。
/// # 引数
/// * `connection` - 照会または保存に使用するカタログ接続。
/// * `target` - 選択したファイル ID と世代。
/// # 戻り値
/// 再試行に使用する座標。状態が変わった場合は None。
///
pub(super) fn current_place_retry(
    connection: &Connection,
    target: &Target,
) -> Result<Option<Coordinates>> {
    /*
     * 地名の再試行待ちが、現存・処理済みの現行世代に属するか照合する。
     */
    let row = connection.query_row(
        "SELECT m.latitude, m.longitude FROM image_metadata AS m \
         JOIN file_state AS f ON f.file_id = m.file_id \
         WHERE f.file_id = ?1 AND f.generation = ?2 AND f.present = 1 \
         AND f.processed_generation = f.generation \
         AND m.source_generation = f.generation AND m.place_status = 'retry' \
         AND NOT EXISTS (SELECT 1 FROM update_skip s \
                         WHERE s.file_id = f.file_id \
                           AND s.generation = f.generation)",
        params![target.file_id, target.generation],
        |row| Ok((
            row.get::<_, Option<f64>>(0)?, row.get::<_, Option<f64>>(1)?,
        )),
    ).optional().context("地名の再試行対象を確認できません")?;

    /*
     * 座標は再抽出せず、DB にある有効な組を使う。
     */
    row.map(|(latitude, longitude)| {
        latitude.zip(longitude)
            .and_then(|(lat, lon)| Coordinates::new(lat, lon))
            .context("地名の再試行に必要な登録済み座標がありません")
    }).transpose()
}

///
/// 照合済みの現行世代について地名と地名状態だけを更新する。
/// # 引数
/// * `tx` - 地名再試行対象を確認した書き込みトランザクション。
/// * `target` - 照合済みのファイル ID と世代。
/// * `place` - 確定した地名付与結果。
/// # 戻り値
/// コミット後の診断に使う現行の相対パス BLOB。
///
pub(super) fn store_place(
    tx: &Transaction<'_>,
    target: &Target,
    place: &Place,
) -> Result<Vec<u8>> {
    let (status, name) = place.stored();
    let changed = tx.execute(
        "UPDATE image_metadata SET place_name = ?3, place_status = ?4 \
         WHERE file_id = ?1 AND source_generation = ?2 \
           AND place_status = 'retry'",
        params![target.file_id, target.generation, name, status],
    ).context("地名を更新できません")?;
    ensure!(changed == 1, "地名を更新できる現行世代がありません");
    Ok(tx.query_row(
        "SELECT relative_path FROM file_state WHERE file_id = ?1",
        [target.file_id],
        |row| row.get(0),
    )?)
}

///
/// 削除を確認済みの ID と世代に属する登録情報と状態行を整理する。
/// # 概要
/// トランザクション内で削除済みの状態を再確認し、旧 ID のみを整理する。
/// # 引数
/// * `connection` - ベクトル索引を登録済みの更新接続。
/// * `target` - 実行開始時に選択した削除済みのファイル ID と世代。
/// # 戻り値
/// 整理した行の相対パス BLOB。状態が変わった場合は None。
///
pub(super) fn remove(
    connection: &mut Connection,
    target: &Target,
) -> Result<Option<Vec<u8>>> {
    /*
     * 現存行や別世代を消さないよう、対象の状態を最初に確認する。
     */
    let tx =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let path = tx.query_row(
        "SELECT relative_path FROM file_state \
         WHERE file_id = ?1 AND generation = ?2 AND present = 0",
        params![target.file_id, target.generation],
        |row| row.get(0),
    ).optional().context("削除後処理の対象を確認できません")?;
    let Some(path) = path else { return Ok(None); };

    /*
     * 関連行を先に消去し、最後に状態行を消す。
     */
    let id = target.file_id;
    tx.execute("DELETE FROM image_tags WHERE file_id = ?1", [id])?;
    clear_indexes(&tx, id).context("削除済みファイルの索引を整理できません")?;
    tx.execute("DELETE FROM image_metadata WHERE file_id = ?1", [id])?;
    let changed =
        tx.execute("DELETE FROM file_state WHERE file_id = ?1", [id])?;
    ensure!(changed == 1, "削除済みの状態行を整理できません");
    tx.commit().context("削除後処理を確定できません")?;
    Ok(Some(path))
}

///
/// メタ情報と索引を一体で登録するために整形した1ファイル分の結果。
///
pub(super) struct Registration {
    ///
    /// Exif、地名、画像解析の結果。
    ///
    pub(super) extracted: Extracted,
    ///
    /// 取得できた物体情報の JSON。欠損時は None。
    ///
    objects: Option<String>,
    ///
    /// SQLite のベクトル索引用の要約ベクトル。
    ///
    summary: Vec<u8>,
    ///
    /// SQLite のベクトル索引用の画像ベクトル。
    ///
    image: Vec<u8>,
}

impl Registration {
    ///
    /// DB トランザクションを開始する前に登録値を組み立てる。
    /// # 引数
    /// * `extracted` - Exif、地名、画像解析の結果。
    /// * `summary` - 取得済みの要約ベクトル。
    /// * `image` - 取得済みの画像ベクトル。
    /// # 戻り値
    /// 保存できる形のメタ情報とベクトル。
    ///
    pub(super) fn new(
        extracted: Extracted,
        summary: &[f32],
        image: &[f32],
    ) -> Result<Self> {
        /*
         * JSON とベクトルを索引が受け付ける形式にする。
         */
        let objects = extracted.visual.objects.as_ref()
            .map(serde_json::to_string).transpose()?;
        Ok(Self {
            extracted, objects,
            summary: summary.iter().flat_map(|n| n.to_ne_bytes()).collect(),
            image: image.iter().flat_map(|value| value.to_ne_bytes()).collect(),
        })
    }
}

///
/// 現行状態を確認済みのトランザクション内で抽出結果をすべて反映する。
/// # 引数
/// * `tx` - 保存前の再照合に使った書き込みトランザクション。
/// * `target` - 照合済みのファイル ID と世代。
/// * `registration` - DB の外で抽出・生成した結果。
/// # 戻り値
/// 全テーブルと処理済み世代を更新できた場合は Ok。
///
pub(super) fn store(
    tx: &Transaction<'_>,
    target: &Target,
    registration: &Registration,
) -> Result<()> {
    /*
     * メタ情報本体、タグ、検索索引を同一トランザクションで更新する。
     */
    save_metadata(tx, target, registration)
        .context("メタ情報を保存できません")?;
    replace_tags(tx, target.file_id, &registration.extracted)
        .context("タグを保存できません")?;
    replace_indexes(tx, target.file_id, registration)
        .context("索引を保存できません")?;

    /*
     * すべての登録が成功した対象だけを処理済みとする。
     */
    let changed = tx.execute(
        "UPDATE file_state SET processed_generation = ?2 \
         WHERE file_id = ?1 AND generation = ?2 AND present = 1 \
         AND processed_generation IS NOT generation",
        params![target.file_id, target.generation],
    )?;
    ensure!(changed == 1, "処理済み世代を更新できません");
    Ok(())
}

///
/// 抽出した撮影情報・地名・画像解析をメタ情報本体へ保存する。
/// # 引数
/// * `tx` - 現行状態を照合したトランザクション。
/// * `target` - 照合済みのファイル ID と世代。
/// * `value` - DB 外で用意した抽出結果。
/// # 戻り値
/// メタ情報の挿入・更新結果。
///
fn save_metadata(
    tx: &Transaction<'_>,
    target: &Target,
    value: &Registration,
) -> Result<()> {
    /*
     * 状態と名前を対応させ、座標は緯度と経度の組として保存する。
     */
    let extracted = &value.extracted;
    let (place_status, place_name) = extracted.place.stored();
    let capture = &extracted.capture;

    /*
     * 既存メタ情報があれば、同一 ID の新しい世代へ置き換える。
     */
    tx.execute(
        "INSERT INTO image_metadata (file_id, source_generation, \
            captured_local, offset_minutes, latitude, longitude, place_name, \
            place_status, summary, summary_language, objects_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(file_id) DO UPDATE SET \
            source_generation = excluded.source_generation, \
            captured_local = excluded.captured_local, \
            offset_minutes = excluded.offset_minutes, \
            latitude = excluded.latitude, longitude = excluded.longitude, \
            place_name = excluded.place_name, \
            place_status = excluded.place_status, summary = excluded.summary, \
            summary_language = excluded.summary_language, \
            objects_json = excluded.objects_json",
        params![target.file_id, target.generation, capture.captured_local,
            capture.offset_minutes,
            capture.coordinates.map(|point| point.latitude()),
            capture.coordinates.map(|point| point.longitude()), place_name,
            place_status, extracted.visual.summary,
            extracted.visual.summary_language, value.objects],
    )?;
    Ok(())
}

///
/// 同じファイル ID のタグを撮影対象と撮影状況に分けて入れ替える。
/// # 引数
/// * `tx` - 保存用トランザクション。
/// * `id` - ファイル ID。
/// * `value` - 検証済みのタグを持つ抽出結果。
/// # 戻り値
/// タグの入れ替え結果。
///
fn replace_tags(
    tx: &Transaction<'_>,
    id: i64,
    value: &Extracted,
) -> Result<()> {
    /*
     * 以前のタグを除き、検証済みのタグを分類ごとに保存する。
     */
    tx.execute("DELETE FROM image_tags WHERE file_id = ?1", [id])?;
    let mut insert = tx.prepare(
        "INSERT INTO image_tags (file_id, kind, tag) VALUES (?1, ?2, ?3)",
    )?;
    for (kind, tags) in [
        ("subject", &value.visual.subject_tags),
        ("scene", &value.visual.scene_tags),
    ] {
        for tag in tags {
            insert.execute(params![id, kind, tag])?;
        }
    }
    Ok(())
}

///
/// 同じファイル ID の全文・ベクトル索引をすべて入れ替える。
/// # 引数
/// * `tx` - 保存用トランザクション。
/// * `id` - ファイル ID。
/// * `value` - 検査済みの要約テキストとベクトル。
/// # 戻り値
/// 索引の入れ替え結果。
///
fn replace_indexes(
    tx: &Transaction<'_>,
    id: i64,
    value: &Registration,
) -> Result<()> {
    /*
     * 仮想テーブルの既存行を消去し、対応する新しい情報を挿入する。
     */
    clear_indexes(tx, id)?;
    tx.execute("INSERT INTO summary_fts (rowid, summary) VALUES (?1, ?2)",
        params![id, value.extracted.visual.summary])?;
    for (table, vector) in [
        ("summary_vec", &value.summary),
        ("image_vec", &value.image),
    ] {
        tx.execute(
            &format!("INSERT INTO {table} (rowid, embedding) VALUES (?1, ?2)"),
            params![id, vector],
        )?;
    }
    Ok(())
}

///
/// ファイル ID の全文索引と両ベクトル索引を整理する。
/// # 引数
/// * `tx` - 置き換えまたは削除の書き込みトランザクション。
/// * `id` - 整理するファイル ID。
/// # 戻り値
/// すべての索引から既存行を消去できた場合は Ok。
///
fn clear_indexes(tx: &Transaction<'_>, id: i64) -> Result<()> {
    tx.execute("DELETE FROM summary_fts WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM summary_vec WHERE rowid = ?1", [id])?;
    tx.execute("DELETE FROM image_vec WHERE rowid = ?1", [id])?;
    Ok(())
}
