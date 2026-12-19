/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 登録と検索で共有する Embedding モデル情報。
//!

use std::borrow::Cow;

///
/// 索引と照会ベクトルが共有するモデル情報。
///
#[derive(Clone, Debug)]
pub struct Profile {
    ///
    /// モデルのリポジトリ ID。
    ///
    pub model_id: &'static str,
    ///
    /// モデルと前処理を読み込む固定リビジョン。
    ///
    pub revision: Cow<'static, str>,
    ///
    /// モデルの出力次元。
    ///
    pub dimension: usize,
    ///
    /// 索引の距離尺度。
    ///
    pub metric: &'static str,
}

/// 要約用 multilingual-e5-small のプロファイル。
pub const SUMMARY: Profile = Profile {
    model_id: "intfloat/multilingual-e5-small",
    revision: Cow::Borrowed("614241f622f53c4eeff9890bdc4f31cfecc418b3"),
    dimension: 384,
    metric: "cosine",
};

/// JPEG 用 CLIP のプロファイル。
pub const IMAGE: Profile = Profile {
    model_id: "Qdrant/clip-ViT-B-32-vision",
    revision: Cow::Borrowed("e0c24ed0fa57fa3e4f97f30de74c51d944036ace"),
    dimension: 512,
    metric: "cosine",
};
