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
/// 管理ルート内のボリュームとファイルの識別情報。
///
pub type FileIdentity = (u64, u128);

///
/// リンクや Windows の再解析ポイントを除外できるか調べる。
/// # 引数
/// * `metadata` - リンクをたどらず取得した情報。
/// # 戻り値
/// 通常のファイルまたはディレクトリとして扱えるか。
///
pub fn traversable(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.file_type().is_symlink()
    }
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
            || (index == 0 && (name == b".imdex"
                || cfg!(windows) && name.eq_ignore_ascii_case(b".imdex")))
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
        if !traversable(&info) {
            return Ok(None);
        }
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

///
/// 監視で照合できる実体識別情報をパスから取得する。
/// # 引数
/// * `path` - リンクを除いた候補のパス。
/// * `metadata` - 直前に観測したメタデータ。
/// # 戻り値
/// 同一性を確認できる識別情報。取得できない場合は None。
///
#[cfg(not(windows))]
pub fn identity_at(_path: &Path, metadata: &Metadata) -> Option<FileIdentity> {
    identity(metadata).map(|(device, inode)| (device, u128::from(inode)))
}

///
/// Windows のボリュームと128ビットのファイル識別子を取得する。
/// # 引数
/// * `path` - リンクを除いた候補のパス。
/// * `metadata` - 直前に観測したメタデータ。
/// # 戻り値
/// 直前の観測と整合した識別情報。取得できない場合は None。
///
#[cfg(windows)]
pub fn identity_at(path: &Path, metadata: &Metadata) -> Option<FileIdentity> {
    windows_identity_at(path, Some(metadata))
}

///
/// 管理ルートを可変属性に依存せず識別する。
/// # 引数
/// * `path` - 管理ルートのパス。
/// * `metadata` - 直前のルートの観測値。
/// # 戻り値
/// 管理ルートの識別情報。取得できない場合は None。
///
pub fn directory_identity_at(path: &Path, metadata: &Metadata) -> Option<FileIdentity> {
    if !metadata.is_dir() || !traversable(metadata) {
        return None;
    }
    #[cfg(windows)]
    return windows_identity_at(path, None);
    #[cfg(not(windows))]
    identity_at(path, metadata)
}

#[cfg(windows)]
fn windows_identity_at(path: &Path, expected: Option<&Metadata>) -> Option<FileIdentity> {
    use std::fs::OpenOptions;
    use std::mem::{MaybeUninit, size_of};
    use std::os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandleEx,
    };

    /* 属性だけを読み取り、通常の更新・改名・削除を妨げない。 */
    let file = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !traversable(&opened) {
        return None;
    }
    match expected {
        Some(metadata) if opened.file_attributes() != metadata.file_attributes()
            || opened.creation_time() != metadata.creation_time()
            || opened.last_write_time() != metadata.last_write_time()
            || opened.file_size() != metadata.file_size() => return None,
        None if !opened.is_dir() => return None,
        _ => {}
    }

    /* 開いたハンドルを用いて、識別情報を最後まで同じ実体から得る。 */
    let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: ハンドルは file が保持し、出力領域の型と長さは FileIdInfo に一致する。
    let result = unsafe { GetFileInformationByHandleEx(
        file.as_raw_handle(), FileIdInfo, info.as_mut_ptr().cast(),
        size_of::<FILE_ID_INFO>() as u32,
    ) };
    if result == 0 {
        return None;
    }
    // SAFETY: 成功時に API が構造体を初期化した。
    let info = unsafe { info.assume_init() };
    Some((info.VolumeSerialNumber, u128::from_ne_bytes(info.FileId.Identifier)))
}

///
/// Windows で、相対パスの各要素が実際の名前の綴りと一致するか確認する。
/// # 引数
/// * `root` - 管理ルート。
/// * `relative` - 確認対象。
/// # 戻り値
/// 実際の名前と一致すれば真。
///
#[cfg(windows)]
pub fn exact_path_exists(root: &Path, relative: &Path) -> Result<bool> {
    let mut parent = root.to_owned();
    for part in relative.components() {
        /* ディレクトリ列挙から綴りを得て、旧名の別名解決を避ける。 */
        let entries = match fs::read_dir(&parent) {
            Ok(entries) => entries,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(false);
            }
            Err(err) => return Err(err.into()),
        };
        let mut exists = false;
        for entry in entries {
            if entry?.file_name() == part.as_os_str() {
                exists = true;
                break;
            }
        }
        if !exists {
            return Ok(false);
        }
        parent.push(part.as_os_str());
        if !traversable(&fs::symlink_metadata(&parent)?) {
            return Ok(false);
        }
    }
    Ok(true)
}
