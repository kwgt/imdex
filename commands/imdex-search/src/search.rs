/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! 検索条件の検査と、現行世代の画像の検索を行う。
//!

use std::collections::BTreeSet;
use std::fs;
use std::path::{self, Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};

use imdex_core::config::Config;
use imdex_core::db::{self, PathFormat};

use crate::Args;
use crate::vector::{self, Query};

const LIVE: &str = "file_state AS f JOIN image_metadata AS m \
    ON f.file_id = m.file_id AND f.generation = m.source_generation";

///
/// 検査済みの検索条件。
///
pub(super) struct Search<'a> {
    ///
    /// 全一致させるタグ。
    ///
    tags: BTreeSet<&'a str>,
    ///
    /// 撮影日の下限と上限。
    ///
    dates: (Option<&'a str>, Option<&'a str>),
    ///
    /// 登録地名に適用する正規表現。
    ///
    place: Option<Regex>,
    ///
    /// 近傍検索の基準写真と半径。
    ///
    near: Option<(Reference, f64)>,
    ///
    /// リテラル全文検索の検索語。
    ///
    text: Option<&'a str>,
    ///
    /// 最大取得件数。
    ///
    limit: Option<usize>,
}

///
/// 写真起点の近傍検索で使用する基準写真。
///
enum Reference {
    ///
    /// DB に登録された正のファイル ID。
    ///
    Id(i64),
    ///
    /// 実行時の作業ディレクトリを基準とするパス。
    ///
    Path(PathBuf),
}

impl<'a> Search<'a> {
    ///
    /// CLI の検索条件を検査する。
    /// # 概要
    /// DB を開く前に判定できる引数エラーを検出する。
    /// # 引数
    /// * `args` - CLI の解析結果。
    /// # 戻り値
    /// 検査済みの条件、または引数の誤り。
    ///
    pub(super) fn parse(args: &'a Args) -> Result<Self> {
        /*
         * 日付と全文検索の検査
         */
        let dates = (args.date_from.as_deref(), args.date_to.as_deref());
        for (flag, value) in [("--date-from", dates.0), ("--date-to", dates.1)]
        {
            if let Some(date) = value {
                ensure!(
                    valid_date(date),
                    "{flag} には YYYY-MM-DD 形式の有効な日付を指定してください"
                );
            }
        }
        if let (Some(from), Some(to)) = dates {
            ensure!(from <= to, "撮影日の下限は上限以前を指定してください");
        }
        let text = args.query.as_deref().filter(|_| args.full_text);
        ensure!(text != Some(""), "--full-text に空文字列は指定できません");
        ensure!(
            !args.semantic || args.query.as_deref() != Some(""),
            "--semantic に空文字列は指定できません"
        );

        /*
         * 地名と近傍の条件を検索用に変換
         */
        let place = args
            .place
            .as_deref()
            .map(Regex::new)
            .transpose()
            .context("--place の正規表現が不正です")?;
        let near = args
            .near_photo
            .first()
            .map(|photo| {
                let radius = args.radius().context(
                    "--near-photo の半径には正の有限実数を指定してください",
                )?;
                let reference = Reference::parse(Path::new(photo))?;
                Ok::<_, anyhow::Error>((reference, radius))
            })
            .transpose()?;
        Ok(Self {
            tags: args.tag.iter().map(String::as_str).collect(),
            dates,
            place,
            near,
            text,
            limit: args.limit.map(|limit| limit.get()),
        })
    }

