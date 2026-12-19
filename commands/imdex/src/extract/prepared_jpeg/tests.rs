/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像解析用の JPEG の画素数、向き、メタデータを検証する。
//!

use anyhow::Result;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageFormat, Rgb, RgbImage, load_from_memory_with_format};

use super::{fit_pixels, prepare_jpeg};

/// 色領域の左上、右上、左下、右下に使用する色。
const COLORS: [[u8; 3]; 4] = [[240, 16, 16], [16, 240, 16],
    [16, 16, 240], [240, 240, 240]];

///
/// 向きの全値で JPEG の四隅の位置と寸法を確認する。
/// # 概要
/// 鏡像を含めて Exif で指定された向きに変換されることを確かめる。
/// # 注記
/// 異なる色の四領域を持つ JPEG に向きを書き込み、変換後にデコードする。
/// # 戻り値
/// JPEG の生成、前処理、または検証時のエラー。
///
#[test]
fn normalizes_all_exif_orientations() -> Result<()> {
    let expectations = [
        [0, 1, 2, 3], [1, 0, 3, 2], [3, 2, 1, 0], [2, 3, 0, 1],
        [0, 2, 1, 3], [2, 0, 3, 1], [3, 1, 2, 0], [1, 3, 0, 2],
    ];
    for (index, corners) in expectations.into_iter().enumerate() {
        /*
         * 元画像の向きを付けてから送信用 JPEG を生成する。
         */
        let orientation = index as u16 + 1;
        let original = fixture(80, 64, Some(orientation))?;
        let prepared = prepare_jpeg(&original, 500_000)?;
        assert_eq!(prepared.original_dimensions, (80, 64));
        let expected = if orientation < 5 { (80, 64) } else { (64, 80) };
        assert_eq!(prepared.prepared_dimensions, expected);

        /*
         * 送信用 JPEG を再読込し、画素の置換と Exif の除去を確認する。
         */
        let output = load_from_memory_with_format(&prepared.jpeg,
            ImageFormat::Jpeg)?.into_rgb8();
        assert_eq!(output.dimensions(), expected);
        assert_eq!(
            corner_colors(&output), corners, "Orientation={orientation}"
        );
        if orientation == 1 {
            assert_eq!(original, prepared.jpeg);
        } else {
            assert!(!prepared.jpeg.windows(6).any(|w| w == b"Exif\0\0"));
        }
    }
    Ok(())
}

///
/// 上限内の通常 JPEG をそのまま使用し、上限超過時は縮小して補正する。
/// # 概要
/// 再エンコードを回避する条件と、縮小時の画素数の境界を確認する。
/// # 注記
/// 面積が上限と等しい画像、向き欠損・不正値、回転付きの大画像を確認する。
/// # 戻り値
/// JPEG の生成、前処理、または検証時のエラー。
///
#[test]
fn caps_pixel_area_without_enlargement() -> Result<()> {
    /*
     * 上限以内なら向きの欠損・不正値だけでは再エンコードしない。
     */
    for orientation in [None, Some(0), Some(9), Some(257)] {
        let jpeg = fixture(1000, 500, orientation)?;
        let prepared = prepare_jpeg(&jpeg, 500_000)?;
        assert_eq!(prepared.prepared_dimensions, (1000, 500));
        assert_eq!(prepared.jpeg, jpeg);
    }

    /*
     * 上限超過の JPEG は縮小し、回転後も画素数の上限を守る。
     */
    let input = fixture(1024, 768, Some(6))?;
    let prepared = prepare_jpeg(&input, 500_000)?;
    assert_eq!(prepared.original_dimensions, (1024, 768));
    assert_eq!(prepared.prepared_dimensions, (612, 816));
    let output = load_from_memory_with_format(&prepared.jpeg,
        ImageFormat::Jpeg)?.into_rgb8();
    assert_eq!(output.dimensions(), prepared.prepared_dimensions);
    assert_eq!(corner_colors(&output), [2, 0, 3, 1]);
    assert_eq!(fit_pixels((50_000, 1), 2), (2, 1));
    assert_eq!(fit_pixels((1, 50_000), 2), (1, 2));
    assert!(prepare_jpeg(&input, 0).is_err());
    assert!(prepare_jpeg(b"invalid", 500_000).is_err());
    Ok(())
}

///
/// 四つの色領域と指定された向きを持つ試験 JPEG を生成する。
/// # 概要
/// 画素の並びは固定し、Exif 中の向きだけを入力ごとに変更できるようにする。
/// # 引数
/// * `width` - JPEG の幅（画素）。
/// * `height` - JPEG の高さ（画素）。
/// * `orientation` - 追加する Exif の向き。None なら Exif を追加しない。
/// # 戻り値
/// JPEG のバイト列、またはエンコードのエラー。
///
fn fixture(
    width: u32,
    height: u32,
    orientation: Option<u16>,
) -> Result<Vec<u8>> {
    /*
     * 四つの領域を色分けした画素を JPEG に書き出す。
     */
    let image = RgbImage::from_fn(width, height, |x, y| {
        let quadrant = usize::from(x >= width / 2)
            + 2 * usize::from(y >= height / 2);
        Rgb(COLORS[quadrant])
    });
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 95).encode_image(&image)?;
    let Some(orientation) = orientation else { return Ok(jpeg); };

    /*
     * 短整数の Orientation だけを含む Exif APP1 セグメントを追加する。
     */
    let mut app1 = b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0"
        .to_vec();
    app1.extend(b"\x12\x01\x03\0\x01\0\0\0");
    app1.extend(orientation.to_le_bytes());
    app1.extend([0; 6]);
    jpeg.splice(2..2, app1);
    Ok(jpeg)
}

///
/// 復号した画像の各領域の色に最も近い試験色を求める。
/// # 引数
/// * `image` - 四つの色領域を含む復号済み画像。
/// # 戻り値
/// 左上、右上、左下、右下に対応する COLORS のインデックス。
///
fn corner_colors(image: &RgbImage) -> [usize; 4] {
    let (width, height) = image.dimensions();
    [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| {
        let pixel = image.get_pixel(width * x / 4, height * y / 4);
        (0..COLORS.len()).min_by_key(|&index| {
            pixel.0.iter().zip(COLORS[index]).map(|(&actual, expected)| {
                (i32::from(actual) - i32::from(expected)).pow(2)
            }).sum::<i32>()
        }).unwrap()
    })
}
