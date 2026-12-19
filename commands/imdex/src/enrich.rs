/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 登録済みの現行世代について物体情報を補間する。
//!

use std::fs;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use tokio::runtime::Runtime;

use imdex_core::config::Config;
use imdex_core::db::{self, PathFormat};
use imdex_core::logging::RunLogger;

use crate::catalog::Current;
use crate::extract::{Extractor, prepare_jpeg};
use crate::image_skip;
use crate::llm::{DetectedObject, missing_fields, needs_enrichment};
use crate::source::Source;
use crate::update::{image_limit, runtime};

/// 登録済みでスキップ設定が有効でない現行世代を照合する検索条件。
const CURRENT_GENERATIONS: &str = " FROM file_state AS f
    JOIN image_metadata AS m ON m.file_id = f.file_id
    WHERE f.present = 1 AND f.generation = f.processed_generation
    AND f.generation = m.source_generation
    AND NOT EXISTS (SELECT 1 FROM update_skip s
                    WHERE s.file_id = f.file_id
                      AND s.generation = f.generation)";

/// 選択時点のファイル ID と世代。
struct Target {
    /// カタログのファイル ID。
    id: i64,
    /// 対象の登録済み世代。
    generation: i64,
}

/// 一件の補間の結果。
enum Outcome {
    /// 画像の状態が変化した。
    Stale,
    /// 物体情報を処理できたかどうかと未取得項目数。
    Reviewed { updated: bool, pending: usize },
}

/// 物体情報を補うコマンドを実行する。
/// # 引数
/// * config - 解決済みの設定。
/// * logger - ログを保持するロガー。
/// # 戻り値
/// 補間の実行結果。
pub fn run(config: Config, logger: &mut RunLogger) -> Result<()> {
    let root = fs::canonicalize(&config.root)
        .context("物体情報補間の管理ルートを解決できません")?;
    ensure!(root.is_dir(), "管理ルートがディレクトリではありません");
    logger.start(&root, "imdex-enrich");
    let started = Instant::now();
    log::info!("物体情報の補間を開始します: {}", root.display());

    /*
     * 実行結果を成功時と失敗時の両方で記録する。
     */
    let result = enrich_catalog(&root, &config, logger);
    let status = if result.is_ok() { "正常" } else { "失敗" };
    log::info!(
        "物体情報の補間を終了します: {status} elapsed_ms={:.3}",
        started.elapsed().as_secs_f64() * 1000.0,
    );
    result
}

/// 未取得のある登録済みの現行世代を選び、一件ずつ照会する。
/// # 概要
/// 対象を先に選び、画像ごとに確定・保留・失敗を集計する。
/// # 引数
/// * root - 管理ルート。
/// * config - 解決済みの設定。
/// * logger - 個別エラーの出力先。
/// # 戻り値
/// 全対象を処理できたかどうか。
fn enrich_catalog(
    root: &Path,
    config: &Config,
    logger: &RunLogger,
) -> Result<()> {
    /*
     * 開始時点の読取スナップショットで補間対象を確定する。
     */
    let mut connection = db::open_read_write(root)?;
    let format = PathFormat::read(&connection)?;
    let targets = select_targets(&connection)?;
    log::info!("物体情報の補間対象: {} 件", targets.len());
    if targets.is_empty() {
        return Ok(());
    }

    /*
     * 一件の失敗後も他の対象を処理し、残る欠損を記録する。
     */
    let mut enricher = Enricher {
        root, format, limit: image_limit(&config.values)?,
        extractor: Extractor::new(&config.values), runtime: None,
    };
    let (mut updated, mut deferred, mut failed) = (0, 0, 0);
    for target in &targets {
        let Target { id, generation } = *target;
        match enricher.process(&mut connection, target) {
            Ok(Outcome::Stale) => {
                deferred += 1;
                log::warn!("世代・実体・保存値またはスキップ設定の変化により保留: ID={id} 世代={generation}");
            }
            Ok(Outcome::Reviewed { updated: applied, pending }) => {
                updated += usize::from(applied);
                if pending > 0 {
                    deferred += 1;
                    log::warn!("未取得の項目={pending}: ID={id} 世代={generation}");
                }
                if applied {
                    log::info!("物体情報を補間: ID={id} 世代={generation}");
                }
            }
            Err(error) => {
                failed += 1;
                logger.error(&error.context(format!(
                    "物体情報の補間: ID={id} 世代={generation}",
                )));
            }
        }
    }
    log::info!("補間結果: 確定={updated} 保留={deferred} 失敗={failed}");
    ensure!(failed == 0, "{failed} 件の物体情報を補間できませんでした");
    Ok(())
}

/// 一回の実行で共用する画像解析の処理環境。
struct Enricher<'a> {
    /// 正規化した管理ルート。
    root: &'a Path,
    /// DB のパス形式。
    format: PathFormat,
    /// 送信画像の総画素数上限。
    limit: u64,
    /// 画像解析の接続。
    extractor: Extractor<'a>,
    /// 最初の照会で初期化するランタイム。
    runtime: Option<Runtime>,
}

