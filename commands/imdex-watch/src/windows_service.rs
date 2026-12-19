/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! Windows のサービス制御を監視ループへ接続する。
//!

use std::cell::Cell;
use std::ffi::OsString;
use std::path::{Component, Path, Prefix};
use std::process::ExitCode;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use clap::Parser;
use windows_service::define_windows_service;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState,
    ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{
    self, ServiceControlHandlerResult, ServiceStatusHandle,
};
use windows_service::service_dispatcher;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_ERROR_TYPE, RegisterEventSourceW,
    ReportEventW,
};
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};

use imdex_core::{config, logging::RunLogger};

use crate::{Args, watch::{self, Startup}};

const SERVICE_NAME: &str = "imdex-watch";
const WAIT_HINT: Duration = Duration::from_secs(10);

define_windows_service!(ffi_service_main, service_main);

///
/// 停止受理と終了報告を直列化する状態。
///
#[derive(Default)]
struct Control {
    /// 登録が終わったサービスの状態通知先。
    handle: Option<ServiceStatusHandle>,
    /// 状態報告が終了したか。
    stopped: bool,
}

///
/// サービスの失敗段階を示す終了値。
///
#[derive(Clone, Copy)]
#[repr(u32)]
enum Failure {
    /// 引数または管理ルートの設定。
    Configuration = 1,
    /// 作業ログの準備。
    Logging = 2,
    /// カタログの確認。
    Catalog = 3,
    /// ファイル通知の購読。
    Subscription = 4,
    /// 実行中の監視。
    Monitoring = 5,
    /// SCM との通信。
    Service = 6,
}

///
/// SCM に接続してサービス処理を呼び出す。
/// # 戻り値
/// ディスパッチャーの実行結果。
///
pub(super) fn dispatch() -> ExitCode {
    match service_dispatcher::start(SERVICE_NAME, ffi_service_main) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ERROR Windows サービスを開始できません: {err}");
            event_error(Failure::Service, &err.to_string());
            ExitCode::FAILURE
        }
    }
}

///
/// SCM が起動したスレッドで監視を実行する。
/// # 引数
/// * `_args` - SCM の追加引数。登録済みのプロセス引数を使用する。
/// # 戻り値
/// なし。失敗はイベントログへ記録する。
///
fn service_main(_args: Vec<OsString>) {
    if let Err(err) = run_service() {
        event_error(Failure::Service, &format!("{err:#}"));
    }
}

