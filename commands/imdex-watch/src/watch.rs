/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 管理ルートの監視と、現在のファイル状態の反映を行う。
//!

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use notify::event::ModifyKind;
#[cfg(any(windows, test))]
use notify::event::RenameMode;
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use rusqlite::Connection;

use imdex_core::db::{self, PathFormat};
use imdex_core::file_state::{Change, ChangeKind, ConcurrentChange, Snapshot};
use imdex_core::logging::RunLogger;
use imdex_core::photo::{FileIdentity, Observation};
use imdex_core::{photo, reconcile};

use crate::events::{Actions, Rename, Renames};

#[cfg(test)]
mod tests;

const QUEUE_SIZE: usize = 1024;
const INTERVAL: Duration = Duration::from_millis(50);
const RETRY: Duration = Duration::from_millis(250);
type Notification = notify::Result<Event>;
type Identities = BTreeMap<PathBuf, FileIdentity>;

///
/// 監視中の管理ルートと状態の観測情報。
///
struct State {
    ///
    /// 確定した管理ルート。
    ///
    root: PathBuf,
    ///
    /// SQLite の書き込み接続。
    ///
    db: Connection,
    ///
    /// 監視開始時のルートの実体。
    ///
    root_identity: Option<FileIdentity>,
    ///
    /// 最後に反映したファイル・ディレクトリの実体。
    ///
    identities: Identities,
}

///
/// 確認済みの範囲と DB に適用する観測値。
///
#[derive(Default)]
struct Observed {
    ///
    /// 最小の監視範囲。
    ///
    scopes: Vec<PathBuf>,
    ///
    /// 現存候補。
    ///
    files: BTreeMap<Vec<u8>, Observation>,
    ///
    /// 確認した欠落。
    ///
    missing: BTreeSet<Vec<u8>>,
    ///
    /// 実体を確認できた候補とディレクトリ。
    ///
    identities: Identities,
}

///
/// 観測した移動元と移動先の BLOB パス。
///
type Moves = Vec<(Vec<u8>, Vec<u8>)>;

///
/// サービス起動時に報告する監視準備の進捗。
///
pub(super) enum Startup {
    /// 作業ログを開いた。
    Log,
    /// DB とスキーマを確認した。
    Catalog,
    /// 通知を購読し、停止を受け付けられる。
    Watching,
}

