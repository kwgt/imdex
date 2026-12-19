/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 固定配置の DB とカタログのパス形式を扱う。
//!

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OpenFlags};

#[cfg(feature = "db-init")]
mod init;
#[cfg(feature = "sqlite-vec")]
mod vector;

#[cfg(feature = "db-init")]
pub use init::{Initialization, initialize};
#[cfg(feature = "sqlite-vec")]
pub use vector::register_vec;

const SCHEMA_VERSION: i64 = 2;
const PORTABLE_PATH_FORMAT: &str = "portable-utf8-v1";

///
/// カタログの相対パス形式。
///
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PathFormat {
    ///
    /// UTF-8 とスラッシュ区切りの可搬形式。
    ///
    Portable,
    ///
    /// Unix のパスのバイト列を保持する形式。
    ///
    #[cfg(unix)]
    UnixBytes,
}

///
/// 固定位置にある既存 DB を読取専用で開く。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// DB の接続、または存在・読取エラー。
///
pub fn open_read_only(root: &Path) -> Result<Connection> {
    open_existing(root, OpenFlags::SQLITE_OPEN_READ_ONLY, "読み取り専用")
}

///
/// 固定位置にある既存 DB を読み書き用に開く。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// DB の接続、または存在・接続エラー。
///
pub fn open_read_write(root: &Path) -> Result<Connection> {
    open_existing(root, OpenFlags::SQLITE_OPEN_READ_WRITE, "読み書き用")
}

///
/// 指定した方式で固定位置にある既存 DB を開く。
/// # 引数
/// * `root` - 管理ルート。
/// * `flags` - 既存 DB を開くフラグ。
/// * `mode` - 診断で表示する接続方式。
/// # 戻り値
/// DB の接続、または存在・接続エラー。
///
fn open_existing(
    root: &Path,
    flags: OpenFlags,
    mode: &str,
) -> Result<Connection> {
    let path = database_path(root);
    if let Err(err) = fs::metadata(&path) {
        if err.kind() == ErrorKind::NotFound {
            bail!(
                "DB がありません: {}。imdex init <TARGET-DIR> を実行してください",
                path.display()
            );
        }
        return Err(err).with_context(|| {
            format!("DB を確認できません: {}", path.display())
        });
    }
    let connection =
        Connection::open_with_flags(&path, flags).with_context(|| {
            format!("DB を{mode}で開けません: {}", path.display())
        })?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

impl PathFormat {
    ///
    /// 読取トランザクションからスキーマ版とパス形式を確認する。
    /// # 引数
    /// * `connection` - カタログを参照する読取トランザクション。
    /// # 戻り値
    /// 使用するパス形式、またはカタログの異常。
    ///
    pub fn read(connection: &Connection) -> Result<Self> {
        let (version, format): (i64, String) = connection
            .query_row(
                "SELECT schema_version, path_format FROM catalog WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .context("DB の catalog を読み込めません")?;
        ensure!(
            version == SCHEMA_VERSION,
            "DB のスキーマ版に対応していません: {version}"
        );
        match format.as_str() {
            PORTABLE_PATH_FORMAT => Ok(Self::Portable),
            #[cfg(unix)]
            "unix-bytes-v1" => Ok(Self::UnixBytes),
            _ => bail!("DB のパス形式に対応していません: {format}"),
        }
    }

    ///
    /// DB の BLOB を安全な相対パスに変換する。
    /// # 引数
    /// * `bytes` - DB に格納された相対パス。
    /// # 戻り値
    /// 管理ルートに結合できる相対パス。
    ///
    pub fn decode(self, bytes: &[u8]) -> Result<PathBuf> {
        ensure!(!bytes.contains(&0), "DB の相対パスに NUL が含まれます");
        let mut path = PathBuf::new();
        for part in bytes.split(|&byte| byte == b'/') {
            ensure!(
                !part.is_empty() && part != b"." && part != b"..",
                "DB の相対パスに不正な要素があります"
            );
            match self {
                Self::Portable => {
                    let part = std::str::from_utf8(part)
                        .context("可搬形式のパスが UTF-8 ではありません")?;
                    ensure!(
                        valid_portable_name(part),
                        "可搬形式のパスに不正な名前があります"
                    );
                    path.push(part);
                }
                #[cfg(unix)]
                Self::UnixBytes => path.push(std::ffi::OsStr::from_bytes(part)),
            }
        }
        Ok(path)
    }

    ///
    /// 検索に使う相対パスを DB の BLOB 形式に変換する。
    /// # 引数
    /// * `path` - 管理ルートを除いたパス。
    /// # 戻り値
    /// カタログ形式に合うバイト列。
    ///
    pub fn encode(self, path: &Path) -> Result<Vec<u8>> {
        let parts = path.components().map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => bail!("管理ルートからの相対パスが必要です"),
        });
        let mut bytes = Vec::new();
        for part in parts {
            if !bytes.is_empty() {
                bytes.push(b'/');
            }
            let part = part?;
            match self {
                Self::Portable => {
                    let name = part
                        .to_str()
                        .context("可搬形式のパスが UTF-8 ではありません")?;
                    ensure!(
                        valid_portable_name(name),
                        "可搬形式のパスに不正な名前があります"
                    );
                    bytes.extend_from_slice(name.as_bytes());
                }
                #[cfg(unix)]
                Self::UnixBytes => bytes.extend_from_slice(part.as_bytes()),
            }
        }
        Ok(bytes)
    }
}

///
/// 管理ルート内で DB のパスを導出する。
/// # 引数
/// * `root` - 管理ルート。
/// # 戻り値
/// SQLite ファイルの固定パス。
///
pub fn database_path(root: &Path) -> PathBuf {
    root.join(".imdex").join("database.sqlite3")
}

///
/// Windows と Unix の両方で使えるパス要素を検査する。
/// # 引数
/// * `name` - UTF-8 のパス要素。
/// # 戻り値
/// 可搬形式の要素として使用できる場合に真。
///
fn valid_portable_name(name: &str) -> bool {
    !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|ch| ch.is_control() || r#"\:<>"|?*"#.contains(ch))
}
