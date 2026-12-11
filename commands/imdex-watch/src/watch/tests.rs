/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 移動通知、期限、再走査要求の扱いを確認する。
//!

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use notify::event::{Flag, ModifyKind, RenameMode};
use notify::{Event, EventKind};

use super::{accept_event, poll};
use crate::events::{Actions, Renames};

///
/// テスト用の、トラッカー付き移動通知を作る。
/// # 引数
/// * `mode` - 移動通知の種別。
/// * `paths` - ルートからの相対パス。
/// # 戻り値
/// 同じトラッカーを持つ notify の移動通知。
///
fn movement(mode: RenameMode, paths: &[&str]) -> Event {
    let event =
        Event::new(EventKind::Modify(ModifyKind::Name(mode))).set_tracker(42);
    paths.iter().fold(event, |event, path| {
        event.add_path(Path::new("root").join(path))
    })
}

///
/// 到着順が逆の片側通知と Both の組が一度だけ確定することを確認する。
/// # 注記
/// 同じトラッカーの通知を逆順で送り、Both と From を重複送信する。
/// # 戻り値
/// なし。
///
#[test]
fn pairs_reverse_order_and_suppresses_duplicates() {
    let now = Instant::now();
    let root = Path::new("root");
    let mut renames = Renames::default();
    let mut actions = Actions::default();
    for event in [
        movement(RenameMode::To, &["new.jpg"]),
        movement(RenameMode::From, &["old.jpg"]),
        movement(RenameMode::Both, &["old.jpg", "new.jpg"]),
        movement(RenameMode::From, &["old.jpg"]),
        movement(RenameMode::Both, &["old.jpg", "new.jpg"]),
    ] {
        accept_event(Ok(event), root, &mut renames, now, &mut actions);
    }
    assert_eq!(
        actions.moves,
        [(PathBuf::from("old.jpg"), PathBuf::from("new.jpg"))]
    );
    assert!(actions.dirty.is_empty() && !actions.rescan);
}

///
/// 片側しかない場合と、同じトラッカーに複数候補がある場合を確認する。
/// # 注記
/// 期限前は配下を保留し、250ms の期限後は曖昧な候補を再照合する。
/// # 戻り値
/// なし。
///
#[test]
fn expires_incomplete_or_ambiguous_moves_as_reconciliation() {
    let now = Instant::now();
    for candidates in [&["old"][..], &["old", "other"][..]] {
        let mut renames = Renames::default();
        let mut actions = Actions::default();
        for &path in candidates {
            let event = movement(RenameMode::From, &[path]);
            accept_event(
                Ok(event),
                Path::new("root"),
                &mut renames,
                now,
                &mut actions,
            );
        }
        if candidates.len() > 1 {
            let event = movement(RenameMode::To, &["new"]);
            accept_event(
                Ok(event),
                Path::new("root"),
                &mut renames,
                now,
                &mut actions,
            );
        }
        assert!(renames.blocks(Path::new("old/photo.jpg")));
        renames.expire(now + Duration::from_millis(249), &mut actions);
        assert!(actions.dirty.is_empty());
        renames.expire(now + Duration::from_millis(250), &mut actions);
        assert!(
            actions.moves.is_empty()
                && actions.dirty.contains(Path::new("old"))
        );
        assert!(!renames.blocks(Path::new("old/photo.jpg")));
    }
}

///
/// パスを伴わない再走査通知とアプリ内の通知欠落を確認する。
/// # 注記
/// notify の再走査フラグと、上限超過に相当するフラグを別々に使う。
/// # 戻り値
/// テスト用キューのエラー。
///
#[test]
fn rescan_does_not_require_an_event_path() -> Result<()> {
    let (sender, receiver) = mpsc::sync_channel(1);
    let root = Path::new("root");
    let mut renames = Renames::default();
    sender.send(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)))?;
    assert!(
        poll(&receiver, &AtomicBool::new(false), root, &mut renames)?.rescan
    );
    sender.send(Ok(Event::new(EventKind::Any).add_path(root.join("a.jpg"))))?;
    assert!(
        poll(&receiver, &AtomicBool::new(true), root, &mut renames)?.rescan
    );
    Ok(())
}