///
/// 通知を受けながら初期再照合し、サービスの停止まで監視する。
/// # 概要
/// 通知欠落時は再購読と全体照合を行い、通常は通知が示した範囲だけを確認する。
/// # 引数
/// * `root` - 設定から解決された管理ルート。
/// * `logger` - 実行終了まで保持するロガー。
/// * `stop` - 実行方式ごとの停止要求。
/// * `startup` - サービス起動の進捗報告。
/// # 戻り値
/// 通常の停止は Ok、監視継続不能時はエラー。
///
pub(super) fn run(
    root: &Path,
    logger: &mut RunLogger,
    stop: &AtomicBool,
    startup: Option<&dyn Fn(Startup) -> Result<()>>,
) -> Result<()> {
    /*
     * 既存 DB を確認し、サービス終了の受付と通知登録を行う。
     */
    let root = fs::canonicalize(root).context("管理ルートを解決できません")?;
    let info = fs::symlink_metadata(&root)?;
    ensure!(info.is_dir(), "管理ルートがディレクトリではありません");
    if let Some(startup) = startup {
        logger.start_required(&root, "imdex-watch")?;
        startup(Startup::Log)?;
    } else {
        logger.start(&root, "imdex-watch");
    }
    log::info!("監視の準備を開始します: {root:?}");
    let db = db::open_read_write(&root)?;
    Snapshot::read(&db).with_context(|| {
        format!("監視対象の DB を確認できません: {}", db::database_path(&root).display())
    })?;
    if let Some(startup) = startup {
        startup(Startup::Catalog)?;
    }
    let mut state = State {
        root_identity: photo::directory_identity_at(&root, &info),
        root,
        db,
        identities: BTreeMap::new(),
    };
    let (sender, receiver) = mpsc::sync_channel(QUEUE_SIZE);
    let lost = Arc::new(AtomicBool::new(false));
    let mut watcher = Some(subscribe(&state.root, sender.clone(), lost.clone())?);
    let mut renames = Renames::default();
    let mut dirty = BTreeSet::new();
    let mut reconcile_all = true;
    let mut started = false;

    /*
     * 通知処理と、必要になった再照合を交互に進める。
     */
    let result = (|| -> Result<()> {
        if let Some(startup) = startup {
            startup(Startup::Watching)?;
        }
        while !stop.load(Ordering::Relaxed) {
            state.check_root()?;
            if reconcile_all {
                if !state.refresh(BTreeSet::from([PathBuf::new()]), None, stop)? {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(RETRY);
                    continue;
                }
                log::info!("全体の再照合が完了しました");
                if !started {
                    log::info!("監視を開始しました: {:?}", state.root);
                    started = true;
                }
                reconcile_all = false;
            }
            let actions = poll(&receiver, &lost, &state.root, &state.identities, &mut renames)?;
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if actions.rescan {
                log::warn!(
                    "通知の一部が失われた可能性があります。全体を再照合します"
                );
                #[cfg(windows)]
                if let Some(current) = watcher.as_mut() {
                    current.unwatch(&state.root).context("監視を解除できません")?;
                }
                drop(watcher.take());
                receiver.try_iter().for_each(drop);
                lost.store(false, Ordering::Release);
                renames = Renames::default();
                dirty.clear();
                watcher = Some(subscribe(&state.root, sender.clone(), lost.clone())?);
                reconcile_all = true;
                continue;
            }
            for movement in actions.moves {
                let (from, to) = &movement;
                let scope = BTreeSet::from([from.clone(), to.clone()]);
                if !state.refresh(scope, Some(&movement), stop)? {
                    reconcile_all = true;
                    break;
                }
            }
            dirty.extend(actions.dirty);
            if dirty.len() > QUEUE_SIZE || reconcile_all {
                dirty.clear();
                renames = Renames::default();
                reconcile_all = true;
            } else {
                let ready: BTreeSet<_> =
                    dirty.extract_if(.., |path| !renames.blocks(path)).collect();
                if !ready.is_empty() && !state.refresh(ready, None, stop)? {
                    reconcile_all = true;
                    renames = Renames::default();
                    dirty.clear();
                }
            }
        }
        Ok(())
    })();
    #[cfg(windows)]
    let result = match watcher.as_mut() {
        Some(current) => result.and(current.unwatch(&state.root).context("監視を解除できません")),
        None => result,
    };
    drop(watcher);
    result?;
    log::info!("監視を停止しました: {:?}", state.root);
    Ok(())
}

///
/// 終了要求をフラグに変換する。
/// # 戻り値
/// シグナルを受けたときに真となる共有フラグ。
///
pub(super) fn stop_signal() -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, stop.clone())
            .context("サービスの終了通知を登録できません")?;
    }
    Ok(stop)
}

///
/// notify の再帰監視を開始する。
/// # 引数
/// * `root` - 管理ルート。
/// * `sender` - 上限付き通知チャネルの送信側。
/// * `lost` - チャネルに入りきらなかった通知を示すフラグ。
/// # 戻り値
/// 起動済みの監視。
///
fn subscribe(
    root: &Path,
    sender: SyncSender<Notification>,
    lost: Arc<AtomicBool>,
) -> Result<RecommendedWatcher> {
    let callback_root = root.to_owned();
    let callback = move |event: Notification| {
        if let Ok(event) = &event
            && !event.need_rescan()
            && (matches!(event.kind, EventKind::Access(_))
                || (!event.paths.is_empty()
                    && event.paths.iter().all(|path| {
                        path.strip_prefix(&callback_root)
                            .map_or(true, photo::excluded)
                    })))
        {
            return;
        }
        if matches!(sender.try_send(event), Err(TrySendError::Full(_))) {
            lost.store(true, Ordering::Release);
        }
    };
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(callback, config)?;
    watcher
        .watch(root, RecursiveMode::Recursive)
        .with_context(|| {
            format!("管理ルートの監視を開始できません: {}", root.display())
        })?;
    Ok(watcher)
}

