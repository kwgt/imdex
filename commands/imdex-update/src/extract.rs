/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 読み込み済み JPEG から登録対象のメタ情報を生成する。
//!

use std::env::{self, VarError};
use std::time::{Duration, Instant};

use anyhow::{Context, Error, Result, bail};
use toml::{Table, Value};

use revgeo::{Coordinates, Geocoder, Outcome};

use crate::llm::{PromptMode, VisionClient, VisualMetadata};

mod exif;
mod prepared_jpeg;

pub(crate) use self::exif::Capture;
pub(crate) use self::prepared_jpeg::{PreparedImage, prepare_jpeg};

///
/// 一枚の画像の解析にかかった時間と再試行の有無。
///
#[derive(Default)]
pub(crate) struct ApiTimings {
    ///
    /// 画像解析クライアントの準備と照会時間。
    ///
    pub(crate) vision: Duration,
    ///
    /// 矩形を省いた画像解析の再試行を行ったか。
    ///
    pub(crate) vision_retried: bool,
}

///
/// ファイルから採用できたメタ情報。
///
pub(crate) struct Extracted {
    ///
    /// Exif から得た撮影日時と座標。
    ///
    pub(crate) capture: Capture,
    ///
    /// 設定済みのプロバイダで照会した地名の状態。
    ///
    pub(crate) place: Place,
    ///
    /// LLM による画像メタ情報。
    ///
    pub(crate) visual: VisualMetadata,
}

///
/// DB に保存する地名の状態と付随する情報。
///
pub(crate) enum Place {
    ///
    /// 有効な緯度経度の組を取得できなかった。
    ///
    NoGps,
    ///
    /// 取得できた表示用の地名。
    ///
    Obtained(String),
    ///
    /// プロバイダの地名に該当しなかった。
    ///
    NotFound,
    ///
    /// 一時的な失敗のため、後で地名だけを再試行する。
    ///
    Retry(Error),
}

impl Place {
    ///
    /// 地名付与の結果を DB の状態と地名に対応付ける。
    /// # 戻り値
    /// DB の地名状態と、取得済みの場合の表示名。
    ///
    pub(crate) fn stored(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::NoGps => ("no_gps", None),
            Self::Obtained(name) => ("obtained", Some(name.as_str())),
            Self::NotFound => ("not_found", None),
            Self::Retry(_) => ("retry", None),
        }
    }
}

///
/// 実行単位で画像解析と逆ジオコーディングの接続を再利用する。
///
pub(crate) struct Extractor<'a> {
    ///
    /// 共通設定と管理ルート固有設定を合成した値。
    ///
    settings: &'a Table,
    ///
    /// 最初の画像解析が必要になったときに作るクライアント。
    ///
    vision: Option<VisionClient>,
    ///
    /// 最初の座標照会が必要になったときに作るジオコーダー。
    ///
    geocoder: Option<Geocoder>,
}

impl<'a> Extractor<'a> {
    ///
    /// 使用する機能のクライアントを遅延初期化する抽出器を作る。
    /// # 引数
    /// * `settings` - 解決済みの設定テーブル。
    /// # 戻り値
    /// 新しい実行で使用する抽出器。
    ///
    pub(crate) fn new(settings: &'a Table) -> Self {
        Self { settings, vision: None, geocoder: None }
    }

    ///
    /// 準備済みの送信用 JPEG を解析する。
    /// # 引数
    /// * `jpeg` - 解析に送る JPEG。
    /// * `mode` - 初回の画像解析モード。
    /// * `timings` - 失敗した照会も含めた各処理の時間の記録先。
    /// # 戻り値
    /// 画像解析結果、または設定・抽出のエラー。
    ///
    pub(crate) async fn analyze(
        &mut self,
        jpeg: &[u8],
        mode: PromptMode,
        timings: &mut ApiTimings,
    ) -> Result<VisualMetadata> {
        /*
         * 送信用 JPEG の解析時間を成功・失敗にかかわらず記録する。
         */
        *timings = ApiTimings::default();
        let start = Instant::now();
        let visual = match self.vision() {
            Ok(client) => {
                client.analyze(jpeg, mode, &mut timings.vision_retried)
                    .await
            }
            Err(error) => Err(error),
        };
        timings.vision = start.elapsed();
        visual
    }

    ///
    /// 確認済みの座標から地名を照会する。
    /// # 引数
    /// * `coordinates` - JPEG または登録済みメタ情報の有効な緯度経度。
    /// # 戻り値
    /// 地名の結果。または設定や恒久的な照会エラー。
    ///
    pub(crate) async fn lookup_place(
        &mut self,
        coordinates: Coordinates,
    ) -> Result<Place> {
        if self.geocoder.is_none() {
            let provider = setting(self.settings, "geocoding", "provider")?;
            self.geocoder = Some(Geocoder::new(provider)?);
        }
        let geocoder = self.geocoder.as_mut()
            .context("逆ジオコーディングを初期化できません")?;
        Ok(match geocoder.lookup(coordinates).await? {
            Outcome::Name(name) => Place::Obtained(name),
            Outcome::NotFound => Place::NotFound,
            Outcome::Retry(error) => Place::Retry(error),
        })
    }

    ///
    /// 初めて画像解析が必要になった時点でクライアントを作る。
    /// # 戻り値
    /// この実行で再利用する画像解析クライアント。
    ///
    pub(super) fn vision(&mut self) -> Result<&VisionClient> {
        /*
         * LLM を使う経路でだけ設定とアプリケーション用のキーを読む。
         */
        if self.vision.is_none() {
            let api_key = match env::var("IMDEX_LLM_API_KEY") {
                Ok(value) => Some(value),
                Err(VarError::NotPresent) => None,
                Err(VarError::NotUnicode(_)) => {
                    bail!("IMDEX_LLM_API_KEY は UTF-8 で指定してください")
                }
            };
            self.vision = Some(VisionClient::new(
                setting(self.settings, "llm", "provider")?,
                setting(self.settings, "llm", "base_url")?,
                setting(self.settings, "llm", "model")?,
                setting(self.settings, "llm", "output_language")?,
                api_key,
            )?);
        }
        self.vision.as_ref().context("画像解析を初期化できません")
    }
}

///
/// 実行する機能に必要な文字列設定を取り出す。
/// # 引数
/// * `values` - 読み込み済み設定。
/// * `section` - 値を保持するテーブル名。
/// * `name` - 設定値のキー。
/// # 戻り値
/// 非空の文字列、または欠損・型のエラー。
///
fn setting<'a>(
    values: &'a Table,
    section: &str,
    name: &str,
) -> Result<&'a str> {
    values.get(section).and_then(Value::as_table)
        .and_then(|table| table.get(name)).and_then(Value::as_str)
        .map(str::trim).filter(|value| !value.is_empty())
        .with_context(|| format!("{section}.{name} に非空の文字列が必要です"))
}
