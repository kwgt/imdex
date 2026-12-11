/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 初期化時に共通設定ファイルを安全に公開する。
//!

use std::fs::{self, Metadata};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use tempfile::NamedTempFile;
use toml::{Table, Value};

use imdex_core::{db, logging};

///
/// 管理ルート設定の出力先と内容。
///
pub(super) struct Target {
    ///
    /// 確認済みの設定ファイルのパス。
    ///
    path: PathBuf,
    ///
    /// 管理ルートを記録する TOML。
    ///
    contents: String,
}

///
/// 共通設定を公開した結果。
///
pub(super) enum Publication {
    ///
    /// 初めてファイルを公開した。
    ///
    Created,
    ///
    /// 既存のファイルを置き換えた。
    ///
    Replaced,
}

///
/// 作業領域の作成前に共通設定ファイルの出力先を確認する。
/// # 引数
/// * `path` - 共通設定の作成先。
/// * `root` - 管理ルートの絶対パス。
/// * `overwrite` - 既存設定を置き換えてよいか。
/// # 戻り値
/// 検証済みの作成先と書き込む設定。
///
pub(super) fn prepare(
    path: &Path,
    root: &Path,
    overwrite: bool,
) -> Result<Target> {
    let name = path
        .file_name()
        .context("共通設定はファイル名を指定してください")?;
    let parent = path
        .parent()
        .context("共通設定の親ディレクトリを取得できません")?;
    let path = resolve_path(parent, 0)?.join(name);
    verify_target(&path, root, overwrite).with_context(|| {
        format!("共通設定の作成先が無効です: {}", path.display())
    })?;
    let root = root
        .to_str()
        .context("管理ルートを UTF-8 の設定値として保存できません")?;
    let catalog =
        Table::from_iter([("root".into(), Value::String(root.into()))]);
    let document =
        Table::from_iter([("catalog".into(), Value::Table(catalog))]);
    let contents = toml::to_string(&document)
        .context("共通設定を TOML に変換できません")?;
    Ok(Target { path, contents })
}

impl Target {
    ///
    /// 設定の公開先を返す。
    /// # 戻り値
    /// 検証済みの設定ファイル名。
    ///
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    ///
    /// 完成済みの共通設定を公開する。
    /// # 概要
    /// 同じディレクトリで一時ファイルを完成させてから名前を移す。
    /// # 引数
    /// * `root` - 管理ルート。
    /// * `overwrite` - 既存設定を置き換えてよいか。
    /// # 戻り値
    /// 設定の新規作成または全体置換。
    ///
    pub(super) fn publish(
        self,
        root: &Path,
        overwrite: bool,
    ) -> Result<Publication> {
        let path = self.path;
        let publish = || -> Result<Publication> {
            /*
             * 親ディレクトリを作り、設定の内容を書き終える。
             */
            let parent = path
                .parent()
                .context("共通設定の親ディレクトリがありません")?;
            fs::create_dir_all(parent)
                .context("共通設定の親ディレクトリを作成できません")?;
            let mut stage = NamedTempFile::new_in(parent)?;
            stage.write_all(self.contents.as_bytes())?;
            stage.as_file().sync_all()?;

            /*
             * 作成先を再確認して、明示された方式で公開する。
             */
            verify_target(&path, root, overwrite)?;
            match stage.persist_noclobber(&path) {
                Ok(_) => Ok(Publication::Created),
                Err(err)
                    if overwrite
                        && err.error.kind() == ErrorKind::AlreadyExists =>
                {
                    err.file.persist(&path)?;
                    Ok(Publication::Replaced)
                }
                Err(err) => Err(err.error.into()),
            }
        };
        publish().with_context(|| {
            format!("共通設定を公開できません: {}", path.display())
        })
    }
}

