# Windows 監視サービスの検証手順

## Windows x64 の候補版をビルドする

Windows の PowerShell で imdex の共有作業ツリーへ移動し、次のブロックを実行する。Rust の MSVC ツールチェーン、Visual Studio の C++ ビルドツール、Windows SDK を使う。 [Rustup の MSVC 前提条件](https://rust-lang.github.io/rustup/devel/installation/windows-msvc.html)

```powershell
& {
    $target = 'x86_64-pc-windows-msvc';
    $out = 'target/op5-ms2-validation/windows';
    cargo build --locked --target $target --target-dir $out -p imdex-watch --bin imdex-watch;
    if ($LASTEXITCODE -ne 0) { throw 'imdex-watch build failed.'; };
    cargo build --locked --target $target --target-dir $out -p imdex --bin imdex;
    if ($LASTEXITCODE -ne 0) { throw 'imdex build failed.'; };
    cargo build --locked --target $target --target-dir $out -p imdex-watch --example service_test_catalog;
    if ($LASTEXITCODE -ne 0) { throw 'Test helper build failed.'; };
};
```

## 自動試験

同名の登録済みサービスがない Windows PC で、管理者 PowerShell を開いて共有作業ツリーのルートへ移動する。次のコマンドをそのまま実行し、入力欄に JPEG が3枚以上あるフォルダーの絶対パスを貼り付ける。入力画像は共有フォルダーからも読み取れる。

```powershell
& .\scripts\test-windows-watch.ps1;
```

スクリプトは前節のビルド出力を使い、Windows ローカルの NTFS 上の一時フォルダーに試行専用カタログを作る。管理者が試験サービスを登録し、サービス自体は `NT AUTHORITY\LocalService` で動作する。Application イベントソースの事前登録は不要。版、ケース別の合否、DB 状態、監視ログ、起動診断は、表示された `Evidence:` のフォルダーに保存される。

| ID | 実行方法と確認する証跡 |
| --- | --- |
| W01 | 自動。空白と日本語を含むローカルパスで `Running`、初回再照合ログ、現存3件を確認する。引数省略・相対パスの失敗は別記録に残す。 |
| W02 | 自動で停止中の追加・変更・削除と再起動後の反映を確認する。初回再照合中に追加した JPEG の反映も確認する。 |
| W03 | 自動で通常監視からの停止と再起動を確認する。初回再照合中に停止し、再起動すると差分が反映されることも確認する。 |
| W04 | 自動。監視中の追加・内容変更・削除に対応する現存・世代を確認する。 |
| W05 | 自動。ファイルの改名と移動で ID・世代・理由付きスキップを維持し、製品 CLI の一覧とタグ検索が新しいパスを返す。 |
| W06 | 自動。複数画像を含むディレクトリの改名・別フォルダへの移動と、ファイル名の大小文字だけの改名を確認する。各画像の ID・世代と、製品 CLI が返すパスの綴りを照合する。 |
| W07 | 自動。単一の Windows API 呼び出しで既存ファイルを置換し、旧移動先の欠落と移動元の ID・世代の維持を確認する。置換の判定に失敗した場合も操作後の DB と監視ログを回収する。別の画像の内容変更では世代進行と旧スキップの無効化を確認する。 |
| W08 | 自動で管理ルート外への移動・欠落・同名再追加の新 ID と旧設定の無効を確認する。曖昧・片側・同時の移動、通知欠落・受信キュー超過相当は固定通知の Linux 検証と照合する。 |
| W09 | Linux の固定応答試験の結果を照合する。更新・補間の応答が返る前の世代変更・削除や、現行世代へのスキップ設定が保存結果に与える影響を確認する。 |
| W10 | 自動。設定不在、設定ファイルの読取権限不足、DB 不在・不適合、ログ作成失敗について、SCM の終了情報と Application イベントの ID・対象パスを確認する。 |
| W11 | 自動。管理ルート内のジャンクションが指すルート外画像が初回再照合で登録されないことを確認する。 |
| W12 | 自動。試験で登録したサービスを停止・解除し、ケース別 JSON、イベント、監視ログを回収する。 |

## 標準ユーザーでの対話起動

管理者側の試験が終わったら、標準ユーザーの PowerShell で共有作業ツリーのルートに移動し、次のコマンドをそのまま実行する。入力するのは、管理者側の試験が表示した `Evidence:` のフォルダー。標準ユーザーには専用カタログと結果フォルダーの読み書きに必要な権限があることを確認する。

```powershell
& .\scripts\test-windows-watch-interactive.ps1;
```

起動と初回再照合後の監視開始を確認し、起動したプロセスを終了する。結果と監視ログは指定した `Evidence:` フォルダーに保存される。

## 返却するファイル

管理者側と標準ユーザー側の証跡は、最初に表示された `Evidence:` フォルダーに保存される。試験が終わったら、そのフォルダーを丸ごとエージェントが読める共有先へコピーする。途中で失敗した場合も同じフォルダーを返却する。
