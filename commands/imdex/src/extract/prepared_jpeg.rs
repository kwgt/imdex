/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 元画像の撮影情報と画像解析へ送る JPEG を準備する。
//!

use std::io::Cursor;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, Limits};

use super::{Capture, exif};

#[cfg(test)]
mod tests;

/// 再エンコードする送信用 JPEG の品質。
const JPEG_QUALITY: u8 = 85;

///
/// 元 JPEG の撮影情報と画像解析に使用する入力。
///
pub(crate) struct PreparedImage {
    ///
    /// 変換前の Exif から読み取った撮影日時・時差・座標。
    ///
    pub(crate) capture: Capture,
    ///
    /// 必要な縮小と向き補正を施した送信用 JPEG。
    ///
    pub(crate) jpeg: Vec<u8>,
    ///
    /// 補正前の元画像の幅・高さ（画素）。
    ///
    pub(crate) original_dimensions: (u32, u32),
    ///
    /// 送信用 JPEG の幅・高さ（画素）。
    ///
    pub(crate) prepared_dimensions: (u32, u32),
    ///
    /// 撮影情報と画像の向きの読み取り時間。
    ///
    pub(crate) exif_elapsed: Duration,
    ///
    /// JPEG の寸法確認と送信用 JPEG の準備時間。
    ///
    pub(crate) image_elapsed: Duration,
}

///
/// 画素数を制限し、向きを補正した JPEG を画像解析用に準備する。
/// # 概要
/// 元 JPEG から撮影情報を読み、必要な場合は縮小の後で向きを補正する。
/// 変換が不要な場合は元のバイト列を使用する。
/// # 引数
/// * `jpeg` - ファイルの実体を確認した元 JPEG。
/// * `max_pixels` - 送信画像の最大画素数（画素）。
/// # 戻り値
/// 撮影情報と送信用 JPEG、または入力・変換のエラー。
///
pub(crate) fn prepare_jpeg(
    jpeg: &[u8],
    max_pixels: u64,
) -> Result<PreparedImage> {
    /*
     * 撮影情報と送信前の寸法を元 JPEG から読み取る。
     */
    ensure!(max_pixels > 0, "最大画素数は正の整数が必要です");
    let start = Instant::now();
    let (capture, orientation) = exif::read(jpeg)?;
    let exif_elapsed = start.elapsed();
    let start = Instant::now();
    let decoder = JpegDecoder::new(Cursor::new(jpeg))
        .context("元 JPEG の寸法を読み取れません")?;
    let original_dimensions = decoder.dimensions();
    ensure!(original_dimensions.0 > 0 && original_dimensions.1 > 0,
        "JPEG の寸法が不正です");
    let scaled = fit_pixels(original_dimensions, max_pixels);

    /*
     * 必要なときだけ画素を変換し、準備の結果と時間をまとめる。
     */
    let (jpeg, prepared_dimensions) = if scaled == original_dimensions
        && orientation == Orientation::NoTransforms
    {
        (jpeg.to_vec(), original_dimensions)
    } else {
        transform(decoder, scaled, orientation)?
    };
    Ok(PreparedImage {
        capture, jpeg, original_dimensions, prepared_dimensions, exif_elapsed,
        image_elapsed: start.elapsed(),
    })
}

///
/// 元の幅と高さの比を保ちつつ、上限内に収まる寸法を求める。
/// # 概要
/// 整数で丸めた後も、各辺が1画素以上で面積が上限以下になるようにする。
/// # 引数
/// * `original` - 元画像の正の幅と高さ（画素）。
/// * `max_pixels` - 正の最大画素数（画素）。
/// # 戻り値
/// 拡大を伴わず、上限内に収まる幅と高さ（画素）。
///
fn fit_pixels(original: (u32, u32), max_pixels: u64) -> (u32, u32) {
    /*
     * 縮小が必要な場合は、縦横比から得られる長辺の上限を探索する。
     */
    let (width, height) = original;
    if u64::from(width) * u64::from(height) <= max_pixels {
        return original;
    }
    let long = u64::from(width.max(height));
    let scaled = |edge: u64| {
        let width = (u64::from(width) * edge / long).max(1);
        let height = (u64::from(height) * edge / long).max(1);
        (width, height)
    };
    /*
     * 面積の境界を二分探索し、丸めた結果を上限以内に収める。
     */
    let mut lower = 1;
    let mut upper = long;
    while lower + 1 < upper {
        let mid = lower + (upper - lower) / 2;
        let (width, height) = scaled(mid);
        if width * height <= max_pixels {
            lower = mid;
        } else {
            upper = mid;
        }
    }
    let (width, height) = scaled(lower);
    (width as u32, height as u32)
}

///
/// 画素を縮小し、Exif の向きを反映した JPEG に変換する。
/// # 概要
/// 縮小後の画素を補正し、古い向き情報と撮影情報は新 JPEG に複写しない。
/// # 引数
/// * `decoder` - 元 JPEG のヘッダーを読み取ったデコーダー。
/// * `scaled` - 向きを補正する前の幅と高さ（画素）。
/// * `orientation` - 元 Exif から読み取った向き。
/// # 戻り値
/// 送信用 JPEG とその寸法、または変換のエラー。
///
fn transform(
    mut decoder: impl ImageDecoder,
    scaled: (u32, u32),
    orientation: Orientation,
) -> Result<(Vec<u8>, (u32, u32))> {
    /*
     * ライブラリの既定メモリー制限内でデコードし、先に縮小する。
     */
    let mut limits = Limits::default();
    limits.reserve(decoder.total_bytes())
        .context("元 JPEG のデコードに必要な容量が上限を超えました")?;
    decoder.set_limits(limits)?;
    let mut image = DynamicImage::from_decoder(decoder)
        .context("元 JPEG をデコードできません")?;
    if image.dimensions() != scaled {
        image = image.resize_exact(scaled.0, scaled.1, FilterType::Triangle);
    }

    /*
     * 縮小後の画素に向きを適用し、メタデータなしで書き出す。
     */
    image.apply_orientation(orientation);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&image).context("送信用 JPEG を生成できません")?;
    Ok((jpeg, image.dimensions()))
}
