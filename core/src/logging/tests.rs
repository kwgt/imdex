/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 共通ログのローテーションと複数プロセスからの追記を検証する。
//!

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use super::file::{CURRENT, HISTORY, LOCK, ROTATE_SIZE, SharedLog};
use super::{RunLogger, directory, is_managed_name};

const CHILD: &str = "logging::tests::shared_log_process";
const RECORDS: usize = 128;

///
/// 現行ログを含めて10本だけ保持し、旧ログを残すことを確認する。
/// # 注記
/// 本番と同じしきい値で履歴の上限を超える件数を書き込む。
/// # 戻り値
/// 一時領域やログの操作結果。
///
#[test]
fn rotates_at_configured_size_and_keeps_nine_archives() -> Result<()> {
    /*
     * 旧コマンド別ログを置き、しきい値を繰り返し越える。
     */
    let dir = tempfile::tempdir()?;
    let writer = SharedLog::new(dir.path(), "imdex-scan", false)?;
    let legacy = dir.path().join("imdex-scan_rCURRENT.log");
    fs::write(&legacy, b"previous log")?;
    let payload = "x".repeat(32_000);
    for index in 0..800 {
        writer.append(format!("record={index} {payload}\n").as_bytes())?;
    }

    /*
     * 新しいログの保持本数、サイズ、予約名と旧ログの内容を確認する。
     */
    let files = shared_logs(dir.path())?;
    assert_eq!(files.len(), HISTORY + 1);
    assert!(fs::read_to_string(dir.path().join(CURRENT))?.contains("record=799 "));
    for path in files {
        if !path.ends_with(CURRENT) {
            let size = path.metadata()?.len();
            assert!((ROTATE_SIZE..ROTATE_SIZE + 33_000).contains(&size));
        }
    }
    assert_eq!(fs::read(legacy)?, b"previous log");
    assert!(is_managed_name(Path::new(LOCK)));
    assert!(!is_managed_name(Path::new("log_notes.txt")));
    Ok(())
}

///
/// 監視と走査に見立てた二つの実行が同じファイルへ書けることを確認する。
/// # 注記
/// 両方のロガーを起動してから追記し、切替をまたぐ全レコードを確認する。
/// # 戻り値
/// 子プロセスとファイルの操作結果。
///
#[test]
fn shares_logs_across_processes_even_when_rotating() -> Result<()> {
    /*
     * 個別のプロセスで両コマンドのロガーを開始する。
     */
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join(".imdex"))?;
    let executable = env::current_exe()?;
    let children = ["imdex-watch", "imdex-scan"].map(|command| {
        Command::new(&executable).args(["--exact", CHILD, "--quiet"])
            .env("IMDEX_TEST_LOG_ROOT", dir.path())
            .env("IMDEX_TEST_LOG_COMMAND", command)
            .stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn()
    });
    let mut pids = Vec::new();
    for child in children {
        let child = child?;
        pids.push(child.id());
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "{output:?}");
    }

    /*
     * 現行と履歴を合わせ、重複・欠落・行の混在がないことを確認する。
     */
    let files = shared_logs(&directory(dir.path()))?;
    assert_eq!(files.len(), 2);
    let mut seen = [vec![false; RECORDS], vec![false; RECORDS]];
    let payload = "x".repeat(10_000);
    for path in files {
        let contents = fs::read_to_string(path)?;
        for line in contents.lines() {
            let command = usize::from(line.starts_with("[imdex-scan pid="));
            let name = ["imdex-watch", "imdex-scan"][command];
            assert!(line.starts_with(&format!("[{name} pid={}] ", pids[command])));
            let (_, record) = line.split_once("record=").expect("ログのレコード");
            let (index, body) = record.split_once(' ').expect("番号と内容");
            let index: usize = index.parse()?;
            assert_eq!(body, payload);
            assert!(!seen[command][index]);
            seen[command][index] = true;
        }
    }
    assert!(seen.iter().flatten().all(|value| *value));
    Ok(())
}

///
/// 親プロセスから指定されたコマンドのログを書き込む。
/// # 注記
/// 両方の起動が完了してから書き込み、ロガーの保持期間を重ねる。
/// # 戻り値
/// 出力先の準備と開始待機の結果。
///
#[test]
fn shared_log_process() -> Result<()> {
    let Some(root) = env::var_os("IMDEX_TEST_LOG_ROOT") else { return Ok(()); };
    let root = PathBuf::from(root);
    let command = env::var("IMDEX_TEST_LOG_COMMAND")?;
    let mut logger = RunLogger::new(Some("info".into()), false);
    logger.start_required(&root, &command)?;

    /*
     * もう一方が共通ロガーを開始できることを確認してから書く。
     */
    fs::write(root.join(format!("{command}.ready")), b"")?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("imdex-watch.ready").is_file()
        || !root.join("imdex-scan.ready").is_file()
    {
        ensure!(Instant::now() < deadline, "もう一方のロガーが起動しません");
        thread::sleep(Duration::from_millis(10));
    }
    let payload = "x".repeat(10_000);
    for index in 0..RECORDS {
        log::info!("record={index} {payload}");
    }
    Ok(())
}

///
/// ログ用ディレクトリから共通の現行・履歴ログを列挙する。
/// # 引数
/// * `dir` - ログディレクトリ。
/// # 戻り値
/// テスト対象のログパス。
///
fn shared_logs(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "txt")
            && is_managed_name(&path)
        {
            paths.push(path);
        }
    }
    Ok(paths)
}
