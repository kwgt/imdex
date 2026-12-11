/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 固定リビジョンのモデルから要約と JPEG の特徴量を生成する。
//!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
use fastembed::{
    AutoDevicePolicy, ImageEmbedding, ImageInitOptionsUserDefined,
    InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel, UserDefinedImageEmbeddingModel,
};

pub use imdex_core::embedding_profile::{IMAGE, Profile, SUMMARY};

///
/// 実行内で使用するモデルを初回の推論時に読み込み、再利用する。
///
#[derive(Default)]
pub struct Session {
    ///
    /// 要約用の E5 モデル。未使用時は読み込まない。
    ///
    text: Option<TextEmbedding>,
    ///
    /// JPEG 用の CLIP モデル。未使用時は読み込まない。
    ///
    image: Option<ImageEmbedding>,
}

impl Session {
    ///
    /// multilingual-e5-small でテキストを埋め込む。
    /// # 引数
    /// * `text` - 用途に応じて `query: ` または `passage: ` を付けた文。
    /// # 戻り値
    /// テキストの特徴量、またはモデル・推論のエラー。
    ///
    pub fn text_vector(&mut self, text: &str) -> Result<Vec<f32>> {
        let model = match &mut self.text {
            Some(model) => model,
            slot @ None => slot.insert(load_text_model()?),
        };
        let vectors = model.embed([text], None).with_context(|| {
            format!("テキストの特徴量を生成できません: {}", SUMMARY.model_id)
        })?;
        checked_vector(vectors, &SUMMARY)
    }

    ///
    /// 読み込み済み JPEG を検索時と同じ前処理で埋め込む。
    /// # 引数
    /// * `jpeg` - 抽出処理と共有する JPEG バイト列。
    /// # 戻り値
    /// 画像の特徴量、または JPEG・モデル・推論のエラー。
    ///
    pub fn image_vector(&mut self, jpeg: &[u8]) -> Result<Vec<f32>> {
        ensure!(
            jpeg.starts_with(b"\xff\xd8\xff"),
            "入力画像が JPEG ではありません"
        );
        let model = match &mut self.image {
            Some(model) => model,
            slot @ None => slot.insert(load_image_model()?),
        };
        let vectors = model.embed_bytes(&[jpeg], None)
            .context("JPEG の特徴量を生成できません")?;
        checked_vector(vectors, &IMAGE)
    }
}

///
/// multilingual-e5-small でテキストを埋め込む。
/// # 概要
/// 指定リビジョンの ONNX とトークナイザーを読み、平均プーリングを使う。
/// # 引数
/// * `text` - 用途に応じて `query: ` または `passage: ` を付けた文。
/// # 戻り値
/// テキストの特徴量、またはモデル・推論のエラー。
///
pub fn text_vector(text: &str) -> Result<Vec<f32>> {
    Session::default().text_vector(text)
}

///
/// 同じ固定リビジョンの ONNX とトークナイザーから E5 を初期化する。
/// # 概要
/// 検索と登録で同じ平均プーリングと CPU 構成を使う。
/// # 戻り値
/// 読み込み済みモデル、またはキャッシュ・初期化のエラー。
///
fn load_text_model() -> Result<TextEmbedding> {
    /*
     * 同じスナップショットのモデルとトークナイザーを読み込む。
     */
    let root = snapshot(&SUMMARY)?;
    let tokenizer = TokenizerFiles {
        tokenizer_file: read_model_file(&SUMMARY, &root, "tokenizer.json")?,
        config_file: read_model_file(&SUMMARY, &root, "config.json")?,
        special_tokens_map_file: read_model_file(
            &SUMMARY,
            &root,
            "special_tokens_map.json",
        )?,
        tokenizer_config_file: read_model_file(
            &SUMMARY,
            &root,
            "tokenizer_config.json",
        )?,
    };
    let model = UserDefinedEmbeddingModel::new(
        read_model_file(&SUMMARY, &root, "onnx/model.onnx")?,
        tokenizer,
    )
    .with_pooling(Pooling::Mean);
    let options = InitOptionsUserDefined::new()
        .with_intra_threads(2)
        .with_auto_device(AutoDevicePolicy::PreferCPU);

    /*
     * 検証済みの CPU 構成でモデルを初期化する。
     */
    TextEmbedding::try_new_from_user_defined(model, options).with_context(|| {
        format!("モデルを初期化できません: {}", SUMMARY.model_id)
    })
}