///
/// 既存の設定と予約ファイルとの衝突を確認する。
/// # 概要
/// 最終要素のリンクも事前に検査し、置き換えはその名前に対して行う。
/// # 引数
/// * `path` - 設定の公開先。
/// * `root` - 管理ルート。
/// * `overwrite` - 既存の共通設定を置き換えるか。
/// # 戻り値
/// 作成先が使用可能な場合に Ok。
///
fn verify_target(path: &Path, root: &Path, overwrite: bool) -> Result<()> {
    /*
     * ローカル設定と、DB が使う各パスの別名も検査する。
     */
    let resolved = resolve_path(path, 0)?;
    let log_dir = resolve_path(&logging::directory(root), 0)?;
    for candidate in [path, resolved.as_path()] {
        let managed_log = candidate
            .parent()
            .is_some_and(|parent| same_path(parent, &log_dir))
            && logging::is_managed_name(candidate);
        ensure!(
            !same_path(candidate, &log_dir) && !managed_log,
            "共通設定の作成先がログの管理領域と重なります: {}",
            candidate.display()
        );
    }
    let db = db::database_path(root);
    let work = db.parent().context("DB の作業領域を取得できません")?;
    ensure!(
        !same_path(&resolved, &resolve_path(work, 0)?),
        "共通設定の作成先が DB の作業領域と重なります"
    );
    let physical_db = resolve_path(&db, 0)?;
    let mut reserved = vec![work.join("config.toml")];
    for path in [db, physical_db] {
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            reserved.push(PathBuf::from(sidecar));
        }
        reserved.push(path);
    }
    for reserved in reserved {
        let reserved_resolved = resolve_path(&reserved, 0)?;
        ensure!(
            !same_path(&resolved, &reserved_resolved)
                && !same_existing_file(&resolved, &reserved_resolved)?,
            "共通設定の作成先が DB またはローカル設定と重なります: {}",
            reserved.display(),
        );
    }

    /*
     * 共通設定として置き換え可能なファイルを確認する。
     */
    if let Some(existing) = metadata(path, false)? {
        ensure!(
            overwrite,
            "共通設定が既にあります。置き換える場合は --overwrite を指定してください"
        );
        ensure!(
            existing.is_file() || existing.is_symlink(),
            "共通設定の作成先に通常ファイルまたはリンク以外の項目があります"
        );
    }
    Ok(())
}

///
/// パスの異なる既存の通常ファイルを同一性で照合する。
/// # 引数
/// * `left` - 一方のパス。
/// * `right` - もう一方のパス。
/// # 戻り値
/// 同じ実体の通常ファイルなら真。
///
fn same_existing_file(left: &Path, right: &Path) -> Result<bool> {
    let (Some(left_info), Some(right_info)) =
        (metadata(left, true)?, metadata(right, true)?)
    else {
        return Ok(false);
    };
    if !(left_info.is_file() && right_info.is_file()) {
        return Ok(false);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((left_info.dev(), left_info.ino())
            == (right_info.dev(), right_info.ino()))
    }

    #[cfg(not(unix))]
    {
        Ok(same_file::is_same_file(left, right)?)
    }
}

///
/// 存在しない末尾要素も含めて、既存のリンクを解決する。
/// # 概要
/// 先に親の別名を解決することで、新規作成予定の予約名も照合できる。
/// # 引数
/// * `path` - 比較に使う絶対パス。
/// * `redirects` - 未解決リンクをたどった回数。
/// # 戻り値
/// 存在する要素を解決したパス。
///
fn resolve_path(path: &Path, redirects: u8) -> Result<PathBuf> {
    ensure!(
        redirects < 40,
        "設定パスのリンクを解決できません: {}",
        path.display()
    );
    match fs::canonicalize(path) {
        Ok(path) => return Ok(path),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| {
                format!("パスを解決できません: {}", path.display())
            });
        }
    }

    /*
     * 末尾がまだ存在しなければ、親を解決してから相対要素を適用する。
     */
    let parent = path.parent().context("パスの親を解決できません")?;
    let part = path
        .components()
        .next_back()
        .context("パスの末尾がありません")?;
    let mut base = resolve_path(parent, redirects)?;
    match part {
        Component::ParentDir => {
            base.pop();
            return Ok(base);
        }
        Component::Normal(name) => base.push(name),
        _ => bail!("ファイルパスを解決できません: {}", path.display()),
    }
    if metadata(&base, false)?.is_some_and(|info| info.is_symlink()) {
        let link = fs::read_link(&base)?;
        return resolve_path(&base.with_file_name(link), redirects + 1);
    }
    Ok(base)
}

///
/// パスの存在を確認し、欠損と他の I/O エラーを区別する。
/// # 引数
/// * `path` - 確認するパス。
/// * `follow` - 最終要素のリンクをたどるか。
/// # 戻り値
/// メタデータ、欠損の場合は None。
///
fn metadata(path: &Path, follow: bool) -> Result<Option<Metadata>> {
    let result = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    match result {
        Ok(info) => Ok(Some(info)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| {
            format!("パスを確認できません: {}", path.display())
        }),
    }
}

///
/// 解決済みのパスを比較する。
/// # 引数
/// * `left` - 比較するパス。
/// * `right` - 比較するパス。
/// # 戻り値
/// 同じパスの場合に真。
///
fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    return left
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy());

    #[cfg(not(windows))]
    return left == right;
}
