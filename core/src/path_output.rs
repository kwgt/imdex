/*
 * Photo image meta database
 *
 *  Copyright (C) 2026 Hiroshi KUWAGATA <kgt9221@gmail.com>
 */
//!
//! CLI の結果と診断に使うパスの表示形式を整える。
//!

use std::borrow::Cow;
use std::path::Path;

///
/// CLI の出力用に絶対パスを表示する。
/// # 引数
/// * `path` - 出力するパス。
/// # 戻り値
/// Windows の拡張ドライブパスと拡張 UNC パスは通常形式にしたバイト列。
///
pub fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if cfg!(windows) {
        return windows_path_bytes(bytes);
    }
    Cow::Borrowed(bytes)
}

///
/// CLI 診断に含まれる Windows の拡張パスを通常形式にする。
/// # 引数
/// * `message` - 標準エラーへ表示する診断文。
/// # 戻り値
/// パスの接頭辞を整えた診断文。
///
pub fn diagnostic(message: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        return windows_diagnostic(message);
    }
    Cow::Borrowed(message)
}

///
/// Windows パスの表示バイト列を返す。
/// # 引数
/// * `path` - パスのエンコード済みバイト列。
/// # 戻り値
/// ドライブまたは UNC の拡張パスを通常形式にしたバイト列。
///
fn windows_path_bytes(path: &[u8]) -> Cow<'_, [u8]> {
    match standard_prefix(path, false) {
        Some(("", rest)) => Cow::Borrowed(rest),
        Some((prefix, rest)) => Cow::Owned([prefix.as_bytes(), rest].concat()),
        None => Cow::Borrowed(path),
    }
}

///
/// 診断文中の Windows パスを通常形式にする。
/// # 引数
/// * `message` - Display または Debug 形式のパスを含み得る診断文。
/// # 戻り値
/// パスのエスケープ形式を維持して接頭辞を整えた診断文。
///
fn windows_diagnostic(message: &str) -> Cow<'_, str> {
    let bytes = message.as_bytes();
    let mut output = None;
    let mut cursor = 0;

    /*
     * パスの接頭辞だけを置き換え、診断の残りをそのまま引き継ぐ。
     */
    for (start, _) in message.match_indices('\\') {
        if start < cursor || (start > 0 && bytes[start - 1] == b'\\') {
            continue;
        }
        let suffix = &bytes[start..];
        if let Some((prefix, rest)) = standard_prefix(suffix, true)
            .or_else(|| standard_prefix(suffix, false))
        {
            let converted = output.get_or_insert_with(String::new);
            converted.push_str(&message[cursor..start]);
            converted.push_str(prefix);
            cursor = bytes.len() - rest.len();
        }
    }
    match output {
        Some(mut converted) => {
            converted.push_str(&message[cursor..]);
            Cow::Owned(converted)
        }
        None => Cow::Borrowed(message),
    }
}

///
/// 拡張パスから通常形式に必要な接頭辞と残りの部分を求める。
/// # 引数
/// * `path` - パスから始まるバイト列。
/// * `escaped` - Debug 形式でバックスラッシュが二重になっているか。
/// # 戻り値
/// 変換できる場合は表示用の接頭辞と残りの部分。
///
fn standard_prefix(path: &[u8], escaped: bool) -> Option<(&'static str, &[u8])> {
    let (verbatim, separator, unc) = if escaped {
        (br"\\\\?\\".as_slice(), br"\\".as_slice(), r"\\\\")
    } else {
        (br"\\?\".as_slice(), br"\".as_slice(), r"\\")
    };
    let path = path.strip_prefix(verbatim)?;
    match path {
        [drive, b':', rest @ ..]
            if drive.is_ascii_alphabetic() && rest.starts_with(separator) =>
        {
            Some(("", path))
        }
        [b'U' | b'u', b'N' | b'n', b'C' | b'c', rest @ ..] => {
            Some((unc, rest.strip_prefix(separator)?))
        }
        _ => None,
    }
}

///
/// 拡張ドライブパスと拡張 UNC パスの表示形式を確認する。
/// # 注記
/// 通常形式のパスと拡張ボリュームパスも比較する。
/// # 戻り値
/// なし。
///
#[test]
fn displays_windows_paths_in_standard_form() {
    let cases = [
        (r"\\?\C:\写真\config.toml".as_bytes(),
            r"C:\写真\config.toml".as_bytes()),
        (br"\\?\d:\", br"d:\"),
        (br"\\?\UNC\server\share\config.toml", br"\\server\share\config.toml"),
        (br"\\?\unc\server\share", br"\\server\share"),
    ];
    for (path, expected) in cases {
        assert_eq!(windows_path_bytes(path).as_ref(), expected);
    }
    for path in [
        br"C:\imdex\config.toml".as_slice(),
        br"\\server\share\config.toml",
        br"\\?\Volume{00000000-0000-0000-0000-000000000000}\config.toml",
    ] {
        assert_eq!(windows_path_bytes(path).as_ref(), path);
    }
}

///
/// 診断に含まれる複数のパスを変換できることを確認する。
/// # 注記
/// 通常の埋め込みと Debug 形式の両方を比較する。
/// # 戻り値
/// なし。
///
#[test]
fn only_changes_path_prefixes_in_diagnostics() {
    let message = r#"DB: \\?\C:\写真\db: 対象 "\\\\?\\UNC\\host\\share\\画像"
出力先: \\?\Volume{00000000-0000-0000-0000-000000000000}\dir"#;
    let expected = r#"DB: C:\写真\db: 対象 "\\\\host\\share\\画像"
出力先: \\?\Volume{00000000-0000-0000-0000-000000000000}\dir"#;
    assert_eq!(windows_diagnostic(message), expected);
    assert_eq!(windows_diagnostic(r"既存パス: \\host\share"),
        r"既存パス: \\host\share");
}
