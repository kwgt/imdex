/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! CLI から更新間隔を指定できることを検証する。
//!

use std::fs;
use std::process::Command;

use anyhow::Result;
use tempfile::tempdir;

use imdex_core::db;

///
/// CLI の間隔が設定を上書きし、不正な引数を拒否することを確認する。
/// # 注記
/// 空のカタログに、ローカル設定で不完全な `interval` を置く。
/// # 戻り値
/// カタログやプロセスの操作結果。
///
#[test]
fn update_interval_requires_two_positive_arguments_and_overrides_config()
-> Result<()> {
    /*
     * ローカル設定の不完全な間隔が共通設定で補われないことを確認する。
     */
    let dir = tempdir()?;
    let photos = dir.path().join("photos");
    fs::create_dir(&photos)?;
    db::initialize(&photos)?;
    let config = dir.path().join("config.toml");
    fs::write(&config, concat!(
        "[catalog]\nroot = 'photos'\n[update]\n",
        "interval = { work = 300, rest = 30 }\n",
    ))?;
    fs::write(photos.join(".imdex/config.toml"),
        "[update]\ninterval = { work = 10 }\n")?;
    let update = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_imdex"));
        command.args(["--log-level", "off", "update"]).arg(&config);
        command
    };
    let output = update().output()?;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr)?.contains("update.interval.rest"));

    /*
     * 正の整数を2個与えた場合だけ、CLI の指定で設定を上書きする。
     */
    let output = update().args(["--interval", "1", "1"]).output()?;
    assert!(output.status.success(), "{output:?}");
    for args in [&["--interval", "1"][..], &["--interval", "1", "0"]] {
        let output = update().args(args).output()?;
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
    Ok(())
}
