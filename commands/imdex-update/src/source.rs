/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 現行ファイルの実体を確認し、抽出中の入力を保持する。
//!

use std::io::{ErrorKind, Read};
use std::path::Path;

use anyhow::{Context, Result};
use same_file::Handle;

use imdex_core::photo::{self, Entry, Observation};

use crate::catalog::Current;

#[cfg(test)]
mod tests;

///
/// 一つの開いたファイルから取得した JPEG と、そのファイルの実体。
///
pub(super) struct Source {
    ///
    /// 再確認まで実体を保持するファイルハンドル。
    ///
    handle: Handle,
    ///
    /// 読み込み前後に照合したサイズと更新時刻。
    ///
    observed: Observation,
    ///
    /// Exif、LLM、CLIP で共有する入力バイト列。
    ///
    pub(super) jpeg: Vec<u8>,
}

///
/// 索引切替まで読み取った実体を照合するための識別情報と観測値。
///
pub(super) struct Witness {
    ///
    /// カタログと照合したサイズと更新時刻。
    ///
    observed: Observation,
    ///
    /// 読取時に確認した Linux/Unix のデバイス番号と inode。
    ///
    #[cfg(unix)]
    identity: (u64, u64),
    ///
    /// ファイル識別子を比較するために保持する Windows 等のハンドル。
    ///
    #[cfg(not(unix))]
    handle: Handle,
}

impl Source {
    ///
    /// 現行の観測値に一致する JPEG 候補を一度読み込む。
    /// # 概要
    /// 読み込む前後で相対パスと開いた実体を確認する。
    /// # 引数
    /// * `root` - 正規化した管理ルート。
    /// * `current` - DB の現行パスと観測値。
    /// # 戻り値
    /// 入力の情報。消失・変化した場合は None、読取失敗時は Err。
    ///
    pub(super) fn read(root: &Path, current: &Current) -> Result<Option<Self>> {
        /*
         * パスと開いたファイルを照合し、同じハンドルから読み込む。
         */
        let Some(mut handle) = open_current(root, current)? else {
            return Ok(None);
        };
        let mut jpeg = Vec::new();
        handle.as_file_mut().read_to_end(&mut jpeg).with_context(|| {
            format!("JPEG を読み込めません: {:?}", current.path)
        })?;

        /*
         * 読み込み中に変更、置換や削除が発生した場合は破棄する。
         */
        let source = Self { handle, observed: current.observed, jpeg };
        if i64::try_from(source.jpeg.len())? != source.observed.size
            || !source.matches(root, current)?
        {
            return Ok(None);
        }
        Ok(Some(source))
    }

    ///
    /// 現行パスが、読み取ったときと同じファイルを指すか確認する。
    /// # 引数
    /// * `root` - 正規化した管理ルート。
    /// * `current` - 現行パスと DB が記録した観測値。
    /// # 戻り値
    /// 同一実体・同じ観測値なら真。観測エラーの場合は Err。
    ///
    pub(super) fn matches(
        &self,
        root: &Path,
        current: &Current,
    ) -> Result<bool> {
        if self.observed != current.observed {
            return Ok(false);
        }
        Ok(open_current(root, current)?.as_ref() == Some(&self.handle))
    }

    ///
    /// 読み込んだ画像を解放し、公開時の実体照合に必要な情報を残す。
    /// # 戻り値
    /// 読み取ったファイルの識別情報と観測値。
    ///
    pub(super) fn into_witness(self) -> Result<Witness> {
        Ok(Witness {
            observed: self.observed,
            #[cfg(unix)]
            identity: photo::identity(&self.handle.as_file().metadata()?)
                .context("ファイルの識別情報を取得できません")?,
            #[cfg(not(unix))]
            handle: self.handle,
        })
    }
}

impl Witness {
    ///
    /// 画像索引の切替前に、現行パスのファイルと実体を照合する。
    /// # 引数
    /// * `root` - 正規化した管理ルート。
    /// * `current` - 現在カタログにある相対パスと観測値。
    /// # 戻り値
    /// 実体と観測値の両方が一致する場合は真。
    ///
    pub(super) fn matches(
        &self,
        root: &Path,
        current: &Current,
    ) -> Result<bool> {
        if self.observed != current.observed {
            return Ok(false);
        }
        let Some(handle) = open_current(root, current)? else {
            return Ok(false);
        };
        #[cfg(unix)]
        return Ok(photo::identity(&handle.as_file().metadata()?)
            == Some(self.identity));
        #[cfg(not(unix))]
        Ok(handle == self.handle)
    }
}

///
/// リンクを除外して現行パスを開き、実体と観測を確認する。
/// # 概要
/// パスの観測に加えて、開いた通常ファイルの属性も確認する。
/// # 引数
/// * `root` - 正規化した管理ルート。
/// * `current` - DB のパスと観測値。
/// # 戻り値
/// 観測値が一致するハンドル。対象外・欠落・変化の場合は None。
///
fn open_current(root: &Path, current: &Current) -> Result<Option<Handle>> {
    /*
     * 管理ルートから各パス要素をリンク非追跡で確認して開く。
     */
    let relative = &current.path;
    let Some(before) = photo::metadata_at(root, relative)? else {
        return Ok(None);
    };
    if photo::classify(relative, before.file_type()) != Entry::Jpeg
        || Observation::read(&before)? != current.observed
    {
        return Ok(None);
    }
    let handle = match Handle::from_path(root.join(relative)) {
        Ok(value) => value,
        Err(err) if matches!(err.kind(), ErrorKind::NotFound
            | ErrorKind::NotADirectory) => return Ok(None),
        Err(err) => return Err(err).with_context(|| {
            format!("ファイルを開けません: {relative:?}")
        }),
    };

    /*
     * 開いた実体と、パスに現在見える実体の両方を確認する。
     */
    let opened = handle.as_file().metadata()?;
    let Some(after) = photo::metadata_at(root, relative)? else {
        return Ok(None);
    };
    if photo::classify(relative, opened.file_type()) != Entry::Jpeg
        || photo::classify(relative, after.file_type()) != Entry::Jpeg
        || photo::identity(&opened) != photo::identity(&before)
        || photo::identity(&opened) != photo::identity(&after)
        || Observation::read(&opened)? != current.observed
        || Observation::read(&after)? != current.observed
    {
        return Ok(None);
    }
    Ok(Some(handle))
}
