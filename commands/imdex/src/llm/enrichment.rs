/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 画像から物体リスト全体を取得する。
//!

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};

use super::{DetectedObject, PromptMode, VisionClient, parse_analysis, prompt};

///
/// 保存済みの物体リストに未取得の情報が含まれるかを調べる。
/// # 引数
/// * objects - カタログの物体リスト。
/// # 戻り値
/// リスト、個数、矩形のいずれかが未取得なら真。
///
pub(crate) fn needs_enrichment(objects: &Option<Vec<DetectedObject>>) -> bool {
    objects.as_deref().map_or(1, missing_fields) != 0
}

///
/// 取得済みの物体リスト内の未取得項目を数える。
/// # 引数
/// * objects - 取得済みの物体リスト。
/// # 戻り値
/// 未取得の個数と矩形の合計。
///
pub(crate) fn missing_fields(objects: &[DetectedObject]) -> usize {
    objects.iter().map(|item| {
        usize::from(item.count.is_none()) + usize::from(item.boxes.is_none())
    }).sum()
}

// 物体リスト全体を置き換える照会を、通常の画像解析から分けて定義する。
impl VisionClient {
    ///
    /// full の初回プロンプトで画像の物体リスト全体を取得する。
    /// # 引数
    /// * jpeg - 正規化した送信用 JPEG。
    /// # 戻り値
    /// 検証済みの物体リスト、または照会・応答のエラー。
    ///
    pub(crate) async fn enrich(&self, jpeg: &[u8]) -> Result<Vec<DetectedObject>> {
        let image = format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg));
        let content = self.complete(&image, &prompt(&self.language, PromptMode::Full))
            .await?;
        parse_analysis(&content, &self.language)?
            .objects.context("補間の応答に有効な物体リストがありません")
    }
}
