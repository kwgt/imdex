/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! スキャン・監視で使う管理ルートまたは部分範囲の観測を扱う。
//!

use std::collections::{BTreeMap, btree_map::Entry as MapEntry};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};

use crate::db::PathFormat;
use crate::photo::{self, Entry, Observation};

#[cfg(test)]
mod tests;

///
/// 完了した範囲で観測した候補と、再照合に必要な情報。
///
#[derive(Default)]
pub struct Survey {
    ///
    /// 現存する JPEG の相対パス BLOB と観測値。
    ///
    pub files: BTreeMap<Vec<u8>, Observation>,
    ///
    /// ファイルとディレクトリの相対パスごとの実体識別情報。
    ///
    pub identities: BTreeMap<PathBuf, (u64, u64)>,
    ///
    /// 再確認するディレクトリの情報。
    ///
    directories: Vec<(PathBuf, DirectoryStamp)>,
}

///
/// ディレクトリを観測した時点の状態。
///
#[derive(PartialEq, Eq)]
struct DirectoryStamp {
    ///
    /// 更新時刻。
    ///
    modified: SystemTime,
    ///
    /// デバイス番号と inode。
    ///
    identity: Option<(u64, u64)>,
}

///
/// 管理ルートまたは部分範囲で JPEG を観測する。
/// # 概要
/// ディレクトリの場合は共有の候補・除外規則に従って配下を列挙する。
/// # 引数
/// * `root` - 確定した管理ルート。
/// * `format` - カタログのパス形式。
/// * `scope` - 観測する相対パス。空は全ルート。
/// # 戻り値
/// 完了した範囲の観測値。観測失敗時はエラー。
///
pub fn observe(
    root: &Path,
    format: PathFormat,
    scope: &Path,
) -> Result<Survey> {
    let mut survey = Survey::default();
    let Some(metadata) = photo::metadata_at(root, scope)? else {
        return Ok(survey);
    };
    let mut pending = Vec::new();
    let mut portable_names = BTreeMap::new();
    survey.entry(
        scope.to_owned(),
        &metadata,
        format,
        &mut pending,
        &mut portable_names,
    )?;

    /*
     * 対象ディレクトリを列挙し、候補と再確認に使う情報を集める。
     */
    while let Some(relative) = pending.pop() {
        let path = root.join(&relative);
        let stamp = DirectoryStamp::read(root, &relative)?;
        if let Some(identity) = stamp.identity {
            survey.identities.insert(relative.clone(), identity);
        }
        let entries = fs::read_dir(&path).with_context(|| {
            format!("ディレクトリを走査できません: {}", path.display())
        })?;
        for entry in entries {
            let entry = entry.with_context(|| {
                format!("ディレクトリを列挙できません: {}", path.display())
            })?;
            let relative = relative.join(entry.file_name());
            let path = root.join(&relative);
            let info = fs::symlink_metadata(&path).with_context(|| {
                format!("ファイル情報を取得できません: {}", path.display())
            })?;
            survey.entry(
                relative,
                &info,
                format,
                &mut pending,
                &mut portable_names,
            )?;
        }
        survey.directories.push((relative, stamp));
    }
    Ok(survey)
}

impl Survey {
    ///
    /// 確定前に候補・欠落候補とディレクトリを再確認する。
    /// # 概要
    /// 呼び出し元が選んだ、確認が完了した範囲の既存パスだけを欠落候補として扱う。
    /// # 引数
    /// * `root` - 管理ルート。
    /// * `format` - カタログのパス形式。
    /// * `previous` - 対象範囲の既存相対パス BLOB。
    /// # 戻り値
    /// 観測後の状態が一致する場合に Ok。
    ///
    pub fn confirm<'a>(
        &self,
        root: &Path,
        format: PathFormat,
        previous: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<()> {
        /*
         * ファイルの現存と欠落をリンク非追跡で照合する。
         */
        let current = self.files.iter().map(|(p, v)| (p.as_slice(), Some(*v)));
        let missing = previous
            .into_iter()
            .filter(|path| !self.files.contains_key(*path));
        for (path, expected) in current.chain(missing.map(|path| (path, None)))
        {
            confirm_file(root, format, path, expected)?;
            let relative = format.decode(path)?;
            if let Some(&identity) = self.identities.get(&relative) {
                ensure!(
                    photo::metadata_at(root, &relative)?
                        .and_then(|info| photo::identity(&info))
                        == Some(identity),
                    "走査中にファイルが置き換わりました: {}",
                    relative.display(),
                );
            }
        }

        /*
         * 列挙したディレクトリも同じ状態か確認する。
         */
        for (relative, stamp) in &self.directories {
            ensure!(
                DirectoryStamp::read(root, relative)? == *stamp,
                "走査中にディレクトリが変わりました。再実行してください: {}",
                root.join(relative).display(),
            );
        }
        Ok(())
    }

