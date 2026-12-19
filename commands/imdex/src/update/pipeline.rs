/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 通常抽出の CPU 処理と外部照会を行う。
//!

use std::path::Path;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use rusqlite::Connection;
use toml::Table;

use embedding::Session;
use imdex_core::db::{self, PathFormat};

use super::{Remote, VisionOptions, stage};
use crate::catalog::{self, Target};
use crate::extract::{
    ApiTimings, Capture, Extracted, Place, PreparedImage, prepare_jpeg,
};
use crate::image_skip;
use crate::llm::{PromptMode, VisualMetadata};
use crate::source::Source;

/// 完了前に投入する抽出対象数の上限。
pub(super) const IN_FLIGHT: usize = 3;

/// 外部照会の準備ができた画像。
pub(super) struct Prepared {
    /// 保存時に同一実体か照合するハンドル。
    source: Source,
    /// 画像 Embedding。
    image: Vec<f32>,
    /// 撮影情報と送信用 JPEG。
    jpeg: PreparedImage,
}

/// 画像解析が完了し、地名照会を待つ画像。
struct Analyzed {
    /// 保存時に同一実体か照合するハンドル。
    source: Source,
    /// 画像 Embedding。
    image: Vec<f32>,
    /// 元 JPEG の撮影情報。
    capture: Capture,
    /// 画像解析の結果。
    visual: VisualMetadata,
}

/// 外部照会が終わった画像と、保存に必要な情報。
pub(super) struct Ready {
    /// 保存時に同一実体か照合するハンドル。
    pub(super) source: Source,
    /// 画像 Embedding。
    pub(super) image: Vec<f32>,
    /// 撮影情報、画像解析結果と地名。
    pub(super) metadata: Extracted,
}

/// 対象ごとの結果。対象が先に変化した場合は None。
pub(super) type Response<'a, T> = (&'a Target, Result<Option<T>>);

///
/// 画像を順に読み込み、次の工程へ渡す。
/// # 引数
/// * root - 管理ルート。
/// * format - カタログのパス形式。
/// * limit - 送信用 JPEG の画素数上限。
/// * models - Embedding モデルを保持する実行単位のセッション。
/// * input - 準備する対象。
/// * output - 外部照会へ渡す準備結果。
/// # 戻り値
/// 全対象の処理結果、または準備用の接続エラー。
///
pub(super) fn prepare<'a>(
    root: &Path,
    format: PathFormat,
    limit: u64,
    models: &Mutex<&mut Session>,
    input: Receiver<&'a Target>,
    output: SyncSender<Response<'a, Prepared>>,
) -> Result<()> {
    let Ok(first) = input.recv() else { return Ok(()); };
    let connection = db::open_read_only(root)
        .context("画像準備用の読取接続を開けません")?;
    for target in std::iter::once(first).chain(input) {
        let result = prepare_one(
            &connection, format, root, limit, models, target,
        );
        if output.send((target, result)).is_err() {
            break;
        }
    }
    Ok(())
}

///
/// 元 JPEG から送信画像と画像 Embedding を準備する。
/// # 引数
/// * connection - 画像の読取り前に現行パスを照合する接続。
/// * format - カタログのパス形式。
/// * root - 管理ルート。
/// * limit - 送信用 JPEG の画素数上限。
/// * models - 画像 Embedding に使用するセッション。
/// * target - 準備する画像の ID と世代。
/// # 戻り値
/// 準備結果、対象が変化した場合は None、または読込・処理エラー。
///
fn prepare_one(
    connection: &Connection,
    format: PathFormat,
    root: &Path,
    limit: u64,
    models: &Mutex<&mut Session>,
    target: &Target,
) -> Result<Option<Prepared>> {
    /*
     * 開いた同じ JPEG を Exif、送信用の変換、画像 Embedding に使う。
     */
    let started = Instant::now();
    let read = match catalog::current_extract(connection, format, target) {
        Ok(Some(current)) => Source::read(root, &current),
        Ok(None) => Ok(None),
        Err(error) => Err(error),
    };
    stage(target, "read", started.elapsed());
    let Some(mut source) = read? else { return Ok(None); };
    let jpeg = prepare_jpeg(&source.jpeg, limit)?;
    stage(target, "exif", jpeg.exif_elapsed);
    stage(target, "normalize", jpeg.image_elapsed);
    let id = target.file_id;
    let generation = target.generation;
    let (width, height) = jpeg.original_dimensions;
    let (send_width, send_height) = jpeg.prepared_dimensions;
    log::debug!(
        "送信画像: ID={id} 世代={generation} 元={width}x{height}/{}B \
         送信={send_width}x{send_height}/{}B",
        source.jpeg.len(), jpeg.jpeg.len(),
    );

    /*
     * モデルは既存のセッションを再利用し、原本のバイト列を手放す。
     */
    let result = {
        let mut session = models.lock().map_err(|_| {
            anyhow!("Embedding セッションを取得できません")
        })?;
        let started = Instant::now();
        let result = session.image_vector(&source.jpeg);
        stage(target, "clip", started.elapsed());
        result
    };
    let image = result?;
    source.jpeg = Vec::new();
    Ok(Some(Prepared { source, image, jpeg }))
}