///
/// 次の通知とすぐ取得できる通知を処理する。
/// # 引数
/// * `receiver` - 監視チャネル。
/// * `lost` - 超過を示すフラグ。
/// * `root` - 管理ルート。
/// * `identities` - 確定済みの実体情報。
/// * `renames` - 未確定の移動通知。
/// # 戻り値
/// この回に実行する移動・照合の操作。
///
fn poll(
    receiver: &Receiver<Notification>,
    lost: &AtomicBool,
    root: &Path,
    identities: &Identities,
    renames: &mut Renames,
) -> Result<Actions> {
    let mut actions = Actions::default();
    let first = match receiver.recv_timeout(INTERVAL) {
        Ok(event) => Some(event),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(err) => return Err(err).context("監視通知の受信を続けられません"),
    };
    let now = Instant::now();
    #[cfg(not(windows))]
    renames.expire(now, &mut actions);
    for item in first
        .into_iter()
        .chain(receiver.try_iter())
        .take(QUEUE_SIZE)
    {
        accept_event(item, root, identities, renames, now, &mut actions);
    }
    #[cfg(windows)]
    renames.expire(now, &mut actions);
    actions.rescan |= lost.swap(false, Ordering::AcqRel);
    Ok(actions)
}

///
/// 監視通知1件を移動・再照合に分類する。
/// # 引数
/// * `item` - notify の通知またはエラー。
/// * `root` - 管理ルート。
/// * `_identities` - Windows の改名通知を照合する実体情報。
/// * `renames` - 移動通知の保持状態。
/// * `now` - 処理時刻。
/// * `actions` - この回に実行する操作。
/// # 戻り値
/// なし。
///
fn accept_event(
    item: Notification,
    root: &Path,
    _identities: &Identities,
    renames: &mut Renames,
    now: Instant,
    actions: &mut Actions,
) {
    let event = match item {
        Ok(event) if event.need_rescan() => {
            actions.rescan = true;
            return;
        }
        Ok(event) => event,
        Err(err) => {
            log::warn!("監視通知の読み取りに失敗しました: {err}");
            actions.rescan = true;
            return;
        }
    };
    let paths: Vec<_> = event
        .paths
        .iter()
        .filter_map(|path| path.strip_prefix(root).ok().map(Path::to_owned))
        .collect();
    #[cfg(windows)]
    if accept_windows_move(
        &event, &paths, root, _identities, renames, now, actions,
    ) {
        return;
    }
    if let EventKind::Modify(ModifyKind::Name(mode)) = event.kind {
        renames.push(mode, event.tracker(), paths, now, actions);
    } else if paths.is_empty() {
        actions.rescan = true;
    } else {
        actions.dirty.extend(paths);
    }
}

///
/// Windows の通知から、既存の実体と照合できる片側通知を受け付ける。
/// # 引数
/// * `event` - 受信した通知。
/// * `paths` - 管理ルートからの相対パス。
/// * `root` - 管理ルート。
/// * `identities` - DB へ反映済みの実体情報。
/// * `renames` - 保留中の移動通知。
/// * `now` - 通知の処理時刻。
/// * `actions` - 通知から確定した操作。
/// # 戻り値
/// 移動候補として受け付けた場合に true。
///
#[cfg(any(windows, test))]
fn accept_windows_move(
    event: &Event,
    paths: &[PathBuf],
    root: &Path,
    identities: &Identities,
    renames: &mut Renames,
    now: Instant,
    actions: &mut Actions,
) -> bool {
    /* 別フォルダーへの移動は、削除・追加の組として通知される。 */
    let presence = matches!(
        event.kind, EventKind::Create(_) | EventKind::Remove(_)
    );
    if presence {
        renames.note_replacement(paths, now, actions);
    }
    let mode = match event.kind {
        EventKind::Remove(_) => RenameMode::From,
        EventKind::Create(_) => RenameMode::To,
        EventKind::Modify(ModifyKind::Name(mode)) if event.tracker().is_none() => {
            mode
        }
        _ => return false,
    };
    let [path] = paths else { return false };

    /* 移動元は確定済みの値、移動先は現在の実体で照合する。 */
    let identity = match mode {
        RenameMode::From => identities.get(path).copied(),
        RenameMode::To => photo::metadata_at(root, path).ok().flatten()
            .filter(|info| {
                !presence || !matches!(
                    photo::classify(path, info.file_type()), photo::Entry::Excluded
                )
            })
            .and_then(|info| photo::identity_at(&root.join(path), &info)),
        _ => None,
    };
    let Some(identity) = identity else { return false };
    if presence {
        renames.push_directory_move(mode, identity, path.clone(), now, actions);
    } else {
        renames.push_identity(mode, identity, vec![path.clone()], now, actions);
    }
    true
}

