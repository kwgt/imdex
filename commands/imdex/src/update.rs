/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 更新コマンドの起動と排他制御を行う。
//!

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use clap::ValueEnum;
use rusqlite::{Connection, TransactionBehavior};
use tokio::runtime::Runtime;
use toml::Table;

use embedding::{IMAGE, SUMMARY, Session, configured_profile};

use imdex_core::config::{
    Config, DEFAULT_MAX_CONCURRENT_REQUESTS, DEFAULT_MAX_IMAGE_PIXELS,
};
use imdex_core::db::{self, PathFormat};
use imdex_core::logging::RunLogger;
use revgeo::Coordinates;

use crate::catalog::{self, Registration, Target, TargetKind};
use crate::extract::{ApiTimings, Extractor, Place};
use crate::image_skip;
use crate::llm::{PromptMode, VisualMetadata};
use crate::rebuild::Plan;
use crate::source::Source;

pub(crate) mod interval;
mod pipeline;

use self::interval::Pacing;
use self::pipeline::{IN_FLIGHT, Ready, Response};

#[cfg(test)]
mod tests;

/// 送信用 JPEG と画像解析 API の設定。
#[derive(Clone, Copy)]
struct VisionOptions {
    /// 送信用 JPEG の総画素数上限。
    max_image_pixels: u64,
    /// 初回の画像解析モード。
    mode: PromptMode,
    /// 同時に処理する画像数の上限。再試行も同じ枠を使う。
    concurrency: usize,
}

impl Default for VisionOptions {
    fn default() -> Self {
        Self {
            max_image_pixels: DEFAULT_MAX_IMAGE_PIXELS,
            mode: PromptMode::default(),
            concurrency: DEFAULT_MAX_CONCURRENT_REQUESTS,
        }
    }
}

impl VisionOptions {
    ///
    /// 画像解析に使用する合成済み設定を検証する。
    /// # 概要
    /// 項目ごとに省略時の既定値を補う。
    /// # 引数
    /// * config - 共通とローカルを合成した設定値。
    /// # 戻り値
    /// 解決した設定、または型と範囲のエラー。
    ///
    fn read(config: &Table, cli_mode: Option<PromptMode>) -> Result<Self> {
        let mut options = Self {
            max_image_pixels: image_limit(config)?,
            mode: cli_mode.unwrap_or_default(),
            ..Self::default()
        };
        let Some(llm) = config.get("llm") else { return Ok(options); };
        let table = llm.as_table().context("llm はテーブルで指定してください")?;

        /*
         * CLI を優先し、使うモードと同時数を検証する。
         */
        if cli_mode.is_none() && let Some(value) = table.get("prompt_mode") {
            let value = value.as_str()
                .context("llm.prompt_mode は文字列で指定してください")?;
            options.mode = PromptMode::from_str(value, false)
                .map_err(|error| anyhow!("llm.prompt_mode: {error}"))?;
        }
        if let Some(value) = table.get("max_concurrent_requests") {
            options.concurrency = match value.as_integer() {
                Some(1) => 1,
                Some(2) => 2,
                _ => anyhow::bail!(concat!("llm.max_concurrent_requests は",
                    "整数の 1 または 2 を指定してください")),
            };
        }
        Ok(options)
    }
}

/// 合成済み設定から送信用 JPEG の画素数上限を読む。
/// # 引数
/// * config - 合成済みの設定値。
/// # 戻り値
/// 有効な画素数上限、または設定の誤り。
pub(super) fn image_limit(config: &Table) -> Result<u64> {
    let Some(llm) = config.get("llm") else {
        return Ok(DEFAULT_MAX_IMAGE_PIXELS);
    };
    let table = llm.as_table().context("llm はテーブルで指定してください")?;
    let Some(value) = table.get("max_image_pixels") else {
        return Ok(DEFAULT_MAX_IMAGE_PIXELS);
    };
    value.as_integer().and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0)
        .context("llm.max_image_pixels は正の整数で指定してください")
}