///
/// 指定した JPEG を CLIP で埋め込む。
/// # 概要
/// JPEG を読み、固定リビジョンの前処理と ONNX で特徴量を生成する。
/// # 引数
/// * `path` - 入力 JPEG のパス。
/// # 戻り値
/// 画像の特徴量、または JPEG・モデル・推論のエラー。
///
pub fn image_vector(path: &Path) -> Result<Vec<f32>> {
    let bytes = fs::read(path).with_context(|| {
        format!("照会 JPEG を読み込めません: {}", path.display())
    })?;
    Session::default().image_vector(&bytes).with_context(|| {
        format!("照会 JPEG を埋め込めません: {}", path.display())
    })
}

///
/// 固定リビジョンの CLIP モデルと前処理を読み込む。
/// # 概要
/// 読み込み元と CPU 構成を登録と検索で共用する。
/// # 戻り値
/// 読み込み済みモデル、またはキャッシュ・初期化のエラー。
///
fn load_image_model() -> Result<ImageEmbedding> {

    /*
     * モデルと前処理を同じスナップショットから読み込む。
     */
    let root = snapshot(&IMAGE)?;
    let model = UserDefinedImageEmbeddingModel::new(
        read_model_file(&IMAGE, &root, "model.onnx")?,
        read_model_file(&IMAGE, &root, "preprocessor_config.json")?,
    );
    let options = ImageInitOptionsUserDefined::new()
        .with_intra_threads(2)
        .with_auto_device(AutoDevicePolicy::PreferCPU);
    ImageEmbedding::try_new_from_user_defined(model, options).with_context(|| {
        format!("モデルを初期化できません: {}", IMAGE.model_id)
    })
}

///
/// モデルの固定リビジョンに対応するキャッシュを解決する。
/// # 引数
/// * `profile` - 読み込むモデル情報。
/// # 戻り値
/// 既存スナップショットのディレクトリ、または配置の診断。
///
fn snapshot(profile: &Profile) -> Result<PathBuf> {
    let cache = env::var_os("HF_HUB_CACHE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HF_HOME")
                .filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(value).join("hub"))
        })
        .or_else(|| {
            BaseDirs::new().map(|dirs| dirs.cache_dir().join("huggingface/hub"))
        })
        .with_context(|| {
            format!(
                "モデル {} @ {} の配置先を HF_HUB_CACHE で指定してください",
                profile.model_id, profile.revision,
            )
        })?;
    let path = cache
        .join(format!("models--{}", profile.model_id.replace('/', "--")))
        .join("snapshots")
        .join(profile.revision);
    ensure!(
        path.is_dir(),
        "モデル {} @ {} をキャッシュに事前配置してください: {}",
        profile.model_id,
        profile.revision,
        path.display(),
    );
    Ok(path)
}

///
/// スナップショットからモデルの構成ファイルを読む。
/// # 引数
/// * `profile` - 読み込むモデル情報。
/// * `root` - スナップショットのディレクトリ。
/// * `name` - 読み込むファイルの相対パス。
/// # 戻り値
/// ファイルの内容、または事前配置するモデル・ファイルの診断。
///
fn read_model_file(
    profile: &Profile,
    root: &Path,
    name: &str,
) -> Result<Vec<u8>> {
    let path = root.join(name);
    fs::read(&path).with_context(|| {
        format!(
            "モデル {} @ {} のファイルを読み込めません: {}",
            profile.model_id,
            profile.revision,
            path.display(),
        )
    })
}

///
/// 推論が返した単一の特徴量を検査する。
/// # 引数
/// * `vectors` - 推論結果。
/// * `profile` - 検索に使うモデル情報。
/// # 戻り値
/// 有限でゼロ以外の単一ベクトル、または不正な出力の診断。
///
fn checked_vector(
    mut vectors: Vec<Vec<f32>>,
    profile: &Profile,
) -> Result<Vec<f32>> {
    ensure!(
        vectors.len() == 1,
        "モデルの出力件数が不正です: {}",
        profile.model_id
    );
    let vector = vectors.pop().context("モデルが特徴量を返しませんでした")?;
    ensure!(
        vector.len() == profile.dimension
            && vector.iter().all(|value| value.is_finite())
            && vector.iter().any(|&value| value != 0.0),
        "モデルが無効な特徴量を返しました: {}（期待次元 {}）",
        profile.model_id,
        profile.dimension,
    );
    Ok(vector)
}
