/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 対象ファイルの判定やデータベースなどの共通処理を扱う。
//!

#[cfg(feature = "cli")]
pub mod cli;
#[cfg(feature = "config")]
pub mod config;
#[cfg(feature = "db")]
pub mod db;
pub mod embedding_profile;
#[cfg(feature = "db")]
pub mod file_state;
#[cfg(feature = "logging")]
pub mod logging;
pub mod path_output;
#[cfg(feature = "db")]
pub mod photo;
#[cfg(feature = "db")]
pub mod reconcile;