    ///
    /// 同じ DB スナップショットで全検索条件を適用する。
    /// # 概要
    /// DB に保存されたパスの順序で照合し、出力するパスを取り出す。
    /// # 引数
    /// * `config` - 管理ルートと解決済みの設定。
    /// * `query` - 意味・画像類似検索の入力。
    /// # 戻り値
    /// 画像の絶対パス、または DB・検索の失敗。
    ///
    pub(super) fn execute(
        &self,
        config: &Config,
        query: Option<Query<'_>>,
    ) -> Result<Vec<PathBuf>> {
        /*
         * カタログと近傍の基準を同じトランザクションで確認
         */
        let root = &config.root;
        let mut connection = db::open_read_only(root)?;
        if query.is_some() {
            vector::register(&connection)?;
        }
        let transaction = connection.transaction()?;
        let format = PathFormat::read(&transaction)?;
        check_schema(&transaction)?;
        if let Some(query) = query {
            query.check(&transaction, config)?;
        }
        let output_root = fs::canonicalize(root).with_context(|| {
            format!("管理ルートを解決できません: {}", root.display())
        })?;
        let center = self
            .near
            .as_ref()
            .map(|(reference, radius)| {
                reference
                    .lookup(&transaction, format, root)
                    .map(|(id, lat, lon)| (id, lat, lon, *radius))
            })
            .transpose()?;

        /*
         * SQL の条件に続けて地名・距離を照合
         */
        let (sql, values) = self.query();
        let mut statement = transaction
            .prepare(&sql)
            .context("検索 SQL を準備できません")?;
        let mut rows = statement.query(params_from_iter(values))?;
        let mut candidates = Vec::new();
        while let Some(row) = rows.next()? {
            if let Some(pattern) = &self.place {
                let place = row.get::<_, Option<String>>(2)?;
                if !place
                    .as_deref()
                    .is_some_and(|value| pattern.is_match(value))
                {
                    continue;
                }
            }
            if let Some((anchor, lat, lon, radius)) = center {
                let id: i64 = row.get(0)?;
                let candidate = (row.get(3)?, row.get(4)?);
                if id == anchor || !within_radius((lat, lon), candidate, radius)
                {
                    continue;
                }
            }
            candidates.push((row.get(0)?, row.get(1)?));
            if query.is_none() && self.limit == Some(candidates.len()) {
                break;
            }
        }
        drop(rows);
        drop(statement);

        /*
         * ベクトル検索だけ順位を付け、出力パスへ変換する。
         */
        let paths = match query {
            Some(query) => {
                let embedding = query.embed()?;
                query.rank(&transaction, &embedding, candidates, self.limit)?
            }
            None => candidates.into_iter().map(|(_, path)| path).collect(),
        };
        paths
            .into_iter()
            .map(|path| format.decode(&path).map(|path| output_root.join(path)))
            .collect()
    }

    ///
    /// SQL の構造とバインド値を組み立てる。
    /// # 概要
    /// タグ、日付、全文の値をプレースホルダーに割り当てる。
    /// # 戻り値
    /// SQL とプレースホルダー順の検索値。
    ///
    fn query(&self) -> (String, Vec<Value>) {
        let mut sql = format!(
            "SELECT f.file_id, f.relative_path, m.place_name, m.latitude, m.longitude \
             FROM {LIVE} WHERE f.present = 1"
        );
        let mut values = Vec::new();

        /*
         * 全タグ一致を、種別違いの同じタグを数えずに判定
         */
        if !self.tags.is_empty() {
            let tags =
                std::iter::repeat_n("?", self.tags.len()).collect::<Vec<_>>();
            sql.push_str(&format!(
                " AND f.file_id IN (SELECT file_id FROM image_tags \
                 WHERE tag IN ({}) GROUP BY file_id HAVING COUNT(DISTINCT tag) = ?)",
                tags.join(", ")
            ));
            values.extend(
                self.tags.iter().map(|&tag| Value::Text(tag.to_owned())),
            );
            values.push(Value::Integer(self.tags.len() as i64));
        }

        /*
         * 撮影日の境界とリテラル全文検索
         */
        if let Some(from) = self.dates.0 {
            sql.push_str(" AND m.captured_local >= ?");
            values.push(Value::Text(from.to_owned()));
        }
        if let Some(to) = self.dates.1 {
            sql.push_str(" AND m.captured_local < ?");
            // 保存形式では指定日の時刻が T00 以上 T24 未満になる。
            values.push(Value::Text(format!("{to}T24:00:00")));
        }
        if let Some(text) = self.text {
            if text.chars().count() <= 2 {
                sql.push_str(" AND instr(m.summary, ?) > 0");
                values.push(Value::Text(text.to_owned()));
            } else {
                sql.push_str(
                    " AND f.file_id IN (SELECT rowid FROM summary_fts WHERE summary_fts MATCH ?)"
                );
                values.push(Value::Text(format!(
                    "\"{}\"",
                    text.replace('"', "\"\"")
                )));
            }
        }
        sql.push_str(" ORDER BY f.relative_path");
        (sql, values)
    }
}

