/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! メタ情報更新中の稼働時間と休止時間を管理する。
//!

use std::num::NonZeroU64;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use toml::{Table, Value};

///
/// 1回の稼働と休止の長さ。
///
struct Interval {
    /// 新しい処理を投入する時間。
    work: Duration,
    /// 投入済みの処理が完了してから休む時間。
    rest: Duration,
}

///
/// 更新全体で共有する休止の設定と、現在の稼働の開始時刻。
///
pub(crate) struct Pacing {
    /// 休止を有効にした場合の稼働・休止時間。
    interval: Option<Interval>,
    /// 最初の処理または直近の休止終了時に計った時刻。
    started: Option<Instant>,
}

impl Pacing {
    ///
    /// CLI または合成済みの設定から稼働・休止時間を決める。
    /// # 概要
    /// CLI がなければファイルの設定を読み、両方になければ休止しない。
    /// # 引数
    /// * `config` - 共通設定とローカル設定を合成した値。
    /// * `cli_interval` - CLI が指定した稼働・休止時間（秒）。
    /// # 戻り値
    /// 更新の休止設定、または設定値の誤り。
    ///
    pub(super) fn read(
        config: &Table,
        cli_interval: Option<[NonZeroU64; 2]>,
    ) -> Result<Self> {
        /*
         * 明示した CLI のペアを優先し、ファイルにあれば設定値を検証する。
         */
        let interval = if let Some([work, rest]) = cli_interval {
            Some(Interval {
                work: Duration::from_secs(work.get()),
                rest: Duration::from_secs(rest.get()),
            })
        } else {
            let update = config.get("update").map(|value| {
                value.as_table().context("update はテーブルで指定してください")
            }).transpose()?;
            update.and_then(|table| table.get("interval")).map(|value| {
                let interval = value.as_table()
                    .context("update.interval はテーブルで指定してください")?;
                Ok::<_, anyhow::Error>(Interval {
                    work: seconds(interval, "work")?,
                    rest: seconds(interval, "rest")?,
                })
            }).transpose()?
        };
        Ok(Self { interval, started: None })
    }

    ///
    /// 安全に休止できる境界で稼働時間を確認する。
    /// # 概要
    /// 休止が必要な場合は、投入済み処理の確定後に待機する。
    /// # 引数
    /// * `drain` - 投入済みの処理を確定し終える操作。
    /// # 戻り値
    /// 次の処理を始められる場合は Ok、確定に失敗した場合はエラー。
    ///
    pub(crate) fn before_work(
        &mut self,
        drain: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let Some(interval) = &self.interval else { return Ok(()); };
        let started = self.started.get_or_insert_with(Instant::now);
        if started.elapsed() >= interval.work {
            drain()?;
            log::info!("更新処理を休止します: {} 秒", interval.rest.as_secs());
            thread::sleep(interval.rest);
            log::info!("更新処理を再開します");
            *started = Instant::now();
        }
        Ok(())
    }
}

///
/// 更新間隔の設定から必須の正の整数を秒数として取り出す。
/// # 引数
/// * `interval` - 稼働・休止時間を持つテーブル。
/// * `key` - 取得する項目名。
/// # 戻り値
/// 有効な時間、または型・範囲・欠落のエラー。
///
fn seconds(interval: &Table, key: &str) -> Result<Duration> {
    interval.get(key).and_then(Value::as_integer)
        .and_then(|value| u64::try_from(value).ok())
        .and_then(NonZeroU64::new).map(|value| Duration::from_secs(value.get()))
        .with_context(|| format!("update.interval.{key} は正の整数で指定してください"))
}

///
/// 省略・ペア指定・CLI の優先と不正な設定の診断を確認する。
/// # 注記
/// 複数の TOML 入力を解決し、正でない値や欠落を拒否する。
/// # 戻り値
/// テストの結果。
///
#[test]
fn reads_optional_positive_intervals_and_prefers_cli() -> Result<()> {
    let absent = Pacing::read(&"[update]".parse()?, None)?;
    assert!(absent.interval.is_none());
    let config: Table =
        "[update]\ninterval = { work = 300, rest = 30 }".parse()?;
    let configured = Pacing::read(&config, None)?.interval.expect("設定を適用");
    assert_eq!(configured.work.as_secs(), 300);
    assert_eq!(configured.rest.as_secs(), 30);

    for invalid in ["{ work = 1 }", "{ work = 2, rest = 0 }", "false"] {
        let config = format!("[update]\ninterval = {invalid}").parse()?;
        assert!(Pacing::read(&config, None).is_err());
        let override_times = [NonZeroU64::MIN, NonZeroU64::MIN];
        let overridden = Pacing::read(&config, Some(override_times))?
            .interval.expect("CLI 指定を適用");
        assert_eq!(overridden.work.as_secs(), 1);
        assert_eq!(overridden.rest.as_secs(), 1);
    }
    Ok(())
}

///
/// 稼働時間を超えたときにだけ処理を確定し、休止することを確認する。
/// # 注記
/// 開始時刻を調整して期限前と期限後を試し、失敗時は休止の記録を更新しない。
/// # 戻り値
/// テストの結果。
///
#[test]
fn drains_before_rest_and_restarts_work_clock() -> Result<()> {
    let mut pacing = Pacing::read(
        &"[update]\ninterval = { work = 300, rest = 1 }".parse()?, None,
    )?;
    pacing.before_work(|| panic!("初回は休止せずに処理を開始する"))?;
    let interval = pacing.interval.as_mut().expect("休止設定あり");
    interval.work = Duration::ZERO;
    interval.rest = Duration::from_millis(5);
    let started = pacing.started;
    let error = pacing.before_work(|| anyhow::bail!("投入済み処理の失敗"));
    assert!(error.is_err());
    assert_eq!(pacing.started, started);

    let mut drained = None;
    pacing.before_work(|| {
        drained = Some(Instant::now());
        Ok(())
    })?;
    let paused = pacing.started.unwrap().duration_since(drained.unwrap());
    assert!(paused >= Duration::from_millis(5));
    Ok(())
}
