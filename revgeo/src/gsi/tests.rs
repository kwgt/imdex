/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 国土地理院アダプタの応答分類と名前解決を検証する。
//!

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

use super::{Coordinates, Gsi, Outcome};

///
/// 該当なし・一時失敗・成功を区別し、コード表を再利用する。
/// # 注記
/// テストサーバーの固定応答に対して同じ座標で照会する。
/// # 戻り値
/// 試験サーバー・通信・アダプタのエラー。
///
#[test]
fn classifies_replies_and_caches_the_municipality_table() -> Result<()> {
    /*
     * 逆引き API・市町村コード表の両方の応答を再現する。
     */
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = thread::spawn(move || -> Result<()> {
        let address = r#"{"results":{"muniCd":"13101","lv01Nm":"丸の内"}}"#;
        let table = "GSI.MUNI_ARRAY[\"13101\"] = '13,東京都,13101,千代田区';";
        let lookup = "/lookup?lat=35.5&lon=139.25";
        for (path, status, body) in [
            (lookup, "200 OK", "{}"),
            (lookup, "429 Too Many Requests", ""),
            (lookup, "200 OK", address),
            ("/muni", "503 Service Unavailable", ""),
            (lookup, "200 OK", address),
            ("/muni", "200 OK", table),
            (lookup, "200 OK", address),
            (lookup, "401 Unauthorized", ""),
            (lookup, "200 OK", r#"{"results":{"muniCd":42}}"#),
        ] {
            let (stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request)?;
            assert_eq!(request.trim_end(), format!("GET {path} HTTP/1.1"));
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header)? <= 2 {
                    break;
                }
            }
            write!(reader.get_mut(), "HTTP/1.1 {status}\r\n\
                   Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len())?;
        }
        Ok(())
    });

    /*
     * 再照会の状態と、コード表を繰り返し取得しないことを確かめる。
     */
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()?;
    let mut geocoder = Gsi::new()?;
    geocoder.lookup_url = format!("{base}/lookup");
    geocoder.municipalities_url = format!("{base}/muni");
    let coordinates = Coordinates::new(35.5, 139.25).context("試験座標")?;
    runtime.block_on(async {
        let outcome = geocoder.lookup(coordinates).await?;
        assert!(matches!(outcome, Outcome::NotFound));
        for _ in 0..2 {
            let outcome = geocoder.lookup(coordinates).await?;
            assert!(matches!(outcome, Outcome::Retry(_)));
        }
        for _ in 0..2 {
            assert!(matches!(geocoder.lookup(coordinates).await?,
                Outcome::Name(name) if name == "東京都千代田区丸の内"));
        }
        assert!(geocoder.lookup(coordinates).await.is_err());
        assert!(geocoder.lookup(coordinates).await.is_err());
        Ok::<_, anyhow::Error>(())
    })?;
    server.join().map_err(|_| anyhow!("HTTP 試験サーバーが失敗しました"))?
}

///
/// 公開地点の地名が製品アダプタから得られることを確認する。
/// # 注記
/// 明示的に実行した場合だけ、東京駅付近の公開座標を1件照会する。
/// # 戻り値
/// 外部通信、応答形式、地名の確認に失敗した場合のエラー。
///
#[test]
#[ignore = "国土地理院の外部 API へ接続して公開座標を照会する"]
fn resolves_a_public_station_coordinate() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all().build()?;
    let coordinates = Coordinates::new(35.681236, 139.767125)
        .context("試験座標")?;
    let outcome = runtime.block_on(Gsi::new()?.lookup(coordinates))?;
    match outcome {
        Outcome::Name(place) if place.contains("東京都千代田区丸の内") => {
            Ok(())
        }
        Outcome::Retry(error) => {
            Err(error).context("一時的に地名を取得できません")
        }
        _ => Err(anyhow!("東京駅付近の地名を確認できません")),
    }
}