///
/// 初期化済み DB を開き、排他制御下で更新対象を処理する。
/// # 概要
/// 共通処理で DB を検査し、実行中は同じ DB に対する更新を直列化する。
/// # 引数
/// * `config` - 共通設定と管理ルート固有設定を合成した値。
/// * `cli_mode` - CLI で明示した画像解析モード。
/// * `cli_interval` - CLI で指定した稼働・休止時間（秒）。
/// * `logger` - コマンド終了まで保持する共通ロガー。
/// # 戻り値
/// 更新が完了すれば Ok、または管理ルート・DB・更新のエラー。
///
pub fn run(
    config: Config,
    cli_mode: Option<PromptMode>,
    cli_interval: Option<[NonZeroU64; 2]>,
    logger: &mut RunLogger,
) -> Result<()> {
    /*
     * 管理ルートを確定して処理ログを開始する。
     */
    let root = fs::canonicalize(&config.root).with_context(|| {
        format!("管理ルートを解決できません: {}", config.root.display())
    })?;
    ensure!(
        root.is_dir(),
        "管理ルートがディレクトリではありません: {}",
        root.display()
    );
    logger.start(&root, "imdex-update");
    log::info!("メタ情報の更新を開始します: {}", root.display());
    let started = Instant::now();

    /*
     * 処理に失敗した場合も、その実行の終了を処理ログに記録する。
     */
    let result = Pacing::read(&config.values, cli_interval).and_then(|mut pacing| {
        run_catalog(&root, &config.values, cli_mode, &mut pacing, logger)
    });
    let status = if result.is_ok() { "正常" } else { "失敗" };
    log::info!(
        "メタ情報の更新を終了します: {status} elapsed_ms={:.3}",
        started.elapsed().as_secs_f64() * 1_000.0,
    );
    result
}

///
/// 管理ルートのカタログを開いて更新する。
/// # 概要
/// 排他制御を保持したまま必要な索引切替と各対象の処理を実行する。
/// # 引数
/// * `root` - 正規化した管理ルート。
/// * `config` - 合成済みの設定。
/// * `cli_mode` - CLI で明示した画像解析モード。
/// * `pacing` - 稼働・休止の状態。
/// * `logger` - 継続可能な問題と個別失敗の記録に使うロガー。
/// # 戻り値
/// 索引と対象の処理結果。
///
fn run_catalog(
    root: &Path,
    config: &Table,
    cli_mode: Option<PromptMode>,
    pacing: &mut Pacing,
    logger: &RunLogger,
) -> Result<()> {
    /*
     * 初期化済み DB と、その相対パス形式を確認する。
     */
    let mut connection = db::open_read_write(root)?;
    let format = PathFormat::read(&connection)?;

    /*
     * 別の更新実行を排除した状態で、処理する ID と世代を確定する。
     */
    let _lock = acquire_lock(root)?;
    image_skip::remove_old(&connection)?;
    let (targets, skipped) = catalog::select_targets(&connection)?;
    {
        let mut output = io::stdout().lock();
        writeln!(output, "スキップ件数: {skipped}")?;
        output.flush()?;
    }
    let summary_profile = configured_profile(config, "text_model", SUMMARY)?;
    let image_profile = configured_profile(config, "image_model", IMAGE)?;
    let plan =
        Plan::read(&mut connection, format, summary_profile, image_profile)?;
    let extract =
        targets.iter().any(|target| target.kind == TargetKind::Extract);
    let vision = if extract {
        let vision = VisionOptions::read(config, cli_mode)?;
        let limit = vision.max_image_pixels;
        log::info!("画像解析の送信画像上限: {limit} 画素");
        log::info!(
            "画像解析の初回モード: {:?} 同時実行上限: {}",
            vision.mode, vision.concurrency,
        );
        vision
    } else {
        VisionOptions::default()
    };
    let indexes =
        targets.iter().any(|item| item.kind != TargetKind::RetryPlace);
    if plan.needed() || indexes {
        db::register_vec(&connection)?;
    }

    /*
     * 通常登録前に索引を切り替え、同じモデルのセッションを使う。
     */
    let mut embedding = plan.session();
    if plan.needed() {
        log::info!("ベクトル索引の再構築を開始します");
        plan.rebuild(&mut connection, format, root, &mut embedding, pacing)?;
        log::info!("ベクトル索引の切替を確定しました");
    }
    run_targets(
        &mut connection, format, root, config, vision,
        &mut embedding, &targets, pacing, logger,
    )
}

