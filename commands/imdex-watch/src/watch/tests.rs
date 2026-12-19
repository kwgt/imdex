/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 移動通知、期限、再走査要求の扱いを確認する。
//!

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Result;
use notify::event::{CreateKind, Flag, ModifyKind, RemoveKind, RenameMode};
use notify::{Event, EventKind};

use imdex_core::{db, logging::RunLogger};

use super::{Identities, Startup, State, accept_event, accept_windows_move, poll, run};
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
        accept_event(Ok(event), root, &Identities::new(), &mut renames, now, &mut actions);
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
                &Identities::new(),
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
                &Identities::new(),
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
        poll(&receiver, &AtomicBool::new(false), root, &Identities::new(), &mut renames)?.rescan
    );
    sender.send(Ok(Event::new(EventKind::Any).add_path(root.join("a.jpg"))))?;
    assert!(
        poll(&receiver, &AtomicBool::new(true), root, &Identities::new(), &mut renames)?.rescan
    );
    Ok(())
}

///
/// Windows の片側通知を受信順ではなく識別情報で対応付ける。
/// # 注記
/// 二つの移動の From と To を逆順・交互に送り、期限後に組を照合する。
/// # 戻り値
/// なし。
///
#[test]
fn pairs_interleaved_renames_by_identity() {
    let now = Instant::now();
    let mut renames = Renames::default();
    let mut actions = Actions::default();
    for (mode, id, path) in [
        (RenameMode::To, 4, "dir/d.jpg"),
        (RenameMode::From, 3, "a.jpg"),
        (RenameMode::From, 4, "b.jpg"),
        (RenameMode::To, 3, "dir/c.jpg"),
    ] {
        renames.push_identity(mode, (2, id), vec![path.into()], now, &mut actions);
    }
    assert!(renames.blocks(Path::new("dir")));
    renames.expire(now + Duration::from_millis(250), &mut actions);
    assert_eq!(actions.moves, [
        ("a.jpg".into(), "dir/c.jpg".into()),
        ("b.jpg".into(), "dir/d.jpg".into()),
    ]);
    assert!(actions.dirty.is_empty());
}

