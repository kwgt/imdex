/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! JPEG 内の Exif に対する撮影情報の検証。
//!

use anyhow::{Context, Result};

use super::read;

///
/// 撮影日時、時差、方角付き座標の採用を確認する。
/// # 注記
/// JPEG に含めた Exif から全項目を読み出す。
/// # 戻り値
/// JPEG 検査または必須の試験値を抽出できなかった場合のエラー。
///
#[test]
fn reads_capture_time_and_signed_coordinates() -> Result<()> {
    let input = jpeg_with_exif(b"2024:02:29 09:30:14\0", 35, *b"W\0");
    let (capture, _) = read(&input)?;
    assert_eq!(capture.captured_local.as_deref(), Some("2024-02-29 09:30:14"));
    assert_eq!(capture.offset_minutes, Some(-330));
    let coordinates = capture.coordinates.context("座標がありません")?;
    assert!((coordinates.latitude() + 35.5).abs() < f64::EPSILON);
    assert!((coordinates.longitude() + 139.25).abs() < f64::EPSILON);
    Ok(())
}

///
/// Exif 欠損・座標片側欠損・範囲外の扱いを確認する。
/// # 注記
/// データを取り出せないケースと、JPEG 自体が破損したケースを読む。
/// # 戻り値
/// 省略された Exif の読取エラー。
///
#[test]
fn leaves_missing_or_invalid_capture_values_empty() -> Result<()> {
    let (absent, _) = read(b"\xff\xd8\xff\xd9")?;
    assert!(absent.captured_local.is_none());
    assert!(absent.offset_minutes.is_none());
    assert!(absent.coordinates.is_none());
    let missing = jpeg_with_exif(b"2026:02:29 09:30:14\0", 35, *b"\0\0");
    let (capture, _) = read(&missing)?;
    assert!(capture.captured_local.is_none());
    assert!(capture.offset_minutes.is_none());
    assert!(capture.coordinates.is_none());
    let outside = jpeg_with_exif(b"2026:11:30 09:30:14\0", 91, *b"E\0");
    assert!(read(&outside)?.0.coordinates.is_none());
    assert!(read(b"\xff\xd8\xff\xe1\x00\x12Exif").is_err());
    assert!(read(b"invalid").is_err());
    Ok(())
}

///
/// 日付と GPS を格納した JPEG コンテナを合成する。
/// # 引数
/// * `date` - Exif 用の終端 NUL 付き日時。
/// * `latitude` - 変更する緯度の度数。
/// * `longitude_ref` - 経度の符号を決める ASCII フィールド。
/// # 戻り値
/// EXIF の APP1 セグメントを備えた JPEG コンテナ。
///
fn jpeg_with_exif(
    date: &[u8; 20],
    latitude: u32,
    longitude_ref: [u8; 2],
) -> Vec<u8> {
    /*
     * TIFF の主 IFD と日時・GPS の副 IFD を配置する。
     */
    let mut tiff = b"II\x2a\0\x08\0\0\0".to_vec();
    tiff.extend(2_u16.to_le_bytes());
    field(&mut tiff, 0x8769, 4, 1, 38_u32.to_le_bytes());
    field(&mut tiff, 0x8825, 4, 1, 68_u32.to_le_bytes());
    tiff.extend([0; 4]);
    tiff.extend(2_u16.to_le_bytes());
    field(&mut tiff, 0x9003, 2, 20, 122_u32.to_le_bytes());
    field(&mut tiff, 0x9011, 2, 7, 142_u32.to_le_bytes());
    tiff.extend([0; 4]);
    tiff.extend(4_u16.to_le_bytes());
    field(&mut tiff, 1, 2, 2, [b'S', 0, 0, 0]);
    field(&mut tiff, 2, 5, 3, 149_u32.to_le_bytes());
    field(&mut tiff, 3, 2, 2, [longitude_ref[0], longitude_ref[1], 0, 0]);
    field(&mut tiff, 4, 5, 3, 173_u32.to_le_bytes());
    tiff.extend([0; 4]);

    /*
     * IFD から参照される値を設定して JPEG の APP1 に格納する。
     */
    tiff.extend(date);
    tiff.extend(b"-05:30\0");
    for value in [latitude, 1, 30, 1, 0, 1, 139, 1, 15, 1, 0, 1] {
        tiff.extend(value.to_le_bytes());
    }
    let mut jpeg = b"\xff\xd8\xff\xe1".to_vec();
    jpeg.extend(((tiff.len() + 8) as u16).to_be_bytes());
    jpeg.extend(b"Exif\0\0");
    jpeg.extend(tiff);
    jpeg.extend(b"\xff\xd9");
    jpeg
}

///
/// TIFF の IFD にタグ1件を書き込む。
/// # 引数
/// * `tiff` - 主または副 IFD を組み立てているバイト列。
/// * `tag` - Exif または GPS のタグ番号。
/// * `kind` - TIFF の型番号。
/// * `count` - タグが持つ値の数。
/// * `value` - インライン値または値を指すオフセット。
/// # 戻り値
/// なし。
///
fn field(tiff: &mut Vec<u8>, tag: u16, kind: u16, count: u32, value: [u8; 4]) {
    tiff.extend(tag.to_le_bytes());
    tiff.extend(kind.to_le_bytes());
    tiff.extend(count.to_le_bytes());
    tiff.extend(value);
}