///
/// 外部照会のクライアントとランタイムを再利用する。
///
struct Remote<'a> {
    ///
    /// LLM と地名の非同期クライアントを実行するランタイム。
    ///
    runtime: Option<Runtime>,
    ///
    /// 同一実行内でクライアントを再利用する抽出器。
    ///
    extractor: Extractor<'a>,
}

impl<'a> Remote<'a> {
    ///
    /// 抽出と地名付与に使うリソースを遅延初期化する準備をする。
    /// # 引数
    /// * `config` - 合成済みの設定値。
    /// # 戻り値
    /// この実行に使用する環境。
    ///
    fn new(config: &'a Table) -> Self {
        Self {
            runtime: None,
            extractor: Extractor::new(config),
        }
    }

    ///
    /// 準備した JPEG の画像解析を行う。
    /// # 引数
    /// * `jpeg` - 送信用 JPEG。
    /// * `mode` - 初回の画像解析モード。
    /// * `timings` - 照会にかかった時間の記録先。
    /// # 戻り値
    /// 画像解析の結果、または照会エラー。
    ///
    fn analyze(
        &mut self,
        jpeg: &[u8],
        mode: PromptMode,
        timings: &mut ApiTimings,
    ) -> Result<VisualMetadata> {
        let runtime = runtime(&mut self.runtime)?;
        runtime.block_on(self.extractor.analyze(jpeg, mode, timings))
    }

    ///
    /// 登録済みの座標から地名だけを取得する。
    /// # 引数
    /// * `coordinates` - 再試行対象の座標。
    /// # 戻り値
    /// 地名付与の結果、または処理エラー。
    ///
    fn lookup_place(&mut self, coordinates: Coordinates) -> Result<Place> {
        let runtime = runtime(&mut self.runtime)?;
        runtime.block_on(self.extractor.lookup_place(coordinates))
    }
}

///
/// 外部 API を初めて使う時点でランタイムを作り、実行内で再利用する。
/// # 引数
/// * `slot` - 作成したランタイムを保持する場所。
/// # 戻り値
/// 実行可能なランタイム、または初期化エラー。
///
pub(super) fn runtime(slot: &mut Option<Runtime>) -> Result<&Runtime> {
    Ok(match slot {
        Some(runtime) => runtime,
        slot @ None => slot.insert(tokio::runtime::Builder::new_current_thread()
            .enable_all().build().context("抽出用ランタイムを開始できません")?),
    })
}

///
/// 選択した1件の処理結果。
///
enum Outcome {
    ///
    /// 対象を処理して DB に確定した。
    ///
    Applied,
    ///
    /// 新しいメタ情報を登録し、地名だけ再試行待ちにした。
    ///
    AppliedWithPlaceRetry,
    ///
    /// 地名の一時失敗が続いており、次回実行で再試行する。
    ///
    RetryLater,
    ///
    /// 現行世代やファイルの実体が変わり、今回の更新を保留した。
    ///
    Stale,
}

///
/// 実行内での対象ごとの確定・保留・エラーの件数。
///
#[derive(Default)]
struct Counts {
    ///
    /// 新しいメタ情報を登録した件数。
    ///
    registered: usize,
    ///
    /// 再試行によって地名を確定した件数。
    ///
    places: usize,
    ///
    /// 削除後処理を確定した件数。
    ///
    removed: usize,
    ///
    /// 地名の一時失敗で次回の再試行を残した件数。
    ///
    retry: usize,
    ///
    /// 競合または現行性を確認できず保留した件数。
    ///
    stale: usize,
    ///
    /// 対象の処理が失敗した件数。
    ///
    failed: usize,
}