impl State {
    ///
    /// 通知登録時の管理ルートが引き続き使えることを確認する。
    /// # 戻り値
    /// 同じルートが利用できる場合に Ok。
    ///
    fn check_root(&self) -> Result<()> {
        let info = fs::symlink_metadata(&self.root)
            .context("監視対象の管理ルートを確認できません")?;
        ensure!(
            info.is_dir() && photo::traversable(&info)
                && photo::directory_identity_at(&self.root, &info) == self.root_identity,
            "監視対象の管理ルートが移動または置き換えられました"
        );
        Ok(())
    }

    ///
    /// 確認済みの範囲を原子的に DB へ反映する。
    /// # 概要
    /// 一時的な観測失敗・競合は再照合へ返し、DB の継続不能な失敗はエラーとする。
    /// # 引数
    /// * `scopes` - 確認する相対パスの範囲。
    /// * `movement` - 同一性を確認する移動。通常照合では None。
    /// * `stop` - 停止要求。
    /// # 戻り値
    /// 反映が完了した場合に true。再照合が必要な場合は false。
    ///
    fn refresh(
        &mut self,
        scopes: BTreeSet<PathBuf>,
        movement: Option<&Rename>,
        stop: &AtomicBool,
    ) -> Result<bool> {
        /*
         * DB の基準と、現在のファイルの観測値を照合する。
         */
        let cancelled = || stop.load(Ordering::Relaxed);
        if cancelled() {
            return Ok(false);
        }
        let snapshot = match Snapshot::read(&self.db) {
            Ok(snapshot) => snapshot,
            Err(err) if temporary_db_error(&err) => {
                log::warn!("DB の状態を読めません。再照合します: {err:#}");
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        let format = snapshot.path_format();
        if cancelled() {
            return Ok(false);
        }
        let (observed, moves) = match self.prepare(&snapshot, scopes, movement, &cancelled)
        {
            Ok(value) => value,
            Err(_) if cancelled() => return Ok(false),
            Err(err) => {
                log::warn!("監視範囲を確定できません。再照合します: {err:#}");
                return Ok(false);
            }
        };

        /*
         * トランザクションの完了後だけ、監視側の実体情報とログを更新する。
         */
        if cancelled() {
            return Ok(false);
        }
        let result = snapshot.apply_scoped(
            &mut self.db,
            &observed.files,
            &observed.missing,
            &moves,
        );
        let changes = match result {
            Ok(changes) => changes,
            Err(err) if temporary_db_error(&err) => {
                log::warn!("DB の状態が競合しました。再照合します: {err:#}");
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        self.identities.retain(|path, _| {
            !observed.scopes.iter().any(|scope| path.starts_with(scope))
        });
        report(format, &changes, &moves);
        self.identities.extend(observed.identities);
        Ok(true)
    }

    ///
    /// 必要な範囲だけ観測して移動・欠落を判定する。
    /// # 引数
    /// * `snapshot` - DB の照合開始時点。
    /// * `scopes` - 確認する相対範囲。
    /// * `movement` - 同一性を確認する両端。
    /// * `cancelled` - 観測を中断する条件。
    /// # 戻り値
    /// 観測値と、同一性を確認した移動。
    ///
    fn prepare(
        &self,
        snapshot: &Snapshot,
        scopes: BTreeSet<PathBuf>,
        movement: Option<&Rename>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(Observed, Moves)> {
        /*
         * 重複する範囲をまとめ、既存行の相対パスを復元する。
         */
        let format = snapshot.path_format();
        let mut result = Observed::default();
        #[cfg(windows)]
        let (scopes, case_moves) = self.case_renames(scopes, movement, cancelled)?;
        for path in scopes {
            if !photo::excluded(&path)
                && !result.scopes.iter().any(|scope| path.starts_with(scope))
            {
                result.scopes.push(path);
            }
        }
        let known = snapshot
            .paths()
            .map(|key| format.decode(key).map(|path| (key, path)))
            .collect::<Result<Vec<_>>>()?;

        /*
         * 各範囲の候補と、完全に確認できた欠落だけを登録対象にする。
         */
        for scope in &result.scopes {
            let survey = reconcile::observe_until(&self.root, format, scope, cancelled)?;
            let previous = || {
                known
                    .iter()
                    .filter(|(_, path)| path.starts_with(scope))
                    .map(|(key, _)| *key)
            };
            survey.confirm_until(&self.root, format, previous(), cancelled)?;
            for key in previous() {
                if !survey.files.contains_key(key) {
                    result.missing.insert(key.to_vec());
                }
            }
            result.files.extend(survey.files);
            result.identities.extend(survey.identities);
        }
        let moves = match movement {
            Some((from, to)) => {
                self.confirm_move(from, to, format, &known, &result)?
            }
            None => {
                #[cfg(windows)]
                {
                    let mut moves = Vec::new();
                    for (from, to) in case_moves {
                        moves.extend(self.confirm_move(&from, &to, format, &known, &result)?);
                    }
                    moves
                }
                #[cfg(not(windows))]
                Vec::new()
            }
        };
        Ok((result, moves))
    }

    ///
    /// 再照合の範囲へ、大小文字だけの改名の候補を追加する。
    /// # 引数
    /// * `scopes` - 通知が示す範囲。
    /// * `movement` - 通知で対応済みの移動。
    /// * `cancelled` - 停止要求の確認。
    /// # 戻り値
    /// 両端を含む観測範囲と、確定時に照合し直す組。
    ///
    #[cfg(windows)]
    fn case_renames(
        &self,
        mut scopes: BTreeSet<PathBuf>,
        movement: Option<&Rename>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(BTreeSet<PathBuf>, BTreeSet<Rename>)> {
        let mut candidates = BTreeSet::new();
        if movement.is_none() {
            for path in &scopes {
                ensure!(!cancelled(), "観測を中断しました");
                if photo::excluded(path) {
                    continue;
                }
                if let Some(pair) = self.case_rename(path, |old| {
                    let info = photo::metadata_at(&self.root, old)?;
                    Ok(info.and_then(|info| {
                        photo::identity_at(&self.root.join(old), &info)
                    }))
                })? {
                    candidates.insert(pair);
                }
            }
        }
        for (from, to) in &candidates {
            scopes.extend([from.clone(), to.clone()]);
        }
        Ok((scopes, candidates))
    }

    ///
    /// 同じ親の列挙結果と旧名の実体から改名候補を一つに絞る。
    /// # 引数
    /// * `path` - 再照合の対象になった相対パス。
    /// * `alias_identity` - 旧名を Windows 上で解決した実体識別値。
    /// # 戻り値
    /// 旧名と新しい綴りの組。実体の照合ができなければ None。
    ///
    #[cfg(any(windows, test))]
    fn case_rename(
        &self,
        path: &Path,
        alias_identity: impl FnOnce(&Path) -> Result<Option<FileIdentity>>,
    ) -> Result<Option<Rename>> {
        /* 同じ親にある、以前の実際の綴りを一つに絞る。 */
        let Some(parent) = path.parent() else { return Ok(None) };
        let Some(name) = folded_name(path) else { return Ok(None) };
        let mut previous = self.identities.range(parent.to_owned()..)
            .take_while(|(old, _)| old.starts_with(parent))
            .filter(|(old, _)| {
                old.parent() == Some(parent)
                    && folded_name(old).as_ref() == Some(&name)
            });
        let Some((old, &identity)) = previous.next() else { return Ok(None) };
        if previous.next().is_some() || alias_identity(old)? != Some(identity) {
            return Ok(None);
        }

        /* 現存する綴りが一つで、旧名が残っていないことを確認する。 */
        let mut current = None;
        for entry in fs::read_dir(self.root.join(parent))? {
            let candidate = parent.join(entry?.file_name());
            if folded_name(&candidate).as_ref() != Some(&name) {
                continue;
            }
            if &candidate == old || current.replace(candidate).is_some() {
                return Ok(None);
            }
        }
        Ok(current.map(|new| (old.clone(), new)))
    }

    ///
    /// ID を引き継げる移動を、以前の観測と現在の実体で確認する。
    /// # 引数
    /// * `from` - 移動元。
    /// * `to` - 移動先。
    /// * `format` - カタログのパス形式。
    /// * `known` - 既存 DB の相対パス。
    /// * `observed` - 今回の観測。
    /// # 戻り値
    /// 実体を確認できたファイルごとの移動。
    ///
    fn confirm_move(
        &self,
        from: &Path,
        to: &Path,
        format: PathFormat,
        known: &[(&[u8], PathBuf)],
        observed: &Observed,
    ) -> Result<Moves> {
        let before = self.identities.get(from);
        if from.starts_with(to)
            || to.starts_with(from)
            || before.is_none()
            || before != observed.identities.get(to)
            || observed.identities.get(from) == before
        {
            return Ok(Vec::new());
        }

        let mut moves = Vec::new();
        for (key, old) in known {
            let Ok(suffix) = old.strip_prefix(from) else {
                continue;
            };
            // ファイル自身を移すときは末尾の区切りを付けない。
            let new = if suffix.as_os_str().is_empty() {
                to.to_owned()
            } else {
                to.join(suffix)
            };
            let Some(identity) = self.identities.get(old) else {
                continue;
            };
            if observed.identities.get(&new) == Some(identity)
                && observed.identities.get(old) != Some(identity)
            {
                let new_key = format.encode(&new)?;
                if observed.files.contains_key(&new_key) {
                    moves.push((key.to_vec(), new_key));
                }
            }
        }
        Ok(moves)
    }
}

///
/// 同じ親の下で大小文字の異なる名前を探すための比較値を得る。
/// # 引数
/// * `path` - カタログの相対パス。
/// # 戻り値
/// 可搬形式の名前を大文字にした値。
///
#[cfg(any(windows, test))]
fn folded_name(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_str()?.to_uppercase())
}

///
/// 競合または一時的な SQLite ロックを判定する。
/// # 引数
/// * `error` - 処理中に発生した DB エラー。
/// # 戻り値
/// 照合し直して再試行できる場合に真。
///
fn temporary_db_error(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};

    error.is::<ConcurrentChange>()
        || error
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|error| {
                matches!(
                    error.sqlite_error_code(),
                    Some(DatabaseBusy | DatabaseLocked)
                )
            })
}

///
/// DB に確定した変更を処理ログへ記録する。
/// # 引数
/// * `format` - カタログのパス形式。
/// * `changes` - 確定した追加・変更・欠落。
/// * `moves` - 確定した移動。
/// # 戻り値
/// なし。
///
fn report(format: PathFormat, changes: &[Change<'_>], moves: &Moves) {
    for (from, to) in moves {
        if let (Ok(from), Ok(to)) = (format.decode(from), format.decode(to)) {
            log::info!("移動: {from:?} -> {to:?}");
        }
    }
    for change in changes {
        let label = match change.kind {
            ChangeKind::Added => "追加",
            ChangeKind::Modified => "変更",
            ChangeKind::Missing => "欠落",
            ChangeKind::Unchanged => continue,
        };
        if let Ok(path) = format.decode(change.path) {
            log::info!("{label}: {path:?}");
            if let Some(value) = change.observed {
                log::debug!("観測: {path:?} {value:?}");
            }
        }
    }
}