///
/// 制御受付を初期化し、監視の終了後に状態を確定する。
/// # 戻り値
/// SCM の状態登録・報告の結果。
///
fn run_service() -> Result<()> {
    /* 制御受付を先に登録し、DB やディレクトリにはまだ触れない。 */
    let control = Arc::new(Mutex::new(Control::default()));
    let stop = Arc::new(AtomicBool::new(false));
    let handler = control.clone();
    let worker_stop = stop.clone();
    let handle = service_control_handler::register(SERVICE_NAME, move |event| {
        match event {
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            ServiceControl::Stop | ServiceControl::Shutdown => {
                request_stop(&handler, &worker_stop);
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    })?;
    control.lock().map_err(|_| anyhow!("サービス状態を取得できません"))?
        .handle = Some(handle);
    let failure = Cell::new(Failure::Service);

    /* DB・監視・作業ログがすべて閉じてから SCM に終了を返す。 */
    let result = handle.set_service_status(pending(ServiceState::StartPending, 1))
        .context("サービスの初期状態を報告できません")
        .and_then(|_| run_worker(handle, &stop, &failure));
    let exit = if let Err(err) = result {
        event_error(failure.get(), &format!("{err:#}"));
        ServiceExitCode::ServiceSpecific(failure.get() as u32)
    } else {
        ServiceExitCode::Win32(0)
    };
    let mut state = control.lock()
        .map_err(|_| anyhow!("サービスの終了状態を取得できません"))?;
    state.stopped = true;
    handle.set_service_status(status(ServiceState::Stopped, exit))?;
    Ok(())
}

///
/// 停止要求を記録し、コールバック内では実際の終了処理を行わない。
/// # 引数
/// * `control` - 終了報告と直列化するサービス状態。
/// * `stop` - 監視ワーカーの停止フラグ。
/// # 戻り値
/// なし。
///
fn request_stop(control: &Mutex<Control>, stop: &AtomicBool) {
    if let Ok(state) = control.lock()
        && !state.stopped
        && !stop.swap(true, Ordering::AcqRel)
    {
        if let Some(handle) = state.handle {
            let _ = handle.set_service_status(pending(ServiceState::StopPending, 1));
        }
    }
    stop.store(true, Ordering::Release);
}

///
/// サービス実行時のパスと監視処理を初期化する。
/// # 引数
/// * `handle` - SCM の状態通知先。
/// * `stop` - SCM からの停止要求。
/// * `failure` - エラーが起きたときの処理段階。
/// # 戻り値
/// 監視の終了結果。
///
fn run_worker(
    handle: ServiceStatusHandle,
    stop: &AtomicBool,
    failure: &Cell<Failure>,
) -> Result<()> {
    /* サービス自身のプロセス引数を使い、共有ドライブに依存しない。 */
    failure.set(Failure::Configuration);
    let args = Args::try_parse()?;
    let target = args.common.target().context("サービスにはカタログの絶対パスが必要です")?;
    ensure!(args.win_service, "--win-service が必要です");
    require_local(target)?;
    let resolved = std::fs::canonicalize(target).with_context(|| {
        format!("サービスのカタログ指定を解決できません: {}", target.display())
    })?;
    require_local(&resolved)?;
    let config = config::load(Some(target))?;
    require_local(&config.root)?;
    let root = std::fs::canonicalize(&config.root).with_context(|| {
        format!("管理ルートを解決できません: {}", config.root.display())
    })?;
    require_local(&root)?;
    handle.set_service_status(pending(ServiceState::StartPending, 2))?;

    /* 確認が済んだ段階を報告し、購読後に停止要求の受付を開始する。 */
    failure.set(Failure::Logging);
    let progress = |phase| {
        let (next, state) = match phase {
            Startup::Log => (Failure::Catalog, pending(ServiceState::StartPending, 3)),
            Startup::Catalog => (Failure::Subscription, pending(ServiceState::StartPending, 4)),
            Startup::Watching => (
                Failure::Monitoring,
                status(ServiceState::Running, ServiceExitCode::Win32(0)),
            ),
        };
        failure.set(next);
        handle.set_service_status(state).context("サービスの状態を報告できません")
    };
    let mut logger = RunLogger::default();
    let result = watch::run(&root, &mut logger, stop, Some(&progress));
    if let Err(err) = &result {
        logger.error(err);
    }
    result
}

///
/// Windows に直接接続されたディスクの絶対パスを要求する。
/// # 引数
/// * `path` - 設定ファイルまたは管理ルート。
/// # 戻り値
/// ローカルディスクの絶対パスであれば Ok。
///
fn require_local(path: &Path) -> Result<()> {
    let drive = path.components().next().and_then(|component| {
        let Component::Prefix(prefix) = component else { return None };
        match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => Some(drive),
            _ => None,
        }
    });
    let drive = drive.filter(|_| path.is_absolute()).with_context(|| {
        format!("サービスにはローカルディスクの絶対パスが必要です: {}", path.display())
    })?;
    let name = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: name は終端 NUL を持つドライブ名。
    let kind = unsafe { GetDriveTypeW(name.as_ptr()) };
    ensure!(matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE),
        "サービスの管理ルートと設定はローカルディスクに置いてください: {}", path.display());
    Ok(())
}

///
/// 進行中のサービス状態を組み立てる。
/// # 引数
/// * `state` - 開始待ちまたは停止待ち。
/// * `checkpoint` - 完了済みの段階。
/// # 戻り値
/// SCM に報告する状態。
///
fn pending(state: ServiceState, checkpoint: u32) -> ServiceStatus {
    ServiceStatus {
        checkpoint,
        wait_hint: WAIT_HINT,
        ..status(state, ServiceExitCode::Win32(0))
    }
}

///
/// SCM に報告する基本状態を組み立てる。
/// # 引数
/// * `state` - 現在のサービス状態。
/// * `exit_code` - 終了情報。
/// # 戻り値
/// SCM に渡すサービス状態。
///
fn status(state: ServiceState, exit_code: ServiceExitCode) -> ServiceStatus {
    let controls_accepted = if state == ServiceState::Running {
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
    } else {
        ServiceControlAccept::empty()
    };
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted,
        exit_code,
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    }
}

///
/// サービスの失敗を Application イベントログへ記録する。
/// # 引数
/// * `failure` - 失敗した段階。
/// * `detail` - エラー診断。
/// # 戻り値
/// なし。SCM の終了情報は別に報告する。
///
fn event_error(failure: Failure, detail: &str) {
    let source: Vec<_> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let message: Vec<_> = format!("imdex-watch ({}): {detail}", failure as u32)
        .encode_utf16().map(|c| if c == 0 { 0xfffd } else { c })
        .take(30000).chain([0]).collect();
    // SAFETY: 文字列は終端 NUL を持ち、登録されたハンドルは最後に解放する。
    unsafe {
        let handle = RegisterEventSourceW(ptr::null(), source.as_ptr());
        if !handle.is_null() {
            ReportEventW(handle, EVENTLOG_ERROR_TYPE, 0, 0x1100 + failure as u32,
                ptr::null_mut(), 1, 0, [message.as_ptr()].as_ptr(), ptr::null());
            DeregisterEventSource(handle);
        }
    }
}