impl Counts {
    ///
    /// 今回の対象処理の確定結果を数える。
    /// # 引数
    /// * `kind` - 実行した処理種別。
    /// * `outcome` - 処理した結果。
    /// # 戻り値
    /// なし。
    ///
    fn record(&mut self, kind: &TargetKind, outcome: Outcome) {
        match outcome {
            Outcome::Applied => match kind {
                TargetKind::Extract => self.registered += 1,
                TargetKind::RetryPlace => self.places += 1,
                TargetKind::Remove => self.removed += 1,
            },
            Outcome::AppliedWithPlaceRetry => {
                self.registered += 1;
                self.retry += 1;
            }
            Outcome::RetryLater => self.retry += 1,
            Outcome::Stale => self.stale += 1,
        }
    }
}

///
/// 対象を選択順に投入し、単一の接続で結果を確定する。
/// # 概要
/// 画像準備とリモート照会は並行し、書込みと集計は呼出側で行う。
/// # 引数
/// * connection - 固定 DB の書き込み接続。
/// * format - カタログのパス形式。
/// * root - 正規化した管理ルート。
/// * config - 合成済みの外部照会設定。
/// * vision - 送信用 JPEG と画像解析 API の設定。
/// * embedding - 索引再構築にも使用した実行内セッション。
/// * targets - 実行開始時に選択した対象。
/// * pacing - 稼働・休止の状態。
/// * logger - 失敗や保留の診断に使うロガー。
/// # 戻り値
/// 全対象の処理結果。
///
fn run_targets(
    connection: &mut Connection,
    format: PathFormat,
    root: &Path,
    config: &Table,
    vision: VisionOptions,
    embedding: &mut Session,
    targets: &[Target],
    pacing: &mut Pacing,
    logger: &RunLogger,
) -> Result<()> {
    /*
     * 各工程の待ち行列とワーカーを用意する。
     */
    let models = Mutex::new(embedding);
    let models = &models;
    let recheck = Mutex::new(db::open_read_only(root)?);
    let recheck = &recheck;
    log::info!("選択した更新対象: {} 件", targets.len());
    let mut state = TargetLoop {
        connection, format, root, models, logger, counts: Counts::default(),
        reported: 0, total: targets.len(),
    };
    thread::scope(|scope| -> Result<()> {
        let (jobs, load_jobs) = sync_channel(IN_FLIGHT);
        let (prepared, api_jobs) = sync_channel(IN_FLIGHT);
        let (results, ready) = sync_channel(IN_FLIGHT);
        let load_worker = scope.spawn(move || {
            pipeline::prepare(
                root, format, vision.max_image_pixels, models, load_jobs,
                prepared,
            )
        });
        let api_worker = scope.spawn(move || {
            pipeline::analyze(config, vision, recheck, api_jobs, results);
        });

        /*
         * 入出力の端を閉じてから join し、途中失敗でも送信待ちを解除する。
         */
        let result = state.drive(targets, jobs, ready, config, pacing);
        let loaded = load_worker.join();
        let analyzed = api_worker.join();
        loaded.map_err(|_| anyhow!("画像準備ワーカーが異常終了しました"))??;
        ensure!(analyzed.is_ok(), "画像解析ワーカーが異常終了しました");
        result
    })?;

    /*
     * ログの既存集計を保ち、終了時に再実行で選ばれる件数を表示する。
     */
    let counts = state.counts;
    log::info!(
        concat!("更新結果: 登録={} 地名更新={} 削除={} ",
                "再試行待ち={} 保留={} 失敗={}"),
        counts.registered, counts.places, counts.removed, counts.retry,
        counts.stale, counts.failed,
    );
    log::info!(
        "終了時の要処理件数: {}",
        catalog::select_targets(state.connection)?.0.len(),
    );
    ensure!(
        counts.failed == 0,
        "{} 件の画像メタ情報を更新できませんでした", counts.failed,
    );
    Ok(())
}

/// DB 書き込みと対象進捗を管理する。
struct TargetLoop<'a, 'm> {
    /// 唯一の書き込み接続。
    connection: &'a mut Connection,
    /// カタログのパス形式。
    format: PathFormat,
    /// 解決済みの管理ルート。
    root: &'a Path,
    /// 両 Embedding モデルの実行単位セッション。
    models: &'a Mutex<&'m mut Session>,
    /// 診断出力。
    logger: &'a RunLogger,
    /// 成功、失敗と保留の集計。
    counts: Counts,
    /// 処理結果を記録した件数。
    reported: usize,
    /// 初回に選択した対象の総数。
    total: usize,
}

