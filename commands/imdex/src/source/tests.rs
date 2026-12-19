/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 更新中のファイル実体の照合を検証する。
//!

use std::fs::{self, File};
use std::path::PathBuf;

use anyhow::{Context, Result};

use imdex_core::photo::Observation;

use super::{Current, Source};

///
/// 同じ実体の移動を受け付け、属性をコピーした別実体は拒否する。
/// # 注記
/// 同じハンドルを保持したまま改名し、同じ内容・時刻の別ファイルで置換する。
/// # 戻り値
/// テストファイル・観測のエラー。
///
#[test]
fn matches_a_rename_but_not_a_replacement_with_same_attributes() -> Result<()> {
    /*
     * 監視が確定した現行世代を再現し、元のファイルを読み取る。
     */
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let old = root.join("old.jpg");
    let new = root.join("new.jpg");
    let replacement = root.join("replacement.jpg");
    fs::write(&old, b"example fixture")?;
    let meta = fs::metadata(&old)?;
    let mut current = Current {
        path: PathBuf::from("old.jpg"), observed: Observation::read(&meta)?,
    };
    let source = Source::read(root, &current)?.context("試験入力を読めません")?;
    assert_eq!(source.jpeg, b"example fixture");

    /*
     * 同じ ID と観測値で移動先を認識し、別ファイルに置換した後は拒否する。
     */
    fs::rename(&old, &new)?;
    current.path = PathBuf::from("new.jpg");
    assert!(source.matches(root, &current)?);
    fs::write(&replacement, b"example fixture")?;
    File::options().write(true).open(&replacement)?
        .set_modified(meta.modified()?)?;
    let new_observed = Observation::read(&fs::metadata(&replacement)?)?;
    assert_eq!(new_observed, current.observed);
    fs::rename(&replacement, &new)?;
    assert!(!source.matches(root, &current)?);
    Ok(())
}
