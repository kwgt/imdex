/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 設定から Embedding のモデルとリビジョンを確定する。
//!

use anyhow::{Context, Result, bail, ensure};
use toml::{Table, Value};

use crate::Profile;

///
/// 指定されたモデルの設定を対応する既定プロファイルに適用する。
/// # 概要
/// 従来の文字列形式と、モデル名とコミット ID を持つテーブルを扱う。
/// # 引数
/// * `values` - 合成済みの設定。
/// * `key` - `embedding` テーブルにあるモデルの項目名。
/// * `profile` - 対応するモデルの既定プロファイル。
/// # 戻り値
/// 確定したプロファイル、または設定のエラー。
///
pub fn configured_profile(
    values: &Table,
    key: &str,
    mut profile: Profile,
) -> Result<Profile> {
    /*
     * 設定がなければ対応するモデルの既定値を使う。
     */
    let section = values.get("embedding").map(|value| {
        value.as_table().context("embedding はテーブルで指定してください")
    }).transpose()?;
    let Some(model) = section.and_then(|section| section.get(key)) else {
        return Ok(profile);
    };

    /*
     * モデル名と、指定された場合は固定コミット ID を検証する。
     */
    let (name, revision) = match model {
        Value::String(name) => (name.as_str(), None),
        Value::Table(model) => {
            let name = model.get("name").and_then(Value::as_str)
                .with_context(|| {
                    format!("embedding.{key}.name は文字列で指定してください")
                })?;
            (name, model.get("rev"))
        }
        _ => bail!("embedding.{key} は文字列かテーブルで指定してください"),
    };
    ensure!(name == profile.model_id,
        "embedding.{key} のモデルに対応していません: {name}（対応モデル {}）",
        profile.model_id);
    if let Some(revision) = revision {
        let rev = revision.as_str().filter(|rev| {
            rev.len() == 40 && rev.bytes().all(|byte| byte.is_ascii_hexdigit())
        }).with_context(|| {
            format!("embedding.{key}.rev は40桁のコミット ID を指定してください")
        })?;
        profile.revision = rev.to_ascii_lowercase().into();
    }
    Ok(profile)
}

///
/// 既存の形式とコミットを明示した形式で同じ設定解決を使えることを確認する。
/// # 注記
/// 省略、既存形式、テーブル形式を順に解析し、ブランチ名を拒否する。
/// # 戻り値
/// 設定の解析・解決結果。
///
#[test]
fn resolves_model_revision() -> Result<()> {
    use crate::IMAGE;

    for config in [
        "", "[embedding]\nimage_model = 'Qdrant/clip-ViT-B-32-vision'",
        "[embedding]\nimage_model = { name = 'Qdrant/clip-ViT-B-32-vision' }",
    ] {
        let values = config.parse()?;
        assert_eq!(configured_profile(&values, "image_model", IMAGE)?.revision,
            IMAGE.revision);
    }
    let model = IMAGE.model_id;
    let values = format!("[embedding]\nimage_model = {{ name = '{model}', \
        rev = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA' }}").parse()?;
    assert_eq!(configured_profile(&values, "image_model", IMAGE)?.revision,
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let values = format!(
        "[embedding]\nimage_model = {{ name = '{model}', rev = 'main' }}",
    ).parse()?;
    assert!(configured_profile(&values, "image_model", IMAGE).is_err());
    Ok(())
}