impl TargetLoop<'_, '_> {
    ///
    /// 通常抽出を上限まで投入し、他の処理の前には結果を回収する。
    /// # 引数
    /// * targets - 選択したすべての対象。
    /// * jobs - 画像準備に渡す対象の送信先。
    /// * ready - 外部照会を終えた対象の受信元。
    /// * config - 地名だけの再試行に使う設定。
    /// * pacing - 稼働・休止の状態。
    /// # 戻り値
    /// 対象の処理結果をすべて回収できたか。
    ///
    fn drive<'t>(
        &mut self,
        targets: &'t [Target],
        jobs: SyncSender<&'t Target>,
        ready: Receiver<Response<'t, Ready>>,
        config: &Table,
        pacing: &mut Pacing,
    ) -> Result<()> {
        /*
         * 通常抽出を投入し、処理中件数を上限以内にする。
         */
        let mut in_flight = 0;
        let mut remote = Remote::new(config);
        for target in targets {
            pacing.before_work(|| self.drain(&ready, &mut in_flight))?;
            match target.kind {
                TargetKind::Extract => {
                    jobs.send(target).map_err(|_| {
                        anyhow!("画像準備ワーカーとの接続が切れました")
                    })?;
                    in_flight += 1;
                    if in_flight == IN_FLIGHT {
                        self.receive(&ready)?;
                        in_flight -= 1;
                    }
                }
                /*
                 * 地名だけの再試行と削除は従来の順序で確定する。
                 */
                TargetKind::RetryPlace | TargetKind::Remove => {
                    self.drain(&ready, &mut in_flight)?;
                    let result = if target.kind == TargetKind::RetryPlace {
                        retry_place(
                            self.connection, self.format, target,
                            &mut remote, self.logger,
                        )
                    } else {
                        remove(self.connection, self.format, target)
                    };
                    self.record(target, result);
                }
            }
        }
        self.drain(&ready, &mut in_flight)
    }

    ///
    /// 投入済みの対象をすべて回収して処理結果を確定する。
    /// # 引数
    /// * `ready` - 外部照会結果の受信元。
    /// * `in_flight` - 回収していない件数。
    /// # 戻り値
    /// 投入済みの結果をすべて回収できれば Ok。
    ///
    fn drain(
        &mut self,
        ready: &Receiver<Response<'_, Ready>>,
        in_flight: &mut usize,
    ) -> Result<()> {
        for _ in 0..std::mem::take(in_flight) {
            self.receive(ready)?;
        }
        Ok(())
    }

    ///
    /// 一つの画像解析結果を受け取り、継続可能なエラーも集計する。
    /// # 引数
    /// * ready - 外部照会結果の受信元。
    /// # 戻り値
    /// 受信に成功すれば Ok。
    ///
    fn receive(&mut self, ready: &Receiver<Response<'_, Ready>>) -> Result<()> {
        let (target, ready) = ready.recv()
            .context("画像解析ワーカーとの接続が切れました")?;
        let result = ready.and_then(|outcome| match outcome {
            Some(ready) => self.register(target, ready),
            None => Ok(Outcome::Stale),
        });
        self.record(target, result);
        Ok(())
    }

    ///
    /// 要約 Embedding を生成し、画像の結果を確定する。
    /// # 引数
    /// * target - 確定するファイル ID と世代。
    /// * ready - 同一実体から生成したメタ情報と画像 Embedding。
    /// # 戻り値
    /// 確定または保留の結果、またはエラー。
    ///
    fn register(&mut self, target: &Target, ready: Ready) -> Result<Outcome> {
        /*
         * CPU の推論と符号化が完了するまで DB を書き込まない。
         */
        if !image_skip::can_process(
            self.connection, target.file_id, target.generation,
        )? {
            return Ok(Outcome::Stale);
        }
        let summary = {
            let passage = format!("passage: {}", ready.metadata.visual.summary);
            let mut session = self.models.lock().map_err(|_| {
                anyhow!("Embedding セッションを取得できません")
            })?;
            let started = Instant::now();
            let result = session.text_vector(&passage);
            stage(target, "text_embedding", started.elapsed());
            result?
        };
        let value = Registration::new(ready.metadata, &summary, &ready.image)?;

        /*
         * 確定時の照合とトランザクションを一つの区間として測る。
         */
        let started = Instant::now();
        let result = commit_registration(
            self.connection, self.format, self.root, target,
            &ready.source, value, self.logger,
        );
        stage(target, "commit", started.elapsed());
        result
    }

    ///
    /// 対象ごとの診断を記録し、一定件数ごとに進捗を表示する。
    /// # 引数
    /// * target - 診断に使用する対象。
    /// * result - 対象の処理結果。
    /// # 戻り値
    /// なし。
    ///
    fn record(&mut self, target: &Target, result: Result<Outcome>) {
        /*
         * 確定、保留または個別エラーを集計する。
         */
        let id = target.file_id;
        let generation = target.generation;
        let kind = target.kind.description();
        let subject = format!("{kind} ID={id} 世代={generation}");
        match result {
            Ok(outcome) => {
                if matches!(outcome, Outcome::Stale) {
                    self.logger.warn(&format!(
                        "状態が変化したため登録を保留: {subject}"
                    ));
                }
                self.counts.record(&target.kind, outcome);
            }
            Err(error) => {
                self.logger.error(&error.context(subject));
                self.counts.failed += 1;
            }
        }

        /*
         * 開始時に選んだ対象について、未回収の件数を記録する。
         */
        self.reported += 1;
        if self.reported.is_multiple_of(25) || self.reported == self.total {
            log::info!(
                "更新進捗: 処理結果={}/{} 未確認={} 登録={} 保留={} 失敗={}",
                self.reported, self.total, self.total - self.reported,
                self.counts.registered, self.counts.stale, self.counts.failed,
            );
        }
    }
}

