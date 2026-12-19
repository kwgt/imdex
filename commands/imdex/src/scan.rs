/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! ルートの走査と、完了した観測の DB 照合を行う。
//!

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use imdex_core::db::{self, PathFormat};
use imdex_core::file_state::{Change, ChangeKind, Snapshot};
use imdex_core::logging::RunLogger;
use imdex_core::reconcile;

///
/// ルートを最後まで照合し、DB へ差分を反映する。
/// # 概要
/// 観測または再確認に失敗した場合は、差分の確定へ進まない。
/// # 引数
/// * `root` - 設定から解決された管理ルート。
/// * `logger` - 実行終了まで保持するロガー。
/// # 戻り値
/// スキャンが完了すれば Ok。
///
pub(super) fn run(root: &Path, logger: &mut RunLogger) -> Result<()> {
    /*
     * 設定から管理ルートと照合開始時の状態を確定する。
     */
    let root = fs::canonicalize(root).with_context(|| {
        format!("管理ルートを解決できません: {}", root.display())
    })?;
    ensure!(
        root.is_dir(),
        "管理ルートがディレクトリではありません: {}",
        root.display()
    );
    logger.start(&root, "imdex-scan");
    log::info!("スキャンを開始します: {}", root.display());
    let mut db = db::open_read_write(&root)?;
    let snapshot = Snapshot::read(&db)?;

    /*
     * DB の書き込みを保持せずに走査し、観測と欠落を再確認する。
     */
    let survey =
        reconcile::observe(&root, snapshot.path_format(), Path::new(""))?;
    survey.confirm(&root, snapshot.path_format(), snapshot.paths())?;
    let changes = snapshot.apply(&mut db, &survey.files)?;
    log_changes(snapshot.path_format(), &changes);
    Ok(())
}

///
/// DB に確定したパス・観測値と集計を記録する。
/// # 引数
/// * `format` - 相対パスの形式。
/// * `changes` - DB 確定後のファイルごとの結果。
/// # 戻り値
/// なし。
///
fn log_changes(format: PathFormat, changes: &[Change<'_>]) {
    let mut counts = [0; 4];
    for change in changes {
        let (index, action) = match change.kind {
            ChangeKind::Added => (0, "追加"),
            ChangeKind::Modified => (1, "変更"),
            ChangeKind::Unchanged => (2, "未変更"),
            ChangeKind::Missing => (3, "欠落"),
        };
        counts[index] += 1;
        match format.decode(change.path) {
            Ok(path) => {
                log::info!("{action}: {path:?}");
                if let Some(value) = change.observed {
                    log::debug!(
                        "観測: {path:?} サイズ={} バイト \
                         更新時刻（UNIX秒={}, ナノ秒={}）",
                        value.size,
                        value.modified_sec,
                        value.modified_nsec,
                    );
                }
            }
            Err(err) => {
                log::warn!("確定したログ用パスを変換できません: {err:#}")
            }
        }
    }
    let [added, modified, unchanged, missing] = counts;
    log::info!(
        "スキャンが完了しました: 追加={added} 変更={modified} \
         未変更={unchanged} 欠落={missing}"
    );
}
