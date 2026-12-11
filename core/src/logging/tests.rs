/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 実際のローテーションしきい値と保持本数を検証する。
//!

use std::fs;

use anyhow::Result;
use flexi_logger::Logger;

use super::{HISTORY, ROTATE_SIZE, file_output, file_spec};

///
/// 現行ログを含めて10本だけ保持することを確認する。
/// # 注記
/// 本番と同じしきい値で履歴の上限を超える件数を書き込む。
/// # 戻り値
/// 一時領域やロガーを準備できない場合のエラー。
///
#[test]
fn rotates_at_configured_size_and_keeps_nine_archives() -> Result<()> {
    /*
     * 2,000,000 バイトのしきい値を繰り返し越える。
     */
    let directory = tempfile::tempdir()?;
    let logger = Logger::try_with_str("info")?;
    let handle =
        file_output(logger, file_spec(directory.path(), "imdex-probe"))
            .start()?;
    let payload = "x".repeat(32_000);
    for index in 0..800 {
        log::info!("record={index} {payload}");
    }
    handle.shutdown();

    /*
     * 現行ログと保持された履歴を確認する。
     */
    let current = directory.path().join("imdex-probe_rCURRENT.log");
    let files =
        fs::read_dir(directory.path())?.collect::<std::io::Result<Vec<_>>>()?;
    assert_eq!(files.len(), HISTORY + 1);
    assert!(fs::read_to_string(current)?.contains("record=799 "));
    for file in files {
        if file.file_name() != "imdex-probe_rCURRENT.log" {
            let size = file.metadata()?.len();
            assert!((ROTATE_SIZE..ROTATE_SIZE + 33_000).contains(&size));
        }
    }
    Ok(())
}
