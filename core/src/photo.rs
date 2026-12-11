/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! スキャンと監視で共通に使う画像候補と観測値を扱う。
//!

use std::fs::{self, FileType, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, ensure};

///
/// 管理ルートから見た探索対象の種類。
///
#[derive(PartialEq, Eq)]
pub enum Entry {
    ///
    /// 走査を継続するディレクトリ。
    ///
    Directory,
    ///
    /// 状態を記録する JPEG 候補。
    ///
    Jpeg,
    ///
    /// 走査と登録の対象外。
    ///
    Excluded,
}

///
/// ファイルの状態管理に使う観測値。
///
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    ///
    /// ファイルのサイズ（バイト）。
    ///
    pub size: i64,
    ///
    /// UNIX エポックを基準とする更新時刻の秒部分。
    ///
    pub modified_sec: i64,
    ///
    /// 秒未満のナノ秒部分（0 以上 10 億未満）。
    ///
    pub modified_nsec: i64,
}

///
/// パスとリンク非追跡で得た種別から探索対象を判定する。
/// # 引数
/// * `relative` - 管理ルートからの相対パス。
/// * `kind` - リンクをたどらずに得たファイル種別。
/// # 戻り値
/// ディレクトリ、JPEG 候補、または対象外。
///
pub fn classify(relative: &Path, kind: FileType) -> Entry {
    if excluded(relative) {
        return Entry::Excluded;
    }
    if kind.is_dir() {
        return Entry::Directory;
    }
    if kind.is_file()
        && relative.extension().is_some_and(|extension| {
            let bytes = extension.as_encoded_bytes();
            bytes.eq_ignore_ascii_case(b"jpg")
                || bytes.eq_ignore_ascii_case(b"jpeg")
        })
    {
        return Entry::Jpeg;
    }
    Entry::Excluded
}

///
/// ルート直下の作業領域と AppleDouble のパスを判定する。
/// # 引数
/// * `relative` - 管理ルートからの相対パス。
/// # 戻り値
/// 除外するパスなら真。
///
pub fn excluded(relative: &Path) -> bool {
    for (index, component) in relative.components().enumerate() {
        let Component::Normal(name) = component else {
            return true;
        };
        let name = name.as_encoded_bytes();
        if name.starts_with(b"._")
            || name == b".AppleDouble"
            || (index == 0 && name == b".imdex")
        {
            return true;
        }
    }
    false
}

impl Observation {
    ///
    /// ファイルのメタデータから、サイズと更新時刻を取り出す。
    /// # 引数
    /// * `metadata` - リンクをたどらず取得したファイルのメタデータ。
    /// # 戻り値
    /// DB に記録できる観測値。
    ///
    pub fn read(metadata: &Metadata) -> Result<Self> {
        ensure!(metadata.is_file(), "通常ファイルの情報が必要です");
        let size = i64::try_from(metadata.len())
            .context("ファイルサイズが DB に記録できる範囲を超えています")?;
        let modified =
            metadata.modified().context("更新時刻を取得できません")?;
        let nanos = match modified.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos() as i128,
            Err(err) => -(err.duration().as_nanos() as i128),
        };
        let modified_sec = i64::try_from(nanos.div_euclid(1_000_000_000))
            .context("更新時刻が DB に記録できる範囲を超えています")?;
        let modified_nsec = nanos.rem_euclid(1_000_000_000) as i64;
        Ok(Self {
            size,
            modified_sec,
            modified_nsec,
        })
    }
}

///
/// ルート内の現在の JPEG 候補を再観測する。
/// # 概要
/// 各階層をリンク非追跡で確認し、欠落と観測エラーを区別する。
/// # 引数
/// * `root` - 管理ルート。
/// * `relative` - 確認する相対パス。
/// # 戻り値
/// 現存する JPEG 候補の観測値、対象外・欠落時は None。
///
pub fn observe_at(root: &Path, relative: &Path) -> Result<Option<Observation>> {
    let Some(info) = metadata_at(root, relative)? else {
        return Ok(None);
    };
    if classify(relative, info.file_type()) == Entry::Jpeg {
        return Observation::read(&info).map(Some).with_context(|| {
            format!(
                "ファイルを観測できません: {}",
                root.join(relative).display()
            )
        });
    }
    Ok(None)
}

///
/// 管理ルートの相対パスをリンク非追跡で確認する。
/// # 引数
/// * `root` - 管理ルート。
/// * `relative` - 確認する相対パス。空はルートを表す。
/// # 戻り値
/// ファイル情報。欠落または対象外の経路なら None。
///
pub fn metadata_at(root: &Path, relative: &Path) -> Result<Option<Metadata>> {
    if excluded(relative) {
        return Ok(None);
    }
    if relative.as_os_str().is_empty() {
        return fs::symlink_metadata(root).map(Some).with_context(|| {
            format!("管理ルートを確認できません: {}", root.display())
        });
    }
    let mut full_path = root.to_path_buf();
    let mut components = relative.components().peekable();
    /*
     * 親と最終要素を順に確認し、リンクを持つ経路を除外する。
     */
    while let Some(part) = components.next() {
        full_path.push(part.as_os_str());
        let info = match fs::symlink_metadata(&full_path) {
            Ok(info) => info,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::NotFound | ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "ファイルを再確認できません: {}",
                        full_path.display()
                    )
                });
            }
        };
        if components.peek().is_some() {
            if !info.is_dir() {
                return Ok(None);
            }
            continue;
        }
        return Ok(Some(info));
    }
    Ok(None)
}

///
/// 同一実体を確認するために Linux 等のファイル識別情報を返す。
/// # 引数
/// * `metadata` - ファイルまたはディレクトリの観測値。
/// # 戻り値
/// デバイス番号と inode。利用できない環境では None。
///
pub fn identity(metadata: &Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        None
    }
}
