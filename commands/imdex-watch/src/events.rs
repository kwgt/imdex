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
    pending: BTreeMap<usize, Pending>,
    ///
    /// Both または両端で確定した組と、その重複を抑える期限。
    ///
    completed: BTreeMap<usize, (Rename, Instant)>,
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
            self.both(tracker, (from.clone(), to.clone()), now, actions);
            return;
        }
        let Some(token) = tracker else {
            actions.dirty.extend(paths);
            return;
        };

        /*
         * 完了した移動の重複を除き、片側の候補を保持する。
         */
        if let Some(((from, to), _)) = self.completed.get(&token) {
            let expected = if mode == RenameMode::From { from } else { to };
            if paths.as_slice() != [expected.clone()] {
                actions.dirty.extend([from.clone(), to.clone()]);
                actions.dirty.extend(paths);
            }
            return;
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
        tracker: Option<usize>,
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
                if pending.from.len() == 1 && pending.to.len() == 1 {
                    let pair = (
                        pending.from.into_iter().next().unwrap(),
                        pending.to.into_iter().next().unwrap(),
                    );
                    self.completed
                        .insert(token, (pair.clone(), now + PAIR_WAIT));
                    actions.moves.push(pair);
                } else {
                    log::warn!(
                        "移動通知の対応を確認できません。対象を再照合します"
                    );
                    actions.dirty.extend(pending.from);
                    actions.dirty.extend(pending.to);
                }
            }
        }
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
