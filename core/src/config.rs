/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 共通設定とローカル設定を読み込む。
//!

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use directories::BaseDirs;
use toml::{Table, Value};

#[cfg(test)]
mod tests;

/// 画像解析 LLM の既定出力言語。
pub const DEFAULT_OUTPUT_LANGUAGE: &str = "ja";

/// 画像解析 API へ送信する JPEG の既定の総画素数上限。
pub const DEFAULT_MAX_IMAGE_PIXELS: u64 = 500_000;

/// 同時に画像解析 API を利用する画像数の既定の上限。
pub const DEFAULT_MAX_CONCURRENT_REQUESTS: usize = 1;

/// 更新時の休止までの既定の稼働時間（秒）。
pub const DEFAULT_UPDATE_WORK_SECONDS: u64 = 300;

/// 更新時の既定の休止時間（秒）。
pub const DEFAULT_UPDATE_REST_SECONDS: u64 = 30;

///
/// 管理ルートと、合成した共通設定。
///
pub struct Config {
    ///
    /// 管理ルートの絶対パス。
    ///
    pub root: PathBuf,
    ///
    /// 管理ルート以外の設定項目。
    ///
    pub values: Table,
}

///
/// 実行環境で使用する設定を解決する。
/// # 引数
/// * `target` - CLI で指定されたカタログのディレクトリまたは設定。
/// # 戻り値
/// 解決済みの設定、または設定の読取・解決エラー。
///
pub fn load(target: Option<&Path>) -> Result<Config> {
    let cwd = env::current_dir().context("作業ディレクトリを取得できません")?;
    let (env_file, default_file) = common_sources();
    let base_url = env::var("IMDEX_LLM_BASE_URL").ok();
    resolve(
        &cwd,
        target,
        env_file.as_deref(),
        default_file.as_deref(),
        base_url.as_deref(),
    )
}

///
/// 共通設定ファイルの作成先を解決する。
/// # 引数
/// * `file` - CLI で指定された作成先。
/// # 戻り値
/// 共通設定の絶対パス、または既定位置を決められない場合のエラー。
///
pub fn output_path(file: Option<&Path>) -> Result<PathBuf> {
    let cwd = env::current_dir().context("作業ディレクトリを取得できません")?;
    let (env_file, default_file) = common_sources();
    let path = match file {
        Some(path) => {
            ensure!(
                !path.as_os_str().is_empty(),
                "--config-output に空のパスは指定できません"
            );
            path
        }
        None => env_path(env_file.as_deref())?
            .or(default_file.as_deref())
            .context("共通設定の作成先を --config-output で指定してください")?,
    };
    Ok(cwd.join(path))
}

///
/// 環境変数と OS から共通設定の候補を取得する。
/// # 戻り値
/// 環境変数で明示されたパスと、OS に対応する既定のパス。
///
fn common_sources() -> (Option<PathBuf>, Option<PathBuf>) {
    let env_file = env::var_os("IMDEX_CONFIG").map(PathBuf::from);
    let default_file = BaseDirs::new()
        .map(|dirs|
            dirs
                .config_local_dir()
                .join("imdex")
                .join("config.toml")
        );
    (env_file, default_file)
}

///
/// 環境変数で指定された設定パスを検査する。
/// # 引数
/// * `path` - IMDEX_CONFIG の値。
/// # 戻り値
/// 未指定または有効な指定。空文字列は明示指定のエラー。
///
fn env_path(path: Option<&Path>) -> Result<Option<&Path>> {
    ensure!(
        path != Some(Path::new("")),
        "IMDEX_CONFIG に空のパスは指定できません"
    );
    Ok(path)
}

