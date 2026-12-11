/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! JPEG の Exif から撮影情報と画像の向きを読む。
//!

use std::io::Cursor;

use anyhow::{Context, Result, ensure};
use exif::{DateTime, Error, Exif, In, Tag, Value};
use image::metadata::Orientation;

use revgeo::Coordinates;

#[cfg(test)]
mod tests;

///
/// JPEG から採用した任意の撮影情報。
///
#[derive(Default)]
pub(crate) struct Capture {
    ///
    /// Exif に記録された撮影時のローカル日時。
    ///
    pub(crate) captured_local: Option<String>,
    ///
    /// 撮影ローカル日時の UTC からの時差（分）。
    ///
    pub(crate) offset_minutes: Option<i16>,
    ///
    /// 緯度と経度が両方有効な場合に限って使用する座標。
    ///
    pub(crate) coordinates: Option<Coordinates>,
}

///
/// 読み込み済み JPEG の Exif を解釈する。
/// # 概要
/// 欠損や不正な Exif フィールドは空の値とする。
/// 向きが取得できない場合は変換を指示しない。
/// # 引数
/// * `jpeg` - 同じファイルから読み込み済みの JPEG バイト列。
/// # 戻り値
/// 撮影情報と画像の向き、または JPEG コンテナのエラー。
///
pub(super) fn read(jpeg: &[u8]) -> Result<(Capture, Orientation)> {
    /*
     * JPEG コンテナから Exif を読み、利用できるフィールドを残す。
     */
    ensure!(jpeg.starts_with(b"\xff\xd8\xff"), "JPEG のヘッダーが不正です");
    let mut source = Cursor::new(jpeg);
    let exif = exif::Reader::new()
        .continue_on_error(true)
        .read_from_container(&mut source)
        .or_else(|error| error.distill_partial_result(|_| {}));
    let exif = match exif {
        Ok(exif) => exif,
        Err(error @ Error::InvalidFormat("Broken JPEG file"
            | "Unexpected SOI" | "Invalid segment length")) => {
            return Err(error).context("JPEG の構造が不正です");
        }
        Err(_) => return Ok((Capture::default(), Orientation::NoTransforms)),
    };

    /*
     * 撮影日時と時差、緯度経度の組、画像の向きを検査する。
     */
    let captured = ascii(&exif, Tag::DateTimeOriginal)
        .filter(|data| data.len() == 19)
        .and_then(|data| DateTime::from_ascii(data).ok())
        .filter(valid_datetime);
    let offset_minutes = captured.as_ref().and_then(|_| {
        let bytes = ascii(&exif, Tag::OffsetTimeOriginal)?;
        offset(bytes)
    });
    let latitude = coordinate(&exif, Tag::GPSLatitude, Tag::GPSLatitudeRef);
    let longitude = coordinate(&exif, Tag::GPSLongitude, Tag::GPSLongitudeRef);
    let coordinates = latitude.zip(longitude)
        .and_then(|(lat, lon)| Coordinates::new(lat, lon));
    let capture = Capture {
        captured_local: captured.map(|value| value.to_string()),
        offset_minutes,
        coordinates,
    };
    Ok((capture, orientation(&exif).unwrap_or(Orientation::NoTransforms)))
}

///
/// 主画像の Exif にある正規の向きの値を取得する。
/// # 引数
/// * `exif` - 読み込み済みの Exif。
/// # 戻り値
/// 有効な向き。欠損または不正な形式・値の場合は None。
///
fn orientation(exif: &Exif) -> Option<Orientation> {
    let Value::Short(values) = &exif.get_field(Tag::Orientation, In::PRIMARY)?
        .value else { return None; };
    let [value] = values.as_slice() else { return None; };
    Orientation::from_exif(u8::try_from(*value).ok()?)
}

///
/// 画像本体の Exif にある一つの ASCII フィールドを取得する。
/// # 引数
/// * `exif` - 読み込み済みの Exif。
/// * `tag` - 参照するタグ。
/// # 戻り値
/// ASCII データ。値や形式が適合しない場合は None。
///
fn ascii(exif: &Exif, tag: Tag) -> Option<&[u8]> {
    match &exif.get_field(tag, In::PRIMARY)?.value {
        Value::Ascii(strings) if strings.len() == 1 => Some(&strings[0]),
        _ => None,
    }
}

///
/// パース済みの撮影日時が実際に存在する日付と時刻かを確認する。
/// # 引数
/// * `date` - Exif の撮影ローカル日時。
/// # 戻り値
/// 日付と時刻が有効なら true。
///
fn valid_datetime(date: &DateTime) -> bool {
    let leap = date.year.is_multiple_of(4)
        && (!date.year.is_multiple_of(100) || date.year.is_multiple_of(400));
    let days = match date.month {
        2 => 28 + u8::from(leap),
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    date.year > 0 && (1..=days).contains(&date.day)
        && date.hour < 24 && date.minute < 60 && date.second < 60
}

///
/// Exif の ±HH:MM 形式の時差を読み取る。
/// # 引数
/// * `bytes` - 時差を表す ASCII データ。
/// # 戻り値
/// UTC からの時差（分）。形式または範囲が不正な場合は None。
///
fn offset(bytes: &[u8]) -> Option<i16> {
    if !matches!(bytes, [b'+' | b'-', b'0'..=b'9', b'0'..=b'9',
        b':', b'0'..=b'9', b'0'..=b'9'])
    {
        return None;
    }
    let hours = i16::from(bytes[1] - b'0') * 10 + i16::from(bytes[2] - b'0');
    let minutes = i16::from(bytes[4] - b'0') * 10 + i16::from(bytes[5] - b'0');
    if hours >= 24 || minutes >= 60 {
        return None;
    }
    let value = hours * 60 + minutes;
    Some(if bytes[0] == b'-' { -value } else { value })
}

///
/// N/S または E/W の参照値と度分秒から符号付きの十進度を求める。
/// # 引数
/// * `exif` - 読み込み済みの Exif。
/// * `tag` - 度分秒を格納するタグ。
/// * `reference` - 座標の向きを格納するタグ。
/// # 戻り値
/// 符号付きの座標（度）。度分秒や方角が無効なら None。
///
fn coordinate(exif: &Exif, tag: Tag, reference: Tag) -> Option<f64> {
    /*
     * 度分秒の分母と範囲、対応する方角を確認する。
     */
    let Value::Rational(values) = &exif.get_field(tag, In::PRIMARY)?.value
    else {
        return None;
    };
    let [degree, minute, second] = values.as_slice() else { return None; };
    if degree.denom == 0 || minute.denom == 0 || second.denom == 0
        || minute.to_f64() >= 60.0 || second.to_f64() >= 60.0
    {
        return None;
    }
    let sign = match (tag, ascii(exif, reference)?) {
        (Tag::GPSLatitude, b"N") | (Tag::GPSLongitude, b"E") => 1.0,
        (Tag::GPSLatitude, b"S") | (Tag::GPSLongitude, b"W") => -1.0,
        _ => return None,
    };
    let value = degree.to_f64() + minute.to_f64() / 60.0
        + second.to_f64() / 3600.0;
    Some(sign * value)
}
