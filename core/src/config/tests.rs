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
    fs::create_dir(test.path.join("other"))?;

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
/// 更新間隔を稼働と休止の組として上書きすることを確認する。
/// # 注記
/// ローカル側で片方だけ指定しても共通設定から補われないことを確認する。
/// # 戻り値
/// 設定ファイルの準備と解決の結果。
///
#[test]
fn replaces_update_interval_as_one_value() -> Result<()> {
    let test = Workspace::new()?;
    let common = test.write("common.toml", concat!(
        "[catalog]\nroot = 'photos'\n[update]\n",
        "interval = { work = 300, rest = 30 }\n",
    ))?;
    test.write("photos/.imdex/config.toml", "[update]\ninterval = { work = 60 }\n")?;
    let config = resolve(&test.path, Some(&common), None, None, None)?;
    let interval = config.values["update"]["interval"].as_table().unwrap();
    assert_eq!(interval["work"].as_integer(), Some(60));
    assert!(!interval.contains_key("rest"));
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
    fs::create_dir(test.path.join("photos"))?;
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

///
/// 位置引数の種別によって共通設定を選択することを検証する。
/// # 注記
/// 拡張子のない設定、環境変数による選択、空値と欠損を試す。
/// # 戻り値
/// テスト用ファイルの作成または設定解決のエラー。
///
#[test]
fn selects_catalog_by_path_type() -> Result<()> {
    let test = Workspace::new()?;
    let user_file = Path::new("settings/catalog");
    let env_file = Path::new("settings/environment");
    fs::create_dir_all(test.path.join("settings/photos"))?;
    fs::create_dir(test.path.join("photos"))?;
    test.write("settings/catalog", "[catalog]\nroot = 'photos'\n")?;
    test.write(
        "settings/environment",
        "[catalog]\nroot = 5\n[llm]\nmodel = 'environment'\n",
    )?;

    /*
     * 通常ファイルは環境変数より優先し、指定名の親でルートを解決する。
     */
    let config = resolve(
        &test.path, Some(user_file), Some(Path::new("")), None, None,
    )?;
    assert_eq!(config.root, test.path.join("settings/photos"));

    /*
     * ディレクトリ指定と共通設定を組み合わせる。
     */
    let config = resolve(
        &test.path, Some(Path::new("photos")), Some(env_file), None, None,
    )?;
    assert_eq!(config.root, test.path.join("photos"));
    assert_eq!(config.values["llm"]["model"].as_str(), Some("environment"));

    /*
     * 位置引数や環境変数の不正な指定ではフォールバックしない。
     */
    assert!(resolve(
        &test.path, Some(Path::new("missing")), None, Some(user_file), None,
    ).is_err());
    let error = resolve(
        &test.path, None, Some(Path::new("")), Some(user_file), None,
    ).err().expect("空の IMDEX_CONFIG はエラー");
    assert!(error.to_string().contains("IMDEX_CONFIG"));
    Ok(())
}
