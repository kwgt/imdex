/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 更新コマンドの設定を確認する。
//!

use anyhow::Result;
use toml::Table;

use super::{DEFAULT_MAX_IMAGE_PIXELS, PromptMode, VisionOptions, image_limit};

///
/// 省略・明示値・不正値に対する画素数上限の解決を確認する。
/// # 注記
/// 合成済み設定を表す TOML から正の整数と無効な値を読む。
/// # 戻り値
/// 試験用設定の読み込み結果。
///
#[test]
fn reads_positive_pixel_limit_or_default() -> Result<()> {
    assert_eq!(
        image_limit(&Table::new())?,
        DEFAULT_MAX_IMAGE_PIXELS,
    );
    let config = "[llm]\nmax_image_pixels = 1000000".parse()?;
    assert_eq!(image_limit(&config)?, 1_000_000);
    for value in ["0", "-1", "2.5", "\"500000\""] {
        let config = format!("[llm]\nmax_image_pixels = {value}").parse()?;
        assert!(image_limit(&config).is_err());
    }
    Ok(())
}

///
/// モードの解決順と同時実行上限の検査を確認する。
/// # 注記
/// 合成済み設定を表す TOML で、省略、明示値、型と範囲の不正を試す。
/// # 戻り値
/// 試験用設定の読み込み結果。
///
#[test]
fn reads_vision_options() -> Result<()> {
    let defaults = VisionOptions::read(&"[llm]".parse()?, None)?;
    assert_eq!(defaults.mode, PromptMode::Full);
    assert_eq!(defaults.concurrency, 1);
    let config = concat!("[llm]\nprompt_mode = \"restricted\"\n",
                         "max_concurrent_requests = 2").parse()?;
    let options = VisionOptions::read(&config, None)?;
    assert_eq!(options.mode, PromptMode::Restricted);
    assert_eq!(VisionOptions::read(&config, Some(PromptMode::Normal))?.mode,
               PromptMode::Normal);
    assert_eq!(options.concurrency, 2);

    /*
     * 不正なモードと同時実行数を拒否する。
     */
    for assignment in [
        "prompt_mode = 1", "prompt_mode = \"unknown\"",
        "max_concurrent_requests = 0",
        "max_concurrent_requests = 3", "max_concurrent_requests = 2.0",
    ] {
        let config = format!("[llm]\n{assignment}").parse()?;
        assert!(VisionOptions::read(&config, None).is_err(), "{assignment}");
    }
    Ok(())
}