///
/// 対象と工程に対応する経過時間を DEBUG ログへ出力する。
/// # 引数
/// * target - 対象のファイル ID と世代。
/// * name - 工程名。
/// * duration - 計測した時間。
/// # 戻り値
/// なし。
///
fn stage(target: &Target, name: &str, duration: Duration) {
    log::debug!(
        "計時: ID={} 世代={} 工程={name} elapsed_ms={:.3}",
        target.file_id, target.generation, duration.as_secs_f64() * 1_000.0,
    );
}

///
/// 登録済みの現行世代について地名だけを再試行する。
/// # 概要
/// API はトランザクション外で呼び、確定直前に世代・状態・座標を照合する。
/// # 引数
/// * `connection` - 更新先 DB の接続。
/// * `format` - 相対パスを診断に表示するときの形式。
/// * `target` - 再試行に選んだファイル ID と世代。
/// * `remote` - 地名の非同期照会に使用する実行環境。
/// * `logger` - 一時失敗を記録するロガー。
/// # 戻り値
/// 確定・再試行・保留の別、または処理エラー。
///
fn retry_place(
    connection: &mut Connection,
    format: PathFormat,
    target: &Target,
    remote: &mut Remote<'_>,
    logger: &RunLogger,
) -> Result<Outcome> {
    /*
     * 既存の座標だけで照会し、一時失敗は次回へ回す。
     */
    let Some(coordinates) = catalog::current_place_retry(connection, target)?
    else {
        return Ok(Outcome::Stale);
    };
    let result = remote.lookup_place(coordinates)?;
    if let Place::Retry(error) = &result {
        let current = catalog::current_place_retry(connection, target)?;
        if current != Some(coordinates) {
            return Ok(Outcome::Stale);
        }
        let id = target.file_id;
        let generation = target.generation;
        logger.warn(&format!(
            "ID={id} 世代={generation} の地名を次回再試行します: {error:#}"
        ));
        return Ok(Outcome::RetryLater);
    }

    /*
     * 確定した地名は、同じ現行世代で再試行待ちの行に限り反映する。
     */
    let tx =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if catalog::current_place_retry(&tx, target)? != Some(coordinates) {
        return Ok(Outcome::Stale);
    }
    let path = catalog::store_place(&tx, target, &result)?;
    tx.commit().context("地名の再試行結果を確定できません")?;
    log_applied(target, format.decode(&path));
    Ok(Outcome::Applied)
}

