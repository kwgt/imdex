/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! notify の移動通知を対応付け、重複を抑える。
//!

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use notify::event::RenameMode;

const PAIR_WAIT: Duration = Duration::from_millis(250);
const CAPACITY: usize = 1024;

///
/// 通知から確定できた移動元と移動先。
///
pub(super) type Rename = (PathBuf, PathBuf);

///
/// 改名前後を対応付ける情報。
///
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// 通知ライブラリが付けた対応番号。
    Tracker(usize),
    /// Windows の改名前後で照合した実体識別子。
    #[cfg(any(windows, test))]
    Identity(imdex_core::photo::FileIdentity),
    /// Windows の削除・追加で照合した実体識別子。
    #[cfg(any(windows, test))]
    DirectoryMove(imdex_core::photo::FileIdentity),
}

///
/// まだ片側または Both を待っている移動。
///
struct Pending {
    ///
    /// 待機期限。
    ///
    deadline: Instant,
    ///
    /// トラッカー内で受信した移動元。
    ///
    from: BTreeSet<PathBuf>,
    ///
    /// トラッカー内で受信した移動先。
    ///
    to: BTreeSet<PathBuf>,
}

///
/// 短時間だけ保持する移動通知の状態。
///
#[derive(Default)]
pub(super) struct Renames {
    ///
    /// 対応を確定していないトラッカー。
    ///
    pending: BTreeMap<Key, Pending>,
    ///
    /// Both または両端で確定した組と、その重複を抑える期限。
    ///
    completed: BTreeMap<Key, (Rename, Instant)>,
    /// 作成・削除が通知され、移動として扱えないパスと期限。
    #[cfg(any(windows, test))]
    changed: BTreeMap<PathBuf, Instant>,
}

///
/// 移動通知の受付・期限切れから得た処理内容。
///
#[derive(Default)]
pub(super) struct Actions {
    ///
    /// 対応を確定した移動。
    ///
    pub moves: Vec<Rename>,
    ///
    /// 同一性を確認できなかったため再照合するパス。
    ///
    pub dirty: BTreeSet<PathBuf>,
    ///
    /// 局所情報を信用できず、全体を再照合する必要があるか。
    ///
    pub rescan: bool,
}

impl Renames {
    ///
    /// 移動通知を取り込み、確定または再照合の対象を決める。
    /// # 概要
    /// Both の両端を優先し、片側通知は待機期限まで保持する。
    /// # 引数
    /// * `mode` - 移動通知の種別。
    /// * `tracker` - 同一監視での対応情報。
    /// * `paths` - 通知が示すパス。
    /// * `now` - 今回の処理時刻。
    /// * `actions` - この受付で確定した操作。
    /// # 戻り値
    /// なし。
    ///
    pub(super) fn push(
        &mut self,
        mode: RenameMode,
        tracker: Option<usize>,
        paths: Vec<PathBuf>,
        now: Instant,
        actions: &mut Actions,
    ) {
        self.push_key(mode, tracker.map(Key::Tracker), paths, now, actions);
    }

    ///
    /// Windows の片側通知を実体識別情報で対応付ける。
    /// # 引数
    /// * `mode` - 移動通知の種別。
    /// * `identity` - 移動元の確定値または移動先の現在値。
    /// * `paths` - 片側の相対パス。
    /// * `now` - 受付時刻。
    /// * `actions` - 確定した操作。
    /// # 戻り値
    /// なし。
    ///
    #[cfg(any(windows, test))]
    pub(super) fn push_identity(
        &mut self,
        mode: RenameMode,
        identity: imdex_core::photo::FileIdentity,
        paths: Vec<PathBuf>,
        now: Instant,
        actions: &mut Actions,
    ) {
        if paths.iter().any(|path| self.changed.contains_key(path)) {
            actions.dirty.extend(paths);
            return;
        }
        self.push_key(mode, Some(Key::Identity(identity)), paths, now, actions);
    }

    ///
    /// 別フォルダーへの移動を示し得る削除・追加通知を保持する。
    /// # 引数
    /// * `mode` - 削除を From、追加を To として扱う。
    /// * `identity` - 移動元の確定値または移動先の現在値。
    /// * `path` - 通知された相対パス。
    /// * `now` - 受付時刻。
    /// * `actions` - 通知から確定した操作。
    /// # 戻り値
    /// なし。
    ///
    #[cfg(any(windows, test))]
    pub(super) fn push_directory_move(
        &mut self,
        mode: RenameMode,
        identity: imdex_core::photo::FileIdentity,
        path: PathBuf,
        now: Instant,
        actions: &mut Actions,
    ) {
        let key = Key::DirectoryMove(identity);
        if self.pending.get(&key).is_some_and(|old| old.deadline < now) {
            actions.dirty.insert(path);
        } else {
            self.push_key(mode, Some(key), vec![path], now, actions);
        }
    }

    ///
    /// 作成・削除が通知された経路では実体識別子だけで組にしない。
    /// # 引数
    /// * `paths` - 作成・削除された相対パス。
    /// * `now` - 受付時刻。
    /// * `actions` - 通知を保持できない場合の再照合先。
    ///
    #[cfg(any(windows, test))]
    pub(super) fn note_replacement(
        &mut self,
        paths: &[PathBuf],
        now: Instant,
        actions: &mut Actions,
    ) {
        for path in paths {
            if self.changed.len() >= CAPACITY {
                actions.rescan = true;
                return;
            }
            self.changed.insert(path.clone(), now + PAIR_WAIT);
        }
    }