///
/// 別フォルダーへの移動で ID・世代・設定を引き継ぐ。
/// # 注記
/// W05 と同じ移動を、別々の削除・追加通知として与える。
/// # 戻り値
/// 試験カタログの準備、反映、検査結果。
///
#[test]
fn windows_remove_and_create_preserve_catalog_identity() -> Result<()> {
    /* 移動前の画像と理由付きスキップを登録する。 */
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_owned();
    let from = PathBuf::from("from/a.jpg");
    let to = PathBuf::from("into/renamed.jpg");
    fs::create_dir(root.join("from"))?;
    fs::create_dir(root.join("into"))?;
    fs::write(root.join(&from), b"fixture")?;
    db::initialize(&root)?;
    let mut state = State {
        db: db::open_read_write(&root)?,
        root,
        root_identity: None,
        identities: Identities::new(),
    };
    let stop = AtomicBool::new(false);
    assert!(state.refresh(BTreeSet::from([PathBuf::new()]), None, &stop)?);
    let before = state.db.query_row(
        "SELECT file_id, generation FROM file_state WHERE present = 1",
        [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    )?;
    state.db.execute(
        "INSERT INTO update_skip VALUES (?1, ?2, 'fixture reason')", before,
    )?;

    /* 通知が別々に届いても、片側だけでは欠落を反映しない。 */
    fs::rename(state.root.join(&from), state.root.join(&to))?;
    let now = Instant::now();
    let mut actions = Actions::default();
    let mut renames = Renames::default();
    for (kind, path, elapsed) in [
        (EventKind::Remove(RemoveKind::File), &from, 0),
        (EventKind::Create(CreateKind::File), &to, 100),
    ] {
        assert!(accept_windows_move(
            &Event::new(kind), std::slice::from_ref(path), &state.root,
            &state.identities, &mut renames,
            now + Duration::from_millis(elapsed), &mut actions,
        ));
        assert!(renames.blocks(path));
        assert!(actions.moves.is_empty() && actions.dirty.is_empty());
    }

    /* 対応を確定し、DB で元の ID・世代・理由を確認する。 */
    renames.expire(now + Duration::from_millis(250), &mut actions);
    assert_eq!(actions.moves, [(from.clone(), to.clone())]);
    let scopes = BTreeSet::from([from, to]);
    assert!(state.refresh(scopes, actions.moves.first(), &stop)?);
    let after: (i64, i64, Vec<u8>, String) = state.db.query_row(
        "SELECT f.file_id, f.generation, f.relative_path, s.reason \
         FROM file_state f JOIN update_skip s USING (file_id, generation) \
         WHERE f.present = 1", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    assert_eq!(after, (before.0, before.1, b"into/renamed.jpg".to_vec(),
        "fixture reason".to_owned()));
    Ok(())
}

///
/// 旧綴り・新綴りの片側から大小文字だけの改名を確定できる。
/// # 注記
/// Windows の旧名解決を固定値で再現し、実際の列挙と DB で検証する。
/// # 戻り値
/// 試験ファイルの操作と DB の検査結果。
///
#[test]
fn windows_case_rename_keeps_id_and_skip() -> Result<()> {
    /* 同じフォルダーに画像と理由付きスキップを用意する。 */
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_owned();
    let old = PathBuf::from("moved/renamed.jpg");
    let new = PathBuf::from("moved/RENAMED.jpg");
    fs::create_dir(root.join("moved"))?;
    fs::write(root.join(&old), b"fixture")?;
    db::initialize(&root)?;
    let mut state = State {
        db: db::open_read_write(&root)?,
        root,
        root_identity: None,
        identities: Identities::new(),
    };
    let stop = AtomicBool::new(false);
    assert!(state.refresh(BTreeSet::from([PathBuf::new()]), None, &stop)?);
    let id = state.identities[&old];
    state.db.execute(
        "INSERT INTO update_skip SELECT file_id, generation, 'case reason' \
         FROM file_state WHERE present = 1", [],
    )?;

    /* 実際の旧名が残る場合や別の実体に解決される場合は除外する。 */
    assert!(state.case_rename(&new, |_| Ok(Some(id)))?.is_none());
    fs::rename(state.root.join(&old), state.root.join(&new))?;
    assert!(state.case_rename(&new, |_| Ok(Some((id.0, id.1 ^ 1))))?.is_none());
    for path in [&old, &new] {
        assert_eq!(state.case_rename(path, |alias| {
            assert_eq!(alias, old);
            Ok(Some(id))
        })?, Some((old.clone(), new.clone())));
    }

    /* 既存の移動反映経路で、綴り・ID・世代・理由を確認する。 */
    let scopes = BTreeSet::from([old.clone(), new.clone()]);
    assert!(state.refresh(scopes, Some(&(old, new)), &stop)?);
    let after: (i64, i64, Vec<u8>, String) = state.db.query_row(
        "SELECT f.file_id, f.generation, f.relative_path, s.reason \
         FROM file_state f JOIN update_skip s USING (file_id, generation) \
         WHERE f.present = 1", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    assert_eq!(after, (1, 1, b"moved/RENAMED.jpg".to_vec(),
        "case reason".to_owned()));
    Ok(())
}

///
/// Windows の追加・削除だけでは対応が一意でない場合に再照合する。
/// # 注記
/// 異なる ID での同名再追加、複数の移動先、期限超過を与える。
/// # 戻り値
/// なし。
///
#[test]
fn windows_move_falls_back_for_separate_or_ambiguous_notifications() {
    let start = Instant::now();
    let from = (RenameMode::From, (1, 7), "from/a.jpg", 0);
    let to = (RenameMode::To, (1, 7), "into/b.jpg", 20);
    let cases = [
        vec![from],
        vec![from, (RenameMode::To, (1, 8), "from/a.jpg", 20)],
        vec![from, to, (RenameMode::To, (1, 7), "into/c.jpg", 30)],
        vec![from, (RenameMode::To, (1, 7), "into/b.jpg", 300)],
    ];
    for notifications in cases {
        let mut renames = Renames::default();
        let mut actions = Actions::default();
        let mut dirty = BTreeSet::new();
        for (mode, identity, path, milliseconds) in notifications {
            dirty.insert(PathBuf::from(path));
            renames.push_directory_move(
                mode, identity, path.into(),
                start + Duration::from_millis(milliseconds), &mut actions,
            );
        }
        renames.expire(start + Duration::from_millis(600), &mut actions);
        assert!(actions.moves.is_empty());
        assert_eq!(actions.dirty, dirty);
    }
}

///
/// 重複除外の待機中も同じ実体の次の改名を取り込む。
///
#[test]
fn pairs_successive_renames_of_the_same_identity() {
    let now = Instant::now();
    let wait = Duration::from_millis(250);
    let mut renames = Renames::default();
    let mut actions = Actions::default();
    for (time, from, to) in [(now, "a.jpg", "b.jpg"), (now + wait, "b.jpg", "c.jpg")] {
        for (mode, path) in [(RenameMode::From, from), (RenameMode::To, to)] {
            renames.push_identity(mode, (2, 3), vec![path.into()], time, &mut actions);
        }
        renames.expire(time + wait, &mut actions);
    }
    assert_eq!(actions.moves, [
        ("a.jpg".into(), "b.jpg".into()),
        ("b.jpg".into(), "c.jpg".into()),
    ]);
    assert!(actions.dirty.is_empty());
}

///
/// 改名と削除・作成が交錯した場合に、実体の対応を確定しない。
/// # 注記
/// 両端の受付後に置換を届け、期限後の再照合対象を確認する。
/// # 戻り値
/// なし。
///
#[test]
fn replacement_prevents_carrying_identity_to_destination() {
    let now = Instant::now();
    let mut renames = Renames::default();
    let mut actions = Actions::default();
    renames.push_identity(RenameMode::From, (1, 7), vec!["a.jpg".into()], now, &mut actions);
    renames.push_identity(RenameMode::To, (1, 7), vec!["b.jpg".into()], now, &mut actions);
    renames.note_replacement(&["b.jpg".into()], now, &mut actions);
    renames.expire(now + Duration::from_millis(250), &mut actions);
    assert!(actions.moves.is_empty());
    assert!(actions.dirty.contains(Path::new("a.jpg")));
    assert!(actions.dirty.contains(Path::new("b.jpg")));
}

///
/// 購読完了時に停止すると、初回走査を DB に反映しないことを確認する。
/// # 注記
/// サービス相当の起動通知で停止フラグを立て、空の DB が維持されるか調べる。
/// # 戻り値
/// DB の初期化・監視・検査の結果。
///
#[test]
fn stop_after_subscription_keeps_initial_catalog_unchanged() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("test.jpg"), b"fixture")?;
    db::initialize(root.path())?;
    let stop = AtomicBool::new(false);
    let mut logger = RunLogger::default();
    run(root.path(), &mut logger, &stop, Some(&|phase| {
        if matches!(phase, Startup::Watching) {
            stop.store(true, Ordering::Release);
        }
        Ok(())
    }))?;
    let db = db::open_read_only(root.path())?;
    let count = db.query_row("SELECT count(*) FROM file_state", [], |row| row.get::<_, i64>(0))?;
    assert!(stop.load(Ordering::Acquire));
    assert_eq!(count, 0);
    Ok(())
}
