/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 検索 CLI の結果と診断のパス出力を確認する。
//!

use std::path::Path;
use std::process::Command;

use anyhow::Result;
use tempfile::tempdir;

use imdex_core::db;

///
/// 検索結果と DB 不在時の診断が通常形式のパスを出力することを確認する。
/// # 注記
/// 正規化した管理ルートを指定し、検索結果の改行と NUL 区切りも比較する。
/// # 戻り値
/// テストの実行結果。
///
#[test]
fn search_prints_paths_in_standard_form() -> Result<()> {
    /*
     * DB がない段階で、診断のパスを確認する。
     */
    let dir = tempdir()?;
    let root = dir.path().canonicalize()?;
    let display_root = root.display().to_string();
    #[cfg(windows)]
    let display_root = if let Some(unc) = display_root.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        display_root.trim_start_matches(r"\\?\").to_owned()
    };
    let mut search = Command::new(env!("CARGO_BIN_EXE_imdex"));
    search.args(["search", "--tag", "test"]).arg(&root)
        .env_remove("IMDEX_CONFIG");
    let output = search.output()?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr)?;
    let db_path = db::database_path(display_root.as_ref());
    assert!(stderr.contains(db_path.to_string_lossy().as_ref()), "{stderr}");
    #[cfg(windows)]
    assert!(!stderr.contains(r"\\?\"), "{stderr}");

    /*
     * 検索対象を一件登録し、両方の区切り文字でパスを照合する。
     */
    db::initialize(&root)?;
    let connection = db::open_read_write(&root)?;
    connection.execute_batch(
        "INSERT INTO file_state
            (file_id, relative_path, generation, present, processed_generation)
            VALUES (1, CAST('写真.jpg' AS BLOB), 1, 1, 1);
         INSERT INTO image_metadata (file_id, source_generation, place_status)
            VALUES (1, 1, 'no_gps');
         INSERT INTO image_tags VALUES (1, 'subject', 'test');",
    )?;
    drop(connection);
    let expected = Path::new(&display_root).join("写真.jpg");
    let mut expected = expected.as_os_str().as_encoded_bytes().to_vec();
    expected.push(b'\n');
    let output = search.output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, expected);
    assert!(output.stderr.is_empty());
    *expected.last_mut().unwrap() = 0;
    let output = search.arg("--null").output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, expected);
    Ok(())
}