///
/// 読み込んだ設定を優先順位に従って合成する。
/// # 概要
/// 共通設定から管理ルートを確定し、その場所の設定を読み込む。
/// # 引数
/// * `cwd` - CLI の相対パスを解決する作業ディレクトリ。
/// * `target` - CLI で明示されたカタログのディレクトリまたは設定。
/// * `env_file` - 環境変数で明示された共通設定。
/// * `default_file` - OS の既定位置にある共通設定。
/// * `base_url` - 環境変数で指定された LLM の API 基点。
/// # 戻り値
/// 管理ルートと合成済みの設定。
///
fn resolve(
    cwd: &Path,
    target: Option<&Path>,
    env_file: Option<&Path>,
    default_file: Option<&Path>,
    base_url: Option<&str>,
) -> Result<Config> {
    /*
     * 位置引数を判定し、共通設定の読み込み元と管理ルートを選ぶ。
     */
    let (directory, explicit_file) = match target {
        Some(path) => {
            ensure!(
                !path.as_os_str().is_empty(),
                "カタログの位置引数に空のパスは指定できません"
            );
            let path = cwd.join(path);
            let info = fs::metadata(&path).with_context(|| {
                format!("カタログの指定を確認できません: {}", path.display())
            })?;
            if info.is_dir() {
                (Some(path), None)
            } else if info.is_file() {
                (None, Some(path))
            } else {
                bail!(
                    "カタログにはディレクトリか通常ファイルを指定してください: {}",
                    path.display()
                );
            }
        }
        None => (None, None),
    };
    let file = match explicit_file {
        Some(path) => Some(path),
        None => env_path(env_file)?.map(|path| cwd.join(path)),
    };
    let optional = file.is_none();
    let common_path = file.or_else(|| default_file.map(|path| cwd.join(path)));
    let mut common = match &common_path {
        Some(path) => read_table(path, optional)?,
        None => Table::new(),
    };
    let root = match directory {
        Some(path) => path,
        None => resolve_catalog_root(&common, common_path.as_deref())?,
    };
    common.remove("catalog");

    /*
     * 既定値に共通設定、ローカル設定、環境変数を適用
     */
    let local_path = root.join(".imdex").join("config.toml");
    let local = read_table(&local_path, true)?;
    if local.contains_key("catalog") {
        bail!(
            "{}: ローカル設定では [catalog] を指定できません",
            local_path.display()
        );
    }
    /*
     * 更新間隔は稼働時間と休止時間を一組として置き換える。
     */
    if local.get("update").and_then(Value::as_table)
        .is_some_and(|update| update.contains_key("interval"))
        && let Some(update) = common.get_mut("update").and_then(Value::as_table_mut)
    {
        update.remove("interval");
    }
    let mut llm = Table::new();
    llm.insert(
        "output_language".into(),
        Value::String(DEFAULT_OUTPUT_LANGUAGE.into()),
    );
    let mut values = Table::new();
    values.insert("llm".into(), Value::Table(llm));
    merge(&mut values, common);
    merge(&mut values, local);
    if let Some(url) = base_url {
        let mut llm = Table::new();
        llm.insert("base_url".into(), Value::String(url.into()));
        let mut overrides = Table::new();
        overrides.insert("llm".into(), Value::Table(llm));
        merge(&mut values, overrides);
    }
    Ok(Config { root, values })
}

///
/// 共通設定の catalog.root から管理ルートを解決する。
/// # 引数
/// * `common` - 共通設定のテーブル。
/// * `file` - 共通設定を読み込むときに指定したパス。
/// # 戻り値
/// 管理ルートの絶対パス、または設定値・ディレクトリのエラー。
///
fn resolve_catalog_root(
    common: &Table,
    file: Option<&Path>,
) -> Result<PathBuf> {
    let file = file.context(
        "管理ルートを位置引数または共通設定の catalog.root で指定してください",
    )?;
    let parent = file.parent().context("共通設定の親を確認できません")?;

    /*
     * 設定の指定名を基準に解決する。リンクの参照先へ置き換えない。
     */
    let root = (|| -> Result<PathBuf> {
        let value = common
            .get("catalog")
            .and_then(|catalog| catalog.get("root"))
            .context("catalog.root が指定されていません")?;
        let path = value.as_str()
            .context("catalog.root は文字列で指定してください")?;
        ensure!(!path.is_empty(), "catalog.root に空のパスは指定できません");
        Ok(parent.join(path))
    })().with_context(|| format!("共通設定: {}", file.display()))?;

    let info = fs::metadata(&root).with_context(|| {
        format!(
            "{} の catalog.root を確認できません: {}",
            file.display(),
            root.display()
        )
    })?;
    ensure!(
        info.is_dir(),
        "{} の catalog.root はディレクトリを指定してください: {}",
        file.display(),
        root.display()
    );
    Ok(root)
}

///
/// TOML ファイルをテーブルとして読み込む。
/// # 引数
/// * `path` - 設定ファイルのパス。
/// * `optional` - ファイルの欠損を許容するか。
/// # 戻り値
/// 設定テーブル。欠損を許容した場合は空のテーブル。
///
fn read_table(path: &Path, optional: bool) -> Result<Table> {
    let read = || -> Result<String> {
        ensure!(
            fs::metadata(path)?.is_file(),
            "設定には通常ファイルを使用してください"
        );
        Ok(fs::read_to_string(path)?)
    };
    let source = match read() {
        Err(err)
            if optional
                && err.downcast_ref::<std::io::Error>()
                    .is_some_and(|err| err.kind() == ErrorKind::NotFound) =>
        {
            return Ok(Table::new());
        }
        result => result.with_context(|| {
            format!("設定ファイルを読み込めません: {}", path.display())
        })?,
    };
    source.parse().with_context(|| {
        format!("設定ファイルの TOML が不正です: {}", path.display())
    })
}

///
/// 指定された項目で設定テーブルを上書きする。
/// # 引数
/// * `base` - 上書きされる設定。
/// * `overrides` - 優先する設定。
/// # 戻り値
/// なし。
///
fn merge(base: &mut Table, overrides: Table) {
    for (name, value) in overrides {
        match (base.get_mut(&name), value) {
            (Some(Value::Table(target)), Value::Table(source)) => {
                merge(target, source);
            }
            (_, value) => {
                base.insert(name, value);
            }
        }
    }
}
