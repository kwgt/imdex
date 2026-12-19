# コマンドライン仕様書

## 1. コマンド

手動操作は `imdex` のサブコマンドで実行する。監視は独立した `imdex-watch` で起動する。旧手動5コマンドの互換実行ファイルは提供しない。

| コマンド | 起動方法と処理 |
| --- | --- |
| `imdex init` | 手動。指定した画像ディレクトリを管理ルートとして設定し、作業領域と初期化済みの DB を用意する。 |
| `imdex scan` | 手動。初期化済みの管理ルートを走査し、対象画像のファイル状態を登録・再照合する。 |
| `imdex-watch` | サービスから起動する常駐プロセス。DB の初期化後に開始し、対象ルートの変更を反映する。 |
| `imdex update` | 手動。初期化済みの DB で要処理の現行世代を選び、メタ情報の抽出・索引更新・削除の後処理を行う。地名のみが再試行待ちの対象は地名を更新する。 |
| `imdex image` | 手動。画像を管理する。更新・補間のスキップは配下の `skip` で設定・一覧表示・解除する。 |
| `imdex enrich` | 手動。登録済みの現行世代から物体情報が未取得の画像を選び、物体リストを再取得する。 |
| `imdex search` | 手動。検索条件に応じ、初期化・登録済みの DB から対象画像パスを出力する。 |

## 2. 共通のオプションとカタログ指定

```text
imdex [COMMON-OPTIONS] <scan|update|enrich|search> [OPTIONS] [TARGET-DIR-OR-CONFIG]
imdex [COMMON-OPTIONS] image [OPTIONS] <COMMAND>
imdex-watch [OPTIONS] [TARGET-DIR-OR-CONFIG]
```

| 位置引数 | 共通設定 | 管理ルート |
| --- | --- | --- |
| 省略 | `IMDEX_CONFIG` が設定されていればそのファイル。未設定なら OS の既定位置。 | 共通設定の `catalog.root`。 |
| 既存ディレクトリ | 省略時と同じ。 | 指定したディレクトリ。 |
| 既存の通常ファイル | 指定したファイル。拡張子を問わず TOML として読み込む。 | 指定したファイルの `catalog.root`。 |
| 存在しないパス、アクセスできないパス、その他の種類 | パスと理由を標準エラーに表示して終了する。 | — |

位置引数がシンボリックリンクの場合は参照先の種別で判定する。リンク切れや循環は診断する。ディレクトリの位置引数と `IMDEX_CONFIG` を組み合わせると、管理ルートと共通設定を同時に指定できる。

ルート決定後、`.imdex/config.toml` があれば項目単位で設定を上書きし、`.imdex/database.sqlite3` を DB として使用する。ローカル設定に `[catalog]` が含まれる場合は診断する。DB がない場合はパスを示し、`imdex init <TARGET-DIR>` を案内して終了する。設定の詳細は設定仕様に従う。

`imdex`、各サブコマンド、`imdex-watch` で `--help` と `--version` を提供する。これらの表示で設定や DB は開かない。

以下のログオプションは `imdex` のサブコマンド名の前後で指定できる。

| オプション | 動作 |
| --- | --- |
| `--log-level <LEVEL>` | 通常ログのレベルを `error`、`warn`、`info`、`debug`、`trace`、`off` から指定する。優先順位は明示オプション、`RUST_LOG`、既定値 `info` の順。 |
| `--log-tee` | ログファイルに記録する通常ログを標準出力にも出す。`imdex search` と `imdex image skip list` では指定できない。併用時は設定や DB を開く前に標準エラーへ診断し、`2` で終了する。 |

### Windows サービスでの監視

```text
imdex-watch --win-service <ABSOLUTE-TARGET-DIR-OR-CONFIG>
```

