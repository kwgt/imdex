/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 固定リビジョンに対応するモデルファイルの取得とキャッシュを扱う。
//!

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
use reqwest::blocking::Client;
use tempfile::NamedTempFile;

use crate::Profile;

///
/// 一つのモデルのキャッシュと、取得時に再利用するクライアント。
///
pub(super) struct ModelCache<'a> {
    /// キャッシュと取得 URL に共通するプロファイル。
    profile: &'a Profile,
    /// プロファイルに対応するスナップショットのパス。
    root: PathBuf,
    /// ファイルが不足しているときに初期化する HTTP クライアント。
    client: Option<Client>,
}

impl<'a> ModelCache<'a> {
    ///
    /// モデルの固定リビジョンに対応する保存先を決める。
    /// # 概要
    /// 環境変数を優先し、未指定なら OS のキャッシュに保存する。
    /// # 引数
    /// * `profile` - 読み込むモデル情報。
    /// # 戻り値
    /// キャッシュの参照、または保存先を決められない場合のエラー。
    ///
    pub(super) fn new(profile: &'a Profile) -> Result<Self> {
        /*
         * 既存のキャッシュ位置の優先順位をそのまま使う。
         */
        let cache = env::var_os("HF_HUB_CACHE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("HF_HOME")
                    .filter(|value| !value.is_empty())
                    .map(|value| PathBuf::from(value).join("hub"))
            })
            .or_else(|| {
                BaseDirs::new().map(|dirs| {
                    dirs.cache_dir().join("imdex").join("huggingface")
                        .join("hub")
                })
            })
            .with_context(|| format!(
                "モデル {} @ {} のキャッシュ先を HF_HUB_CACHE で指定してください",
                profile.model_id, profile.revision,
            ))?;
        let root = cache
            .join(format!("models--{}", profile.model_id.replace('/', "--")))
            .join("snapshots")
            .join(profile.revision.as_ref());
        Ok(Self { profile, root, client: None })
    }

    ///
    /// キャッシュ済みのファイルを読み、不在の場合は Hub から取得する。
    /// # 概要
    /// 読み取り権限などのエラーは取得処理に進めず、その原因を返す。
    /// # 引数
    /// * `name` - モデルリポジトリ内の固定の相対パス。
    /// # 戻り値
    /// ファイルの内容、または読み取り・取得のエラー。
    ///
    pub(super) fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        let path = self.root.join(name);
        let profile = self.profile;
        let read = || fs::read(&path).with_context(|| format!(
            "モデル {} @ {} のファイルを読み込めません: {}",
            profile.model_id, profile.revision, path.display(),
        ));

        /*
         * 必要なファイルがキャッシュにあれば通信せずに返す。
         */
        match read() {
            Err(err) if err.downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == ErrorKind::NotFound) => {}
            result => return result,
        }

        /*
         * 不足ファイルだけを同じコミットから補う。
         */
        let mut download = || -> Result<()> {
            let client = match &mut self.client {
                Some(client) => client,
                slot @ None => slot.insert(Client::builder()
                    .https_only(true)
                    .connect_timeout(Duration::from_secs(15))
                    .timeout(Duration::from_secs(1800))
                    .build()?),
            };
            let url = format!("https://huggingface.co/{}/resolve/{}/{name}",
                profile.model_id, profile.revision);
            log::info!("Embedding モデルを取得: {} @ {} / {name}",
                profile.model_id, profile.revision);
            download_file(client, &url, &path)
        };
        download().with_context(|| format!(
            "モデル {} @ {} のファイルを取得できません: {}",
            profile.model_id, profile.revision, path.display(),
        ))?;
        read()
    }
}

///
/// ファイルを一時ファイルへ取得し、転送完了後に公開する。
/// # 概要
/// 同じディレクトリで名前を移し、並行実行から部分ファイルを隠す。
/// # 引数
/// * `client` - 取得に使う HTTP クライアント。
/// * `url` - 固定リビジョンのファイル URL。
/// * `path` - キャッシュの保存先。
/// # 戻り値
/// 正常に公開できれば Ok。
///
fn download_file(client: &Client, url: &str, path: &Path) -> Result<()> {
    /*
     * 保存先と同じディレクトリで転送を完了する。
     */
    let parent = path.parent().context("キャッシュの親ディレクトリがありません")?;
    fs::create_dir_all(parent)?;
    let mut stage = NamedTempFile::new_in(parent)?;
    let mut response = client.get(url).send()?.error_for_status()?;
    ensure!(response.status() == reqwest::StatusCode::OK,
        "モデルファイルの取得で予期しない HTTP 状態: {}", response.status());
    let copied = response.copy_to(stage.as_file_mut())?;
    ensure!(copied > 0, "取得したモデルファイルが空です");
    stage.as_file().sync_all()?;

    /*
     * 別の実行が公開したファイルを使い、リンク切れなら取得結果で補う。
     */
    match stage.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(err) if err.error.kind() == ErrorKind::AlreadyExists => {
            match fs::metadata(path) {
                Ok(_) => Ok(()),
                Err(missing) if missing.kind() == ErrorKind::NotFound => {
                    err.file.persist(path)?;
                    Ok(())
                }
                Err(err) => Err(err.into()),
            }
        }
        Err(err) => Err(err.into()),
    }
}

///
/// 転送完了時だけキャッシュを公開し、公開後は通信なしで読めることを確認する。
/// # 注記
/// ローカル HTTP サーバーで完全な応答と途中で閉じた応答を返す。
/// # 戻り値
/// テストの実行結果。
///
#[test]
fn publishes_only_complete_downloads_and_reuses_cache() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::thread;

    /*
     * 完了する取得と中断される取得を同じ手順で実行する。
     */
    let dir = tempfile::tempdir()?;
    let client = Client::builder().no_proxy()
        .timeout(Duration::from_secs(5)).build()?;
    for (name, advertised_size) in [("complete", 4), ("partial", 8)] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let url = format!("http://{}/model", listener.local_addr()?);
        let path = dir.path().join(name);
        thread::scope(|scope| -> Result<()> {
            let response = scope.spawn(move || -> Result<()> {
                let (mut stream, _) = listener.accept()?;
                let mut request = BufReader::new(&stream);
                loop {
                    let mut line = String::new();
                    if request.read_line(&mut line)? == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\
                    Content-Length: {advertised_size}\r\n\r\nfile")?;
                Ok(())
            });
            let downloaded = download_file(&client, &url, &path);
            response.join().expect("HTTP 応答スレッド")?;
            assert_eq!(
                downloaded.is_ok(), name == "complete", "{downloaded:?}",
            );
            assert_eq!(path.is_file(), name == "complete");
            Ok(())
        })?;
    }

    /*
     * キャッシュ済みのファイルは取得クライアントなしで読み込む。
     */
    let mut cache = ModelCache { profile: &crate::IMAGE,
        root: dir.path().to_owned(), client: None };
    assert_eq!(cache.read("complete")?, b"file");
    assert!(cache.client.is_none());
    assert!(cache.read(".").is_err());
    assert!(cache.client.is_none());
    Ok(())
}
