/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! SQLite 接続への sqlite-vec の登録を扱う。
//!

use std::ffi::{CStr, c_char, c_int};
use std::ptr;

use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, ffi};

///
/// 既存の SQLite 接続に静的 sqlite-vec を登録する。
/// # 引数
/// * `connection` - ベクトル検索専用の接続。
/// # 戻り値
/// 登録の成功、または SQLite の診断。
///
pub fn register_vec(connection: &Connection) -> Result<()> {
    type Init = unsafe extern "C" fn(
        *mut ffi::sqlite3,
        *mut *mut c_char,
        *const ffi::sqlite3_api_routines,
    ) -> c_int;

    let mut message = ptr::null_mut();
    // sqlite-vec 0.1.9 の C 側のシグネチャを使用する。SQLITE_CORE
    // ビルドなので API テーブルを渡す必要がない。接続は呼出中有効。
    let rc = unsafe {
        let init: Init =
            std::mem::transmute(sqlite_vec::sqlite3_vec_init as *const ());
        init(connection.handle(), &mut message, ptr::null())
    };
    if !message.is_null() {
        // 拡張が sqlite3_mprintf で確保したメッセージを SQLite へ返す。
        let reason = unsafe {
            let reason = CStr::from_ptr(message).to_string_lossy().into_owned();
            ffi::sqlite3_free(message.cast());
            reason
        };
        bail!("sqlite-vec を登録できません: {reason}");
    }
    ensure!(
        rc == ffi::SQLITE_OK,
        "sqlite-vec を登録できません: SQLite {rc}"
    );
    Ok(())
}