    ///
    /// 一つの候補を記録するか、配下の探索へ回す。
    /// # 引数
    /// * `relative` - 管理ルートからの相対パス。
    /// * `info` - リンク非追跡で取得したファイル情報。
    /// * `format` - カタログのパス形式。
    /// * `pending` - 列挙を待つディレクトリ。
    /// * `portable_names` - 可搬形式での名前衝突検査に使う既出名。
    /// # 戻り値
    /// 候補を処理できれば Ok。
    ///
    fn entry(
        &mut self,
        relative: PathBuf,
        info: &Metadata,
        format: PathFormat,
        pending: &mut Vec<PathBuf>,
        portable_names: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        match photo::classify(&relative, info.file_type()) {
            Entry::Directory => pending.push(relative),
            Entry::Jpeg => {
                let key = format.encode(&relative).with_context(|| {
                    format!("相対パスを記録できません: {}", relative.display())
                })?;
                if format == PathFormat::Portable {
                    check_portable_names(&key, portable_names)?;
                }
                let value = Observation::read(info).with_context(|| {
                    format!("ファイルを観測できません: {}", relative.display())
                })?;
                ensure!(
                    self.files.insert(key, value).is_none(),
                    "走査中に同じ相対パスを検出しました: {}",
                    relative.display()
                );
                if let Some(identity) = photo::identity(info) {
                    self.identities.insert(relative, identity);
                }
            }
            Entry::Excluded => {}
        }
        Ok(())
    }
}

///
/// 可搬形式で大小文字を区別できない別名がないか確認する。
/// # 引数
/// * `keys` - 同時に現存する相対パス BLOB。
/// # 戻り値
/// ファイル・親ディレクトリのいずれにも衝突がなければ Ok。
///
pub(crate) fn validate_portable(
    keys: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> Result<()> {
    let mut names = BTreeMap::new();
    for key in keys {
        check_portable_names(key.as_ref(), &mut names)?;
    }
    Ok(())
}

///
/// 1件のパスとその祖先を、大小文字を揃えて照合する。
/// # 引数
/// * `key` - 可搬形式の相対パス。
/// * `names` - 既出名。
/// # 戻り値
/// 同じ名前で衝突する別パスがなければ Ok。
///
fn check_portable_names(
    key: &[u8],
    names: &mut BTreeMap<String, String>,
) -> Result<()> {
    let path = std::str::from_utf8(key)?;
    let ends = path.match_indices('/').map(|(end, _)| end);
    for end in ends.chain(std::iter::once(path.len())) {
        let prefix = &path[..end];
        match names.entry(prefix.to_uppercase()) {
            MapEntry::Vacant(entry) => {
                entry.insert(prefix.to_owned());
            }
            MapEntry::Occupied(entry) => ensure!(
                entry.get() == prefix,
                "可搬形式で相対パスが衝突します: {} と {prefix}",
                entry.get(),
            ),
        }
    }
    Ok(())
}

///
/// 1件の相対パスを走査後に再確認する。
/// # 引数
/// * `root` - 管理ルート。
/// * `format` - カタログのパス形式。
/// * `path` - 確認対象の相対パス BLOB。
/// * `expected` - 走査時の観測値。欠落の場合は None。
/// # 戻り値
/// 現在のファイル状態が観測と一致する場合に Ok。
///
fn confirm_file(
    root: &Path,
    format: PathFormat,
    path: &[u8],
    expected: Option<Observation>,
) -> Result<()> {
    let relative = format
        .decode(path)
        .context("DB の相対パスを確認できません")?;
    ensure!(
        photo::observe_at(root, &relative)? == expected,
        "走査中にファイル状態が変わりました。再実行してください: {}",
        relative.display(),
    );
    Ok(())
}

impl DirectoryStamp {
    ///
    /// ディレクトリが継続して同じ実体か確認するための情報を読む。
    /// # 引数
    /// * `root` - 管理ルート。
    /// * `relative` - ディレクトリの相対パス。
    /// # 戻り値
    /// 更新・置き換えの比較に使う状態。
    ///
    fn read(root: &Path, relative: &Path) -> Result<Self> {
        let info = photo::metadata_at(root, relative)?
            .filter(Metadata::is_dir)
            .with_context(|| {
                format!(
                    "ディレクトリを確認できません: {}",
                    root.join(relative).display()
                )
            })?;
        Ok(Self {
            modified: info.modified()?,
            identity: photo::identity(&info),
        })
    }
}
