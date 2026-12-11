/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 共通設定の優先順位とエラーを検証する。
//!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Result;
use toml::Value;

use super::resolve;

///
/// テスト用の独立したディレクトリ。
///
struct Workspace {
    ///
    /// テスト用ディレクトリのパス。
    ///
    path: PathBuf,
}

impl Workspace {
    ///
    /// 設定テスト用ディレクトリを作成する。
    /// # 戻り値
    /// ディレクトリの作成結果。
    ///
    fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = env::temp_dir().join(format!(
            "imdex-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        Ok(Self { path })
    }

    ///
    /// テスト用の設定ファイルを配置する。
    /// # 引数
    /// * `path` - テスト用ディレクトリからの相対パス。
    /// * `data` - 設定本文。
    /// # 戻り値
    /// 設定ファイルの絶対パス。
    ///
    fn write(&self, path: &str, data: &str) -> Result<PathBuf> {
        let path = self.path.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, data)?;
        Ok(path)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

///
/// 共通・ローカル・環境変数の合成と、相対パスの出所を検証する。
/// # 注記
/// 作業ディレクトリとは別のディレクトリに共通設定を置く。
/// # 戻り値
/// テスト用ファイルの作成または設定解決のエラー。
///
#[test]
fn merges_configuration_by_item() -> Result<()> {
    let test = Workspace::new()?;
    let default =
        test.write("xdg/imdex/config.toml", "[catalog]\nroot = 'wrong'\n")?;
    let explicit = test.write(
        "config/common.toml",
        "[catalog]\nroot = 'photos'\n[llm]\nmodel = 'sample'\nbase_url = 'common'\n",
    )?;
    test.write(
        "config/photos/.imdex/config.toml",
        "[llm]\noutput_language = 'en'\nbase_url = 'local'\n",
    )?;

    let config = resolve(
        &test.path,
        None,
        Some(&explicit),
        Some(&default),
        Some("from-env"),
    )?;
    assert_eq!(config.root, test.path.join("config/photos"));
    let llm = config.values.get("llm").and_then(Value::as_table);
    let item = |name| {
        llm.and_then(|table| table.get(name))
            .and_then(Value::as_str)
    };
    assert_eq!(item("model"), Some("sample"));
    assert_eq!(item("output_language"), Some("en"));
    assert_eq!(item("base_url"), Some("from-env"));

    let config = resolve(
        &test.path,
        Some(Path::new("other")),
        Some(&explicit),
        Some(&default),
        None,
    )?;
    assert_eq!(config.root, test.path.join("other"));
    assert_eq!(config.values["llm"]["output_language"].as_str(), Some("ja"));
    Ok(())
}

///
/// 設定ファイルが任意の場合と入力エラーを区別できることを検証する。
/// # 注記
/// 共通設定とローカル設定の欠損、禁止項目、構文エラーを試す。
/// # 戻り値
/// テスト用ファイルの作成または設定解決のエラー。
///
#[test]
fn reports_invalid_or_mandatory_settings() -> Result<()> {
    let test = Workspace::new()?;
    let missing = test.path.join("missing.toml");
    let root = Some(Path::new("photos"));
    assert!(resolve(&test.path, root, None, Some(&missing), None).is_ok());
    assert!(resolve(&test.path, root, Some(&missing), None, None).is_err());
    assert!(resolve(&test.path, None, None, Some(&missing), None).is_err());

    let local = test.write("photos/.imdex/config.toml", "[catalog]\n")?;
    let result = resolve(&test.path, root, None, None, None).err();
    let diagnostic = result.expect("ローカルの catalog はエラー").to_string();
    assert!(diagnostic.contains(&local.to_string_lossy().into_owned()));
    assert!(diagnostic.contains("[catalog]"));

    test.write("photos/.imdex/config.toml", "[llm\n")?;
    let result = resolve(&test.path, root, None, None, None).err();
    let diagnostic = result.expect("不正な TOML はエラー").to_string();
    assert!(diagnostic.contains(&local.to_string_lossy().into_owned()));
    assert!(diagnostic.contains("TOML"));
    Ok(())
}
