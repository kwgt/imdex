/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 国土地理院の逆ジオコーディング API と市町村コード表を扱う。
//!

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;

use crate::{Coordinates, Outcome};

const LOOKUP: &str = concat!(
    "https://mreversegeocoder.gsi.go.jp/reverse-geocoder/",
    "LonLatToAddress",
);
const MUNICIPALITIES: &str = "https://maps.gsi.go.jp/js/muni.js";

#[cfg(test)]
mod tests;

///
/// 国土地理院アダプタの通信状態と市町村コード表。
///
pub(super) struct Gsi {
    ///
    /// HTTP 接続を再利用するクライアント。
    ///
    client: Client,
    ///
    /// 座標照会エンドポイント。
    ///
    lookup_url: String,
    ///
    /// 市町村コード表の URL。
    ///
    municipalities_url: String,
    ///
    /// 初回の地名組立時に取得する市町村コードと表示名の対応。
    ///
    municipalities: Option<HashMap<String, String>>,
}

impl Gsi {
    ///
    /// 国土地理院の固定エンドポイントを使うアダプタを作る。
    /// # 戻り値
    /// 初期化したアダプタ、またはクライアント作成エラー。
    ///
    pub(super) fn new() -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self {
            client,
            lookup_url: LOOKUP.into(),
            municipalities_url: MUNICIPALITIES.into(),
            municipalities: None,
        })
    }

    ///
    /// 撮影座標を照会し、必要な場合に市町村名と町域名を結合する。
    /// # 概要
    /// 一時的な通信と応答の失敗は、次回の登録で再試行できる形で返す。
    /// # 引数
    /// * `coordinates` - 問い合わせ対象の緯度と経度。
    /// # 戻り値
    /// 地名取得結果、または固定の失敗を表すエラー。
    ///
    pub(super) async fn lookup(
        &mut self,
        coordinates: Coordinates,
    ) -> Result<Outcome> {
        /*
         * API から市町村コードと町域名を取得する。
         */
        let lookup = self.client.get(&self.lookup_url).query(&[
            ("lat", coordinates.latitude()),
            ("lon", coordinates.longitude()),
        ]);
        let response = match request(lookup).await? {
            Reply::Received(response) => response,
            Reply::Retry(error) => return Ok(Outcome::Retry(error)),
        };
        let decoded = match response.json::<Address>().await {
            Ok(decoded) => decoded,
            Err(error) => return body_error(error),
        };
        let Some(address) = decoded.results else {
            return Ok(Outcome::NotFound);
        };
        let Some(code) = address.code.as_deref().filter(|s| !s.is_empty())
        else {
            return Ok(Outcome::NotFound);
        };

        /*
         * 市町村コード表は、必要になったときに一度だけ取得する。
         */
        if self.municipalities.is_none() {
            let lookup = self.client.get(&self.municipalities_url);
            let response = match request(lookup).await? {
                Reply::Received(response) => response,
                Reply::Retry(error) => return Ok(Outcome::Retry(error)),
            };
            let text = match response.text().await {
                Ok(text) => text,
                Err(error) => return body_error(error),
            };
            self.municipalities = Some(parse_municipalities(&text)?);
        }
        let municipality = self.municipalities.as_ref()
            .and_then(|names| names.get(code))
            .context("市町村コードに対応する地名がありません")?;
        Ok(Outcome::Name(format!(
            "{municipality}{}",
            address.locality.as_deref().unwrap_or("")
        )))
    }
}

///
/// 逆引き API の応答本体。
///
#[derive(Deserialize)]
struct Address {
    ///
    /// 対応地点が返す市町村コードと町域。
    ///
    results: Option<AddressDetails>,
}

///
/// 対応地点について取得した情報。
///
#[derive(Deserialize)]
struct AddressDetails {
    ///
    /// 市町村コード表で使用するコード。
    ///
    #[serde(rename = "muniCd")]
    code: Option<String>,
    ///
    /// 市町村名の後に続く町域名。取得できない場合もある。
    ///
    #[serde(rename = "lv01Nm")]
    locality: Option<String>,
}

///
/// HTTP 要求の成否と一時的な失敗。
///
enum Reply {
    ///
    /// 読み取れる HTTP 応答。
    ///
    Received(Response),
    ///
    /// 後で再試行できるエラー。
    ///
    Retry(anyhow::Error),
}

///
/// API とコード表の HTTP 要求を送り、ステータスを分類する。
/// # 引数
/// * `builder` - URL とクエリを構成済みの要求。
/// # 戻り値
/// 成功または一時失敗。その他の HTTP エラーは Err。
///
async fn request(builder: reqwest::RequestBuilder) -> Result<Reply> {
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) => return Ok(Reply::Retry(error.without_url().into())),
    };
    let status = response.status();
    if status.is_success() {
        return Ok(Reply::Received(response));
    }
    if status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
    {
        return Ok(Reply::Retry(anyhow!("国土地理院 API: HTTP {status}")));
    }
    bail!("国土地理院 API の HTTP エラー: {status}");
}

///
/// HTTP 応答本体の読み取りエラーを分類する。
/// # 引数
/// * `error` - HTTP 本体の読み取りまたは変換時のエラー。
/// # 戻り値
/// 本体転送の一時失敗、または応答形式のエラー。
///
fn body_error(error: reqwest::Error) -> Result<Outcome> {
    if error.is_timeout() || error.is_body() {
        return Ok(Outcome::Retry(error.without_url().into()));
    }
    bail!("国土地理院 API の応答形式が不正です");
}

///
/// 市町村コード表のスクリプトからコードと表示名の組を読む。
/// # 引数
/// * `text` - 国土地理院の市町村コード表。
/// # 戻り値
/// 市町村コードをキーにした都道府県名と市町村名。空の表はエラー。
///
fn parse_municipalities(text: &str) -> Result<HashMap<String, String>> {
    /*
     * コード表の代入行から都道府県と市町村の表示名を取り出す。
     */
    let names: HashMap<_, _> = text.lines()
        .filter_map(|line| {
            let entry = line.trim().strip_prefix("GSI.MUNI_ARRAY[\"")?;
            let (code, rest) = entry.split_once("\"]")?;
            let data = rest.trim().strip_prefix('=')?.trim();
            let data = data.strip_prefix('\'')?.strip_suffix("';")?;
            let mut fields = data.split(',');
            let pref = fields.nth(1)?;
            let city = fields.nth(1)?;
            Some((code.to_string(), format!("{pref}{city}")))
        })
        .collect();
    ensure!(!names.is_empty(), "国土地理院の市町村コード表の形式が不正です");
    Ok(names)
}