    ///
    /// 対応情報を使って通知を保留または確定する。
    /// # 引数
    /// * `mode` - 移動通知の種別。
    /// * `key` - 通知または実体の対応情報。
    /// * `paths` - 通知された相対パス。
    /// * `now` - 受付時刻。
    /// * `actions` - 確定した操作。
    /// # 戻り値
    /// なし。
    ///
    fn push_key(
        &mut self,
        mode: RenameMode,
        key: Option<Key>,
        paths: Vec<PathBuf>,
        now: Instant,
        actions: &mut Actions,
    ) {
        /*
         * パスが足りない通知やトラッカーがない片側通知は再照合へ回す。
         */
        if paths.is_empty() {
            actions.rescan = true;
            return;
        }
        if mode == RenameMode::Both
            && let [from, to] = paths.as_slice()
        {
            self.both(key, (from.clone(), to.clone()), now, actions);
            return;
        }
        let Some(token) = key else {
            actions.dirty.extend(paths);
            return;
        };

        /*
         * 完了した移動の重複を除き、片側の候補を保持する。
         */
        if let Some(((from, to), _)) = self.completed.get(&token) {
            let expected = if mode == RenameMode::From { from } else { to };
            if paths.as_slice() == [expected.clone()] {
                return;
            }
            if matches!(token, Key::Tracker(_)) {
                actions.dirty.extend([from.clone(), to.clone()]);
                actions.dirty.extend(paths);
                return;
            }
        }
        if self.pending.len() + self.completed.len() >= CAPACITY {
            actions.rescan = true;
            return;
        }
        if !matches!(mode, RenameMode::From | RenameMode::To) {
            actions.dirty.extend(paths);
            return;
        }
        let pending = self.pending.entry(token).or_insert_with(|| Pending {
            deadline: now + PAIR_WAIT,
            from: BTreeSet::new(),
            to: BTreeSet::new(),
        });
        let side = if mode == RenameMode::From {
            &mut pending.from
        } else {
            &mut pending.to
        };
        side.extend(paths);
    }

    ///
    /// Both 通知と、すでに受け取った片側通知の整合を確認する。
    /// # 引数
    /// * `tracker` - 通知の対応情報。
    /// * `pair` - 移動元と移動先。
    /// * `now` - 受付時刻。
    /// * `actions` - 確定した操作。
    /// # 戻り値
    /// なし。
    ///
    fn both(
        &mut self,
        tracker: Option<Key>,
        pair: Rename,
        now: Instant,
        actions: &mut Actions,
    ) {
        let Some(token) = tracker else {
            actions.moves.push(pair);
            return;
        };
        if let Some((existing, _)) = self.completed.get(&token) {
            if *existing != pair {
                actions.dirty.extend([
                    existing.0.clone(),
                    existing.1.clone(),
                    pair.0,
                    pair.1,
                ]);
            }
            return;
        }
        if let Some(pending) = self.pending.remove(&token)
            && (pending.from.iter().any(|path| path != &pair.0)
                || pending.to.iter().any(|path| path != &pair.1))
        {
            actions.dirty.extend(pending.from);
            actions.dirty.extend(pending.to);
            actions.dirty.extend([pair.0, pair.1]);
            return;
        }
        if self.pending.len() + self.completed.len() >= CAPACITY {
            actions.rescan = true;
            return;
        }
        self.completed
            .insert(token, (pair.clone(), now + PAIR_WAIT));
        actions.moves.push(pair);
    }

    ///
    /// 待機期限に達した通知を、移動または再照合として取り出す。
    /// # 引数
    /// * `now` - 現在時刻。
    /// * `actions` - 期限切れから決まった操作。
    /// # 戻り値
    /// なし。
    ///
    pub(super) fn expire(&mut self, now: Instant, actions: &mut Actions) {
        self.completed.retain(|_, (_, deadline)| *deadline > now);
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&token, value)| {
                (value.deadline <= now).then_some(token)
            })
            .collect();
        for token in expired {
            if let Some(pending) = self.pending.remove(&token) {
                #[cfg(any(windows, test))]
                let replaced = matches!(token, Key::Identity(_)) && pending.from
                    .iter().chain(&pending.to).any(|path| self.changed.contains_key(path));
                #[cfg(not(any(windows, test)))]
                let replaced = false;
                #[cfg(any(windows, test))]
                let lone_file_change = matches!(token, Key::DirectoryMove(_))
                    && (pending.from.is_empty() || pending.to.is_empty());
                #[cfg(not(any(windows, test)))]
                let lone_file_change = false;
                if pending.from.len() == 1 && pending.to.len() == 1 && !replaced {
                    let pair = (
                        pending.from.into_iter().next().unwrap(),
                        pending.to.into_iter().next().unwrap(),
                    );
                    self.completed
                        .insert(token, (pair.clone(), now + PAIR_WAIT));
                    actions.moves.push(pair);
                } else {
                    if !lone_file_change {
                        log::warn!("移動通知の対応を確認できません。対象を再照合します");
                    }
                    actions.dirty.extend(pending.from);
                    actions.dirty.extend(pending.to);
                }
            }
        }
        #[cfg(any(windows, test))]
        self.changed.retain(|_, deadline| *deadline > now);
    }

    ///
    /// 未確定の移動と重なる範囲の通常処理を保留する。
    /// # 引数
    /// * `path` - 確認しようとしている相対パス。
    /// # 戻り値
    /// 同じ範囲に未確定の移動があれば真。
    ///
    pub(super) fn blocks(&self, path: &Path) -> bool {
        self.pending.values().any(|value| {
            value
                .from
                .iter()
                .chain(&value.to)
                .any(|other| path.starts_with(other) || other.starts_with(path))
        })
    }
}