SCM に登録したサービス名 `imdex-watch` の起動に使う。実行ファイルと位置引数には Windows ローカルディスクの絶対パスを指定し、空白を含むパスはそれぞれ引用符で囲む。位置引数の省略や相対パスはサービス起動失敗となる。DB と通知購読を準備すると SCM が `Running` になり、初回再照合の完了は `.imdex/log/` の監視ログで確認する。監視の対話起動では `--win-service` の指定を省略し、共通のカタログ指定を使う。

正常停止の SCM 終了値は `0`。サービス固有のエラー値は `1` が引数・設定、`2` が作業ログ、`3` がカタログ、`4` が通知購読、`5` が実行中の監視、`6` が SCM 連携を表す。Application イベントログのソースは `imdex-watch`、失敗時のイベント ID は `0x1100` にこの値を加えたもの。 [Windows 監視サービスの検証手順](WINDOWS_WATCH_TEST.md)

### 2.1 管理ルート初期化

```console
imdex [COMMON-OPTIONS] init [--config-output <FILE>] [--llm-provider <ADDRESS>] [--overwrite] <TARGET-DIR>
```

- `<TARGET-DIR>` は管理対象とする既存の画像ディレクトリ。管理ルートとして共通設定の `catalog.root` に記録する。
- `--llm-provider <ADDRESS>` は画像解析 LLM の接続先を指定する。ホスト名または IP アドレスにはポートを指定できる。この形式では `http` と `/v1` を補い、ポート省略時は `13305` を使う。IPv6 アドレスは角括弧で囲む。
- 完全な HTTP(S) URL を指定した場合は、その URL を API 基点として保存する。ユーザー情報、クエリー、フラグメントを含む URL は受け付けない。
- `--llm-provider` を省略した場合は `http://127.0.0.1:13305/v1` を使う。接続先の形式は作業領域や DB の作成前に検証し、解決した URL を共通設定の `llm.base_url` に保存する。API への接続は画像解析時に行う。
- 共通設定の作成先は `--config-output`、`IMDEX_CONFIG`、OS の既定位置の順で選ぶ。未作成のファイルを指定できる。既定位置を決められない場合は `--config-output` による指定を案内する。
- 共通設定の作成先に既存ファイルがあり、`--overwrite` が省略された場合は、対象パスを示してエラー終了する。確認は作業領域や DB の作成前に行う。
- 管理ルート直下の `.imdex/` を用意する。DB がなければ空の DB を初期化し、初期化済みの DB があれば再利用する。画像の登録は `imdex scan` で行う。
- DB の初期化または確認が成功した後に共通設定を書き込む。`--overwrite` は共通設定ファイル全体を置き換える。既存の LLM 等の設定値も置き換わることをヘルプに明記する。
- 共通設定の書き込みが成功したら、保存したファイルの絶対パスを標準出力に表示する。Windows ではローカルドライブを `C:\...`、UNC パスを `\\server\share\...` の形式で表示する。
- ローカル設定の `.imdex/config.toml` は、管理ルートごとの上書きが必要な場合にユーザーが配置する。

```console
imdex init --config-output ./photos.toml /mnt/photos
imdex scan ./photos.toml
```

別ホストの指定例は `imdex init --llm-provider lemonade-host:13305 /mnt/photos`。API 基点 URL を直接指定する例は `imdex init --llm-provider https://llm.example.com/openai/v1 /mnt/photos`。

### 2.2 メタ情報更新

同じカタログの `imdex update` がすでに実行中の場合、次の `imdex update` は対象を選ぶ前に標準エラーへ診断し、終了コード1で終了する。

```console
imdex update [--prompt-mode <MODE>] [--interval <WORK> <REST>] [TARGET-DIR-OR-CONFIG]
```

| `<MODE>` | 画像解析で要求する情報 |
| --- | --- |
| `full` | 撮影対象・撮影状況タグ、要約、物体名、推定個数、矩形 |
| `normal` | 撮影対象・撮影状況タグ、要約、物体名、推定個数 |
| `restricted` | 撮影対象・撮影状況タグ、要約 |

