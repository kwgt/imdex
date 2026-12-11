/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 逆ジオコーディングのクレート。
//!

use anyhow::{Error, Result, bail};

mod gsi;

///
/// 逆ジオコーディングに渡す有効な緯度と経度。
///
#[derive(Clone, Copy, PartialEq)]
pub struct Coordinates {
    ///
    /// 緯度（度）。
    ///
    latitude: f64,
    ///
    /// 経度（度）。
    ///
    longitude: f64,
}

impl Coordinates {
    ///
    /// 緯度と経度の範囲を確認して座標を作る。
    /// # 引数
    /// * `latitude` - 緯度（度）。
    /// * `longitude` - 経度（度）。
    /// # 戻り値
    /// 有効な座標の組。範囲外または有限でない値を含む場合は None。
    ///
    pub fn new(latitude: f64, longitude: f64) -> Option<Self> {
        ((-90.0..=90.0).contains(&latitude)
            && (-180.0..=180.0).contains(&longitude))
        .then_some(Self { latitude, longitude })
    }

    ///
    /// 緯度を返す。
    /// # 戻り値
    /// 緯度（度）。
    ///
    pub fn latitude(self) -> f64 {
        self.latitude
    }

    ///
    /// 経度を返す。
    /// # 戻り値
    /// 経度（度）。
    ///
    pub fn longitude(self) -> f64 {
        self.longitude
    }
}

///
/// 外部プロバイダに地名を照会した結果。
///
pub enum Outcome {
    ///
    /// 表示用の地名。
    ///
    Name(String),
    ///
    /// プロバイダで対応する地名が見つからなかった。
    ///
    NotFound,
    ///
    /// 一時的な失敗と診断。呼び出し元で後続の再試行を判断する。
    ///
    Retry(Error),
}

///
/// 選択したプロバイダを実行内で再利用する逆ジオコーダー。
///
pub struct Geocoder {
    ///
    /// 国土地理院の API アダプタ。
    ///
    gsi: gsi::Gsi,
}

impl Geocoder {
    ///
    /// 指定したプロバイダのクライアントを作る。
    /// # 引数
    /// * `provider` - 設定で選択したプロバイダ ID。
    /// # 戻り値
    /// クライアント、または設定・初期化のエラー。
    ///
    pub fn new(provider: &str) -> Result<Self> {
        match provider {
            "gsi" => Ok(Self { gsi: gsi::Gsi::new()? }),
            _ => bail!("対応していない逆ジオコーディングプロバイダです"),
        }
    }

    ///
    /// 有効な撮影座標に対応する地名を問い合わせる。
    /// # 引数
    /// * `coordinates` - 照会先へ送る座標。
    /// # 戻り値
    /// 地名、該当なし、一時失敗のいずれか、または恒久的なエラー。
    ///
    pub async fn lookup(
        &mut self,
        coordinates: Coordinates,
    ) -> Result<Outcome> {
        self.gsi.lookup(coordinates).await
    }
}