impl Reference {
    ///
    /// 基準写真の ID 指定とパス指定を識別する。
    /// # 引数
    /// * `value` - CLI の基準写真指定。
    /// # 戻り値
    /// ID またはパス。無効な ID 指定の場合はエラー。
    ///
    fn parse(value: &Path) -> Result<Self> {
        if let Some(id) = value
            .as_os_str()
            .to_str()
            .and_then(|text| text.strip_prefix("id:"))
        {
            ensure!(
                !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()),
                "--near-photo のファイル ID は正の整数を指定してください"
            );
            let id = id.parse::<i64>().ok().filter(|&id| id > 0).context(
                "--near-photo のファイル ID は正の整数を指定してください",
            )?;
            return Ok(Self::Id(id));
        }
        ensure!(
            !value.as_os_str().is_empty(),
            "--near-photo に基準写真を指定してください"
        );
        Ok(Self::Path(value.to_owned()))
    }

    ///
    /// 現存する基準写真の現行 GPS 座標を取得する。
    /// # 概要
    /// 写真パスは CWD から解決し、管理ルートからの相対パスで照合する。
    /// # 引数
    /// * `connection` - 読取スナップショット。
    /// * `format` - カタログの相対パス形式。
    /// * `root` - 管理ルート。
    /// # 戻り値
    /// ファイル ID、緯度、経度。
    ///
    fn lookup(
        &self,
        connection: &Connection,
        format: PathFormat,
        root: &Path,
    ) -> Result<(i64, f64, f64)> {
        /*
         * ID または相対パスを検索値に変換
         */
        let (column, value) = match self {
            Self::Id(id) => ("f.file_id", Value::Integer(*id)),
            Self::Path(path) => {
                let absolute = normalized(&path::absolute(path)?);
                let root = normalized(root);
                let relative = absolute
                    .strip_prefix(root)
                    .context("基準写真が管理ルート内にありません")?;
                ("f.relative_path", Value::Blob(format.encode(relative)?))
            }
        };
        /*
         * 同じスナップショットの現行座標を確認
         */
        let sql = format!(
            "SELECT f.file_id, m.latitude, m.longitude FROM {LIVE} \
             WHERE f.present = 1 AND {column} = ? \
             AND m.latitude IS NOT NULL AND m.longitude IS NOT NULL"
        );
        connection
            .query_row(&sql, params![value], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?
            .context("基準写真の現行 GPS 座標が登録されていません")
    }
}

///
/// MS2 で使うテーブルと全文索引を確認する。
/// # 引数
/// * `connection` - 読取スナップショット。
/// # 戻り値
/// 必須テーブルまたは FTS5 の欠損時にエラー。
///
fn check_schema(connection: &Connection) -> Result<()> {
    for name in ["file_state", "image_metadata", "image_tags", "summary_fts"] {
        let exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?)",
            [name],
            |row| row.get(0),
        )?;
        ensure!(exists, "DB に必須テーブルがありません: {name}");
    }
    connection
        .prepare("SELECT rowid FROM summary_fts WHERE summary_fts MATCH ?")
        .context("DB の FTS5 全文索引を利用できません")?;
    Ok(())
}

///
/// YYYY-MM-DD 形式の暦日を検査する。
/// # 引数
/// * `date` - CLI で指定した日付。
/// # 戻り値
/// 有効な暦日なら真。
///
fn valid_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Some((year, month, day)) = date.get(..4).and_then(|year| {
        let month = date.get(5..7)?;
        let day = date.get(8..)?;
        [year, month, day]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| (year, month, day))
    }) else {
        return false;
    };
    let (year, month, day) = (
        year.parse::<u16>().unwrap_or(0),
        month.parse::<u8>().unwrap_or(0),
        day.parse::<u8>().unwrap_or(0),
    );
    let days = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    year > 0 && (1..=days).contains(&day)
}

///
/// 絶対パスのドット要素を解決する。
/// # 引数
/// * `path` - 比較に使用する絶対パス。
/// # 戻り値
/// ファイルの存在を調べずにドット要素を解決したパス。
///
fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            _ => result.push(part.as_os_str()),
        }
    }
    result
}

///
/// Haversine 式で候補写真が指定半径に入るか確認する。
/// # 引数
/// * `center` - 基準写真の緯度と経度。
/// * `candidate` - 候補写真の緯度と経度。
/// * `radius` - 半径（km）。
/// # 戻り値
/// 候補に GPS 座標があり、指定半径以内なら真。
///
fn within_radius(
    center: (f64, f64),
    candidate: (Option<f64>, Option<f64>),
    radius: f64,
) -> bool {
    let (Some(lat), Some(lon)) = candidate else {
        return false;
    };
    let lat_delta = ((lat - center.0).to_radians() / 2.0).sin().powi(2);
    let lon_delta = ((lon - center.1).to_radians() / 2.0).sin().powi(2);
    let term = lat_delta
        + center.0.to_radians().cos() * lat.to_radians().cos() * lon_delta;
    6371.0088 * 2.0 * term.clamp(0.0, 1.0).sqrt().asin() <= radius
}
