/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 走査中のファイル・ディレクトリ変更を検証する。
//!

use std::fs;

use anyhow::Result;

use crate::db::PathFormat;

use super::{confirm_file, observe};

///
/// 観測済みの変更と欠落との差を検出できることを確認する。
/// # 注記
/// 走査後に既存候補を書き換え、新規候補を配置する。
/// # 戻り値
/// テスト領域の操作と走査のエラー。
///
#[test]
fn rejects_a_file_changed_or_added_since_observation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let original = root.path().join("old.jpg");
    fs::write(&original, b"a")?;
    let observed =
        observe(root.path(), PathFormat::Portable, std::path::Path::new(""))?;
    let original_observation =
        observed.files.get(b"old.jpg".as_slice()).copied();
    assert!(original_observation.is_some());
    fs::write(&original, b"changed")?;
    fs::write(root.path().join("new.jpg"), b"new")?;
    assert!(
        confirm_file(
            root.path(),
            PathFormat::Portable,
            b"old.jpg",
            original_observation,
        )
        .is_err()
    );
    assert!(
        confirm_file(root.path(), PathFormat::Portable, b"new.jpg", None,)
            .is_err()
    );
    Ok(())
}

///
/// 訪問後に置き換わったディレクトリを検出する。
/// # 注記
/// 走査後に別のディレクトリを同じ名前へ移し、現在の実体を照合する。
/// # 戻り値
/// テスト領域の操作と走査のエラー。
///
#[test]
fn rejects_a_replaced_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let subdir = root.path().join("photos");
    fs::create_dir(&subdir)?;
    let observed =
        observe(root.path(), PathFormat::Portable, std::path::Path::new(""))?;
    fs::rename(&subdir, root.path().join("moved"))?;
    fs::write(&subdir, b"not a directory")?;
    assert!(
        observed
            .confirm(root.path(), PathFormat::Portable, [])
            .is_err()
    );
    Ok(())
}