impl Enricher<'_> {
    /// 画像を照会し、現行の実体に補間結果を公開する。
    /// # 概要
    /// 照会時の世代とファイルを保持し、確定の直前に再照合する。
    /// # 引数
    /// * connection - カタログの書き込み接続。
    /// * target - 選択した対象。
    /// # 戻り値
    /// 反映、保留、または失敗。
    fn process(
        &mut self,
        connection: &mut Connection,
        target: &Target,
    ) -> Result<Outcome> {
        /*
         * 現行のパス、保存済みの物体、読み取った JPEG の実体を保持する。
         */
        let Some((current, raw)) =
            current_entry(connection, self.format, target)?
        else { return Ok(Outcome::Stale); };
        let objects = decode_objects(raw.as_deref())?;
        if !needs_enrichment(&objects) {
            return Ok(Outcome::Reviewed { updated: false, pending: 0 });
        }
        let Some(source) = Source::read(self.root, &current)? else {
            return Ok(Outcome::Stale);
        };
        let jpeg = prepare_jpeg(&source.jpeg, self.limit)?.jpeg;
        /* 準備中に設定が変わった画像には外部照会を行わない。 */
        if !image_skip::can_process(connection, target.id, target.generation)? {
            return Ok(Outcome::Stale);
        }
        let runtime = runtime(&mut self.runtime)?;
        let client = self.extractor.vision()?;
        let updated = runtime.block_on(client.enrich(&jpeg))?;
        let pending = missing_fields(&updated);
        let json = serde_json::to_string(&updated)
            .context("補間後の物体情報を JSON にできません")?;

        /*
         * 現行世代・実体・保存値とスキップ設定を確定直前に照合する。
         */
        let tx =
            connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((current, current_raw)) =
            current_entry(&tx, self.format, target)?
        else { return Ok(Outcome::Stale); };
        if raw != current_raw || !source.matches(self.root, &current)? {
            return Ok(Outcome::Stale);
        }
        if raw.as_deref() == Some(json.as_str()) {
            return Ok(Outcome::Reviewed { updated: false, pending });
        }
        tx.execute(
            "UPDATE image_metadata SET objects_json = ?3
             WHERE file_id = ?1 AND source_generation = ?2",
            params![target.id, target.generation, json],
        )?;
        tx.commit()?;
        Ok(Outcome::Reviewed { updated: true, pending })
    }
}

/// 登録済みの現行世代から未取得の対象を選ぶ。
/// # 引数
/// * connection - カタログの接続。
/// # 戻り値
/// 補間対象。保存値の異常も個別診断の対象として返す。
fn select_targets(connection: &Connection) -> Result<Vec<Target>> {
    let mut query = connection.prepare(&format!(
        "SELECT f.file_id, f.generation, m.objects_json
        {CURRENT_GENERATIONS} ORDER BY f.file_id",
    ))?;
    let rows = query.query_map([], |row| {
        let target = Target { id: row.get(0)?, generation: row.get(1)? };
        Ok((target, row.get::<_, Option<String>>(2)?))
    })?;

    /*
     * 有効な空配列と欠損のないリストは照会対象から外す。
     */
    let mut targets = Vec::new();
    for row in rows {
        let (target, raw) = row?;
        if !matches!(decode_objects(raw.as_deref()), Ok(objects)
                     if !needs_enrichment(&objects))
        {
            targets.push(target);
        }
    }
    Ok(targets)
}

/// 選択時点の世代が現行ならパスと保存済みの物体情報を取得する。
/// # 引数
/// * connection - 読取接続または確定用トランザクション。
/// * format - ルート相対パスの形式。
/// * target - 選択した ID と世代。
/// # 戻り値
/// 現行のパスと観測値、物体情報。対象が変化していれば None。
fn current_entry(
    connection: &Connection,
    format: PathFormat,
    target: &Target,
) -> Result<Option<(Current, Option<String>)>> {
    let row = connection.query_row(
        &format!(
            "SELECT f.relative_path, f.size_bytes, f.modified_sec,
                    f.modified_nsec, m.objects_json
             {CURRENT_GENERATIONS} AND f.file_id = ?1 AND f.generation = ?2",
        ),
        params![target.id, target.generation],
        |row| Ok((row.get::<_, Vec<u8>>(0)?,
                  [row.get(1)?, row.get(2)?, row.get(3)?],
                  row.get(4)?)),
    ).optional()?;
    row.map(|(path, observed, raw)| {
        Ok((Current::from_catalog(format, &path, observed)?, raw))
    }).transpose()
}

/// 保存済みの有効な物体リストを読み、SQL の NULL は未取得とする。
/// # 引数
/// * raw - `objects_json` 列の値。
/// # 戻り値
/// 取得済みの物体リスト、未取得、または保存値の異常。
fn decode_objects(raw: Option<&str>) -> Result<Option<Vec<DetectedObject>>> {
    raw.map(serde_json::from_str).transpose()
        .context("保存済みの物体情報を読み込めません")
}
