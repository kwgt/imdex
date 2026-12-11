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

use anyhow::{Context, Result, bail};
use directories::BaseDirs;
use toml::{Table, Value};

#[cfg(test)]
mod tests;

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
/// * `file` - CLI で指定された共通設定。
/// * `root` - CLI で指定された管理ルート。
/// # 戻り値
/// 解決済みの設定、または設定の読取・解決エラー。
///
pub fn load(file: Option<&Path>, root: Option<&Path>) -> Result<Config> {
    let cwd = env::current_dir().context("作業ディレクトリを取得できません")?;
    let (env_file, default_file) = common_sources();
    let base_url = env::var("IMDEX_LLM_BASE_URL").ok();
    resolve(
        &cwd,
        root,
        file.or(env_file.as_deref()),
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
    select_path(&cwd, file.or(env_file.as_deref()), default_file.as_deref())
        .context("共通設定の作成先を --config で指定してください")
}

///
/// 環境変数と OS から共通設定の候補を取得する。
/// # 戻り値
/// 環境変数で明示されたパスと、OS に対応する既定のパス。
///
fn common_sources() -> (Option<PathBuf>, Option<PathBuf>) {
    let env_file = env::var_os("IMDEX_CONFIG").map(PathBuf::from);
    let default_file = BaseDirs::new()
        .map(|dirs| dirs.config_dir().join("imdex").join("config.toml"));
    (env_file, default_file)
}

///
/// 共通設定の候補を選び、相対パスを解決する。
/// # 引数
/// * `cwd` - 現在の作業ディレクトリ。
/// * `file` - CLI または環境変数で明示された設定。
/// * `default_file` - OS に対応する既定の設定。
/// # 戻り値
/// 選択された共通設定の絶対パス。候補がなければ None。
///
fn select_path(
    cwd: &Path,
    file: Option<&Path>,
    default_file: Option<&Path>,
) -> Option<PathBuf> {
    file.or(default_file).map(|path| cwd.join(path))
}

///
/// 読み込んだ設定を優先順位に従って合成する。
/// # 概要
/// 共通設定から管理ルートを確定し、その場所の設定を読み込む。
/// # 引数
/// * `cwd` - CLI の相対パスを解決する作業ディレクトリ。
/// * `root` - CLI で明示された管理ルート。
/// * `file` - CLI または環境変数で明示された共通設定。
/// * `default_file` - OS の既定位置にある共通設定。
/// * `base_url` - 環境変数で指定された LLM の API 基点。
/// # 戻り値
/// 管理ルートと合成済みの設定。
///
fn resolve(
    cwd: &Path,
    root: Option<&Path>,
    file: Option<&Path>,
    default_file: Option<&Path>,
    base_url: Option<&str>,
) -> Result<Config> {
    /*
     * 共通設定の選択と管理ルートの確定
     */
    let common_path = select_path(cwd, file, default_file);
    let mut common = match &common_path {
        Some(path) => read_table(path, file.is_none())?,
        None => Table::new(),
    };
    let root = match root {
        Some(path) => cwd.join(path),
        None => {
            let path = common
                .get("catalog")
                .and_then(|catalog| catalog.get("root"))
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .and_then(|path| {
                    common_path.as_deref()?.parent().map(|dir| dir.join(path))
                });
            path.context(
                "管理ルートを --root または catalog.root で指定してください",
            )?
        }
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
    let mut llm = Table::new();
    llm.insert("output_language".into(), Value::String("ja".into()));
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
/// TOML ファイルをテーブルとして読み込む。
/// # 引数
/// * `path` - 設定ファイルのパス。
/// * `optional` - ファイルの欠損を許容するか。
/// # 戻り値
/// 設定テーブル。欠損を許容した場合は空のテーブル。
///
fn read_table(path: &Path, optional: bool) -> Result<Table> {
    let source = match fs::read_to_string(path) {
        Err(err) if optional && err.kind() == ErrorKind::NotFound => {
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