///
/// 指定された同時数で画像解析を行い、地名は直列に取得する。
/// # 概要
/// 画像解析のワーカーは、初回の照会と再試行をまとめて担当する。
/// # 引数
/// * config - 解決済みの設定値。
/// * options - 画像解析 API の設定。
/// * recheck - 照会着手時の確認に使う読取接続。
/// * input - 各画像の準備結果。
/// * output - カタログ確定へ渡す結果。
/// # 戻り値
/// なし。
///
pub(super) fn analyze<'a>(
    config: &Table,
    options: VisionOptions,
    recheck: &Mutex<Connection>,
    input: Receiver<Response<'a, Prepared>>,
    output: SyncSender<Response<'a, Ready>>,
) {
    let VisionOptions { mode, concurrency, .. } = options;

    /*
     * 同時1件では、一つのワーカーで画像解析と地名照会を行う。
     */
    let mut remote = Remote::new(config);
    if concurrency == 1 {
        for request in input {
            let result = analyze_image(&mut remote, mode, recheck, request);
            if output.send(locate(&mut remote, recheck, result)).is_err() {
                break;
            }
        }
        return;
    }

    /*
     * 画像解析の完了順に結果を受け取り、一つの接続で地名を照会する。
     */
    let input = Mutex::new(input);
    thread::scope(|scope| {
        let (sender, results) = sync_channel(IN_FLIGHT);
        for _ in 0..concurrency {
            let input = &input;
            let sender = sender.clone();
            scope.spawn(move || {
                let mut remote = Remote::new(config);
                loop {
                    // HTTP の処理中は受信側のロックを保持しない。
                    let request = {
                        let Ok(input) = input.lock() else { break; };
                        input.recv()
                    };
                    let Ok(request) = request else { break; };
                    let result = analyze_image(&mut remote, mode, recheck, request);
                    if sender.send(result).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for result in results {
            if output.send(locate(&mut remote, recheck, result)).is_err() {
                break;
            }
        }
    });
}

///
/// 画像解析を行い、再試行と照会時間を記録する。
/// # 引数
/// * remote - 画像解析用の実行環境。
/// * mode - 初回の画像解析モード。
/// * recheck - 照会着手時の確認に使う読取接続。
/// * request - 対象と画像準備の結果。
/// # 戻り値
/// 対象と地名照会前の結果。
///
fn analyze_image<'a>(
    remote: &mut Remote<'_>,
    mode: PromptMode,
    recheck: &Mutex<Connection>,
    (target, prepared): Response<'a, Prepared>,
) -> Response<'a, Analyzed> {
    let result = prepared.and_then(|prepared| {
        let Some(Prepared { source, image, jpeg }) = prepared else {
            return Ok(None);
        };

        /*
         * JPEG の照会を行い、成否にかかわらず経過を記録する。
         */
        if !can_start(recheck, target)? {
            return Ok(None);
        }
        let mut timings = ApiTimings::default();
        let visual = remote.analyze(&jpeg.jpeg, mode, &mut timings);
        stage(target, "vision", timings.vision);
        if timings.vision_retried {
            log::info!(
                "画像解析再試行: ID={} 世代={}",
                target.file_id, target.generation,
            );
        }
        let visual = visual?;
        Ok(Some(Analyzed { source, image, capture: jpeg.capture, visual }))
    });
    (target, result)
}

///
/// 有効な GPS 座標がある画像の地名を求める。
/// # 引数
/// * remote - 地名照会用の実行環境。
/// * recheck - 照会着手時の確認に使う読取接続。
/// * result - 対象と画像解析の結果。
/// # 戻り値
/// 対象と確定に必要なメタ情報、または照会エラー。
///
fn locate<'a>(
    remote: &mut Remote<'_>,
    recheck: &Mutex<Connection>,
    (target, result): Response<'a, Analyzed>,
) -> Response<'a, Ready> {
    let result = result.and_then(|analyzed| {
        let Some(Analyzed { source, image, capture, visual }) = analyzed else {
            return Ok(None);
        };

        /*
         * 元画像の座標を使い、照会に失敗した場合も経過を記録する。
         */
        let place = match capture.coordinates {
            Some(coordinates) => {
                if !can_start(recheck, target)? {
                    return Ok(None);
                }
                let started = Instant::now();
                let place = remote.lookup_place(coordinates);
                stage(target, "geocoding", started.elapsed());
                place?
            }
            None => Place::NoGps,
        };
        let metadata = Extracted { capture, place, visual };
        Ok(Some(Ready { source, image, metadata }))
    });
    (target, result)
}


///
/// 待ち行列から取り出した対象が処理可能か照会直前に確認する。
/// # 引数
/// * `recheck` - ワーカー間で共有する読取接続。
/// * `target` - 選択した対象と世代。
/// # 戻り値
/// 現行世代が処理可能な場合は真。
///
fn can_start(recheck: &Mutex<Connection>, target: &Target) -> Result<bool> {
    let connection = recheck.lock()
        .map_err(|_| anyhow!("着手前の照合に使う読取接続を取得できません"))?;
    image_skip::can_process(&connection, target.file_id, target.generation)
}
