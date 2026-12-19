# `imdex-watch` のサービス設定

写真フォルダーを `imdex init` で初期化し、`imdex scan` を済ませてから設定します。監視は写真の追加・変更・改名・削除をカタログに反映します。追加・変更された写真のメタ情報は、次に `imdex update` を実行したときに取得します。

## Windows

管理者としてコマンドプロンプトを開きます。以下は `C:\imdex\bin` に実行ファイルを置き、`C:\imdex\photos` を監視する例です。実行ファイルと写真フォルダーには、Windows のローカルディスク上の絶対パスを指定します。

サービスを実行する `LocalService` に、実行ファイルと写真を読み取る権限、および写真フォルダー内の `.imdex` を更新する権限を付与します。親ディレクトリにもアクセスできることを確認してください。 [Windows サービスのカタログ指定](CONFIG_SPECS.md#12-windows-サービスのカタログ指定)

```bat
icacls "C:\imdex\bin\imdex-watch.exe" /grant "*S-1-5-19:RX"
icacls "C:\imdex\photos" /grant "*S-1-5-19:(OI)(CI)RX"
icacls "C:\imdex\photos\.imdex" /grant "*S-1-5-19:(OI)(CI)M"
sc.exe create imdex-watch binPath= "\"C:\imdex\bin\imdex-watch.exe\" --win-service \"C:\imdex\photos\"" start= auto obj= "NT AUTHORITY\LocalService"
sc.exe start imdex-watch
sc.exe query imdex-watch
```

状態が `RUNNING` になったことを確認します。起動時の再照合が完了したかは、写真フォルダー内の `.imdex/log/log_rCURRENT.txt` で `imdex-watch` の行を探して確認できます。 [Windows サービスの CLI 仕様](CLI_SPECS.md#windows-サービスでの監視)

## Linux（systemd）

`imdex-watch` をフォアグラウンドで起動するコマンドを `ExecStart=` に指定します。以下を `/etc/systemd/system/imdex-watch.service` に保存し、`alice`、実行ファイル、写真フォルダーを環境に合わせて変更します。実行ユーザーには写真の読み取り権限と `.imdex` の更新権限が必要です。 [systemd のユニット設定](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html)

```ini
[Unit]
Description=imdex photo directory watcher
RequiresMountsFor=/srv/photos

[Service]
Type=exec
User=alice
ExecStart=/usr/local/bin/imdex-watch /srv/photos
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now imdex-watch.service
systemctl status imdex-watch.service
```