///
/// 生成済みのメタ情報を照合した現行世代に確定する。
/// # 概要
/// ID・世代と同じファイル実体を確認できる場合だけ結果を公開する。
/// # 引数
/// * connection - 更新先の DB 接続。
/// * format - カタログの相対パス形式。
/// * root - 正規化した管理ルート。
/// * target - 抽出対象のファイル ID と世代。
/// * source - 読んだファイルの実体。
/// * value - 確定するメタ情報と索引の値。
/// * logger - 地名の一時失敗を記録するロガー。
/// # 戻り値
/// 登録・再試行待ち・保留の別、または処理エラー。
///
fn commit_registration(
    connection: &mut Connection,
    format: PathFormat,
    root: &Path,
    target: &Target,
    source: &Source,
    value: Registration,
    logger: &RunLogger,
) -> Result<Outcome> {
    /*
     * 書き込み中に現行の ID・世代・状態・ファイル実体を再確認する。
     */
    let tx =
        connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(current) = catalog::current_extract(&tx, format, target)? else {
        return Ok(Outcome::Stale);
    };
    if !source.matches(root, &current)? {
        return Ok(Outcome::Stale);
    }
    catalog::store(&tx, target, &value)?;
    tx.commit().context("メタ情報の更新を確定できません")?;
    log_applied(target, Ok(current.path));
    if let Place::Retry(error) = &value.extracted.place {
        let id = target.file_id;
        let generation = target.generation;
        logger.warn(&format!(
            "ID={id} 世代={generation} の地名取得は再試行待ちです: {error:#}"
        ));
        return Ok(Outcome::AppliedWithPlaceRetry);
    }
    Ok(Outcome::Applied)
}

///
/// 削除後処理を確定し、確定した対象を記録する。
/// # 引数
/// * `connection` - 更新先 DB の接続。
/// * `format` - DB の相対パス形式。
/// * `target` - 整理する削除済みの ID と世代。
/// # 戻り値
/// 確定または保留、処理失敗時は Err。
///
fn remove(
    connection: &mut Connection,
    format: PathFormat,
    target: &Target,
) -> Result<Outcome> {
    let Some(path) = catalog::remove(connection, target)? else {
        return Ok(Outcome::Stale);
    };
    log_applied(target, format.decode(&path));
    Ok(Outcome::Applied)
}

///
/// コミット済みの対象を、相対パスを含めて記録する。
/// # 引数
/// * `target` - 確定した ID と世代。
/// * `path` - 診断に使う相対パス、または既存パスの変換エラー。
/// # 戻り値
/// なし。
///
fn log_applied(target: &Target, path: Result<PathBuf>) {
    let id = target.file_id;
    let generation = target.generation;
    let kind = target.kind.description();
    match path {
        Ok(path) => {
            log::info!("{kind}を確定: ID={id} 世代={generation} {path:?}");
        }
        Err(err) => {
            log::warn!("{kind}を確定: ID={id} 世代={generation}: {err:#}");
        }
    }
}

///
/// 管理ルートの更新専用ファイルを開き、OS の排他ロックを取得する。
/// # 引数
/// * `root` - 初期化済みの管理ルート。
/// # 戻り値
/// ロックを保持するファイル、または競合・取得時のエラー。
///
fn acquire_lock(root: &Path) -> Result<File> {
    /*
     * 更新間で同じファイルを使う。終了時はファイルを残し、ロックを解放する。
     */
    let path = db::database_path(root).with_file_name("update.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| {
            format!("更新用ロックを開けません: {}", path.display())
        })?;
    lock.try_lock().with_context(|| {
        format!("更新用の排他ロックを取得できません: {}", path.display())
    })?;
    Ok(lock)
}