- 明示した `--prompt-mode` を `llm.prompt_mode` より優先する。`imdex init` が生成する共通設定には `normal` が入る。CLI と設定の両方で指定がなければ `full` を使う。モード指定は新たに画像解析する対象に適用する。
- JSON の構文不正または空の要約では、同じ送信用 JPEG で1回再試行する。`full` の再試行は `normal`、`normal` と `restricted` の再試行は初回と同じモードを使う。
- Embedding のモデル設定を DB の索引プロファイルと比較し、設定を変更した種類の索引を再構築する。モデルを読み込む際に不足しているファイルは [設定仕様 §2.1](CONFIG_SPECS.md#21-embedding-モデルとキャッシュ) に従って取得する。
- `--interval <WORK> <REST>` は SSD の過熱対策として、稼働と休止の秒数を正の整数2個で指定する。CLI、ローカル設定、共通設定の順で値の組を優先する。いずれにも指定がなければ休止しない。`imdex init` が生成する設定には稼働300秒・休止30秒を記録する。
- 稼働時間に達したら新しい処理の投入を止め、投入済みの処理と DB への保存を完了してから休止する。索引の再構築でも同じ間隔を使い、休止は DB の書き込みトランザクションの外で行う。

更新対象を選ぶとき、現行世代にスキップ設定があるファイルを初回・変更画像のメタ情報取得および地名再試行から除外する。対象選択時に除外したファイルを1ファイル1件と数え、スキップ件数を標準出力に1行表示する。元から処理対象外のファイル、削除後処理、カタログ全体の索引再構築はこの集計に含めない。更新開始時にスキップ設定で除外されたファイルを実行中に `imdex image skip clear` で解除した場合、次回の `imdex update` が現行世代に残る処理を選ぶ。

```text
スキップ件数: 2
```

### 2.3 物体情報補間

```console
imdex enrich [TARGET-DIR-OR-CONFIG]
```

- 登録済みの現行世代から、物体リスト、個数、矩形のいずれかが未取得で、スキップ設定が有効でない画像を選ぶ。有効な空配列は取得済みとして扱う。着手前と確定時にも同じ現行世代の設定を照合する。開始時に設定で除外した画像を実行中に解除した場合は、次回の `imdex enrich` で対象を選ぶ。
- 各画像に `imdex update --prompt-mode full` の初回と同じプロンプトで照会する。有効な物体リストが得られたらリスト全体を置き換える。再試行でモードを下げる処理は行わない。対象が0件の場合は正常終了する。部分失敗後は、再実行で物体情報に欠損が残る画像を処理できる。

### 2.4 画像の更新スキップ管理

```text
imdex image [OPTIONS] <COMMAND>
imdex image skip [OPTIONS] <COMMAND>
```

`image` の配下に `skip` があり、`skip` の配下に `set`、`list`、`clear` がある。各階層の `[OPTIONS]` には継承する共通オプションとヘルプが含まれる。操作固有のオプションとカタログの位置引数は、各操作の構文に示した位置に置く。

```text
imdex [COMMON-OPTIONS] image skip set --photo <PHOTO> [--reason <TEXT>] [TARGET-DIR-OR-CONFIG]
imdex [COMMON-OPTIONS] image skip list [--format jsonl] [TARGET-DIR-OR-CONFIG]
imdex [COMMON-OPTIONS] image skip clear --photo <PHOTO> [TARGET-DIR-OR-CONFIG]
```

- `<PHOTO>` は `id:<正のファイルID>` またはファイルパス。相対パスは起動時の作業ディレクトリから解決する。
- `set` は現存ファイルの現行世代の更新スキップを設定する。`--reason` は任意。新規設定で省略した場合は理由を未設定とし、同じ現行世代への再設定で省略した場合は既存の理由を保持する。空白のみの理由を指定すると引数エラーとなる。
- `clear` は指定ファイルの現行世代の設定を解除する。現存ファイルに設定がなければ成功扱いとする。設定・解除の成功時は標準出力に何も書かない。
- `list` は現存ファイルの現行世代ごとに1行をパス順に出す。既定はファイル ID・世代・相対パス・理由を列とする表。`--format jsonl` を指定すると `file_id`、`generation`、`relative_path`、`reason` を含む JSON Lines を出し、未設定の理由は `null` とする。Unix の相対パスを UTF-8 にできない場合、JSON Lines では `relative_path` を `null` とし、`relative_path_base64` にパスのバイト列を Base64 で出す。端末の有無で出力形式は変えない。どちらの形式でも、設定がなければ空出力で終了0。
- 設定・解除は更新が実行中でも受け付ける。引数エラーは終了2、画像不在や DB への書き込み失敗は終了1で標準エラーに診断する。

```console
imdex image skip set --photo id:42 --reason '確認待ち' /mnt/photos
imdex image skip list ./photos.toml
imdex image skip list --format jsonl ./photos.toml
imdex update /mnt/photos
```

確認が済んだら設定を解除し、カタログに残る処理を実行する。
未登録の現行世代や地名の再試行には `imdex update`、登録済みの現行世代で物体情報に欠損がある場合は `imdex enrich` を使う。

```console
imdex image skip clear --photo id:42 /mnt/photos
imdex update /mnt/photos
imdex enrich /mnt/photos
```

## 3. 検索条件

| オプション | 検索条件 |
| --- | --- |
| `--tag <TAG>` | タグの一致。複数指定でき、すべてに一致する画像を返す。 |
| `--date-from <YYYY-MM-DD>`、`--date-to <YYYY-MM-DD>` | Exif に記録された撮影日の下限・上限。指定日は範囲に含める。同日を両方に指定すれば単日検索になる。下限が上限より後の場合は引数エラーとする。 |
| `--place <REGEX>` | 登録済みの撮影地名に対する正規表現検索。正規表現を解釈できない場合は引数エラーとする。 |
| `--near-photo <PHOTO> [KM]` | 登録済みの基準写真の GPS 座標から、指定半径以内にある他の写真を返す。半径は km 単位の正の有限実数で、省略時は 1 km。基準写真が未登録、現行のメタ情報が未登録、または GPS がない場合は診断する。 |
| `--full-text <QUERY>` | `<QUERY>` をリテラル文字列として要約文の全文検索を行う。日本語の短語も照合する。空文字列は引数エラーとする。検索方式の詳細は `DB_SPECS.md` を参照する。 |
| `--semantic <QUERY>` | `<QUERY>` を要約文の意味検索の入力として扱う。空文字列は引数エラーとする。 |
| `--similar-image <FILE>` | 入力 JPEG を使う画像類似検索。照会画像自身も登録済みで現行世代と検索条件に一致する場合は候補に含める。 |
| `--limit <N>` | 最大取得件数。正整数。意味・画像類似検索は、指定がなければ20件。 |
| `--null` | パス区切りを LF から NUL に切り替える。改行を含むパスの機械処理に用いる。 |

少なくとも1つの検索条件を指定する。タグ、撮影日、地名、写真の近傍は絞り込み条件として組み合わせられる。全文、意味、画像類似からは最大1方式を選べる。初版の近傍検索は写真を起点とする。

意味検索と画像類似検索では、設定から決まる Embedding のモデル ID とリビジョンを、対応する索引のプロファイルと照合する。不一致の場合は `imdex update` を案内する。

`<PHOTO>` は `id:<ファイルID>` またはファイルパスで指定する。ファイル ID は正の整数。相対パスは現在の作業ディレクトリを基準とする。ファイル名が `id:<ファイルID>` 形式なら、`./` 等を付けてパスとして指定できる。`--near-photo` の直後で `<PHOTO>` に続く値は半径として解釈する。半径を省略し、カタログの位置引数を続ける場合は、すべてのオプションの後に区切りの `--` を置くか、`--near-photo <PHOTO>` とカタログの位置引数の間に別のオプションを置く。

```console
imdex search --full-text '橋' /mnt/photos
imdex search --semantic '雪の山' ./photos.toml
imdex search --near-photo id:42
imdex search --near-photo id:42 -- /mnt/photos
imdex search --near-photo ./photos/reference.jpg 2.5 /mnt/photos
imdex search --near-photo id:42 --semantic '雪の山' /mnt/photos
```

## 4. 出力と終了コード

- `imdex search` の標準出力は画像の絶対パスと区切り文字。上位検索では検索順位順、同順位および順位を持たない結果ではパス順とする。Linux ではパスの名前に含まれるバイト列を保持する。
- 診断は標準エラー出力。通常の該当なしは空の標準出力で正常終了する。
- Windows では検索結果と CLI の診断に含まれる拡張ドライブパスを `C:\...`、拡張 UNC パスを `\\server\share\...` の形式で表示する。
- `0` は正常、`1` は位置引数のパス解決・設定読み込み・DB 処理などの実行時エラー、`2` は CLI の構文や検索条件などの引数エラーを表す。更新・補間の一部が失敗した場合は処理結果を診断し、対象を次の実行で再選択できるようにする。

## 5. 処理ログ

- 共通ロガーには flexi_logger を用いる。管理ルート直下の `.imdex/log/log_rCURRENT.txt` に、監視と手動操作の処理ログをまとめる。各ログ行の先頭にコマンド名と PID を記録する。
- 現行ログが 2,000,000 バイト以上になると次の追記前に `log_r00000.txt` から始まる連番で履歴に移し、現行1本と最新の履歴9本を保持する。旧形式のコマンド別ログは過去の記録として残す。
- `imdex` の通常ログのレベルは、`--log-level`、`RUST_LOG`、既定値 `info` の順で決める。`imdex-watch` は `RUST_LOG` と既定値 `info` を使う。処理エラーは ERROR、処理を続行できる問題は WARN とする。
- `--log-tee` を指定すると、ログファイルに書き込む通常ログを標準出力にも出す。追記時は共通ロックを取得して他の実行と順番に書き込む。対話起動でファイル出力を開始できない場合は標準エラーへ記録する。
- 管理ルートの確定前の診断と処理失敗の診断は標準エラーに出す。`--log-level off` でも処理失敗の診断と終了コードは有効。`imdex search` の標準出力は検索結果に使う。
- `imdex init` は事前確認後にログディレクトリを作成し、初期化の開始・終了、DB の作成または再利用、共通設定の作成または上書きを記録する。
- `imdex scan` は開始・終了と、DB 確定後の追加・変更・未変更・欠落の相対パスと件数を INFO に記録する。DEBUG には取得したファイルサイズと更新時刻を記録する。
- `imdex-watch` は監視の開始・停止、確定した追加・変更・欠落と移動、再照合を記録する。Linux では SIGINT・SIGTERM、Windows サービスでは SCM の停止・シャットダウン要求を受け、処理中の DB 更新を終えてログをフラッシュする。
- `imdex update` は開始時の対象数、実行中の進捗と個別結果、終了時の登録・保留・失敗・要処理件数、経過時間を記録する。画像解析をやり直した対象は ID と世代を記録する。DEBUG レベルでは元画像と送信画像の寸法・容量、読み込み、Exif、送信画像の正規化、両 Embedding、外部照会、DB 確定にかかった時間を対象ごとに記録する。
- `imdex enrich` は対象数、補間・保留・失敗の件数を記録する。未取得項目が残る画像と照会・保存の失敗を対象の ID・世代とともに記録する。

設定を用意した環境では、対象ディレクトリを位置引数に指定して実行する。

```console
imdex init /mnt/photos
imdex scan /mnt/photos
imdex-watch /mnt/photos
imdex --log-level debug update /mnt/photos
imdex scan --log-tee /mnt/photos
```

監視と更新を同時に行う場合は別の端末で実行する。更新の中断・部分失敗後は、前の更新プロセスの終了を確認してから同じ管理ルートと設定で `imdex update` を実行する。開始時の対象件数と個別の確定結果は `.imdex/log/log_rCURRENT.txt` と履歴から `imdex-update` の行を探して確認できる。
