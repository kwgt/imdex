# 基本設計書

## 1. コンポーネント

| コンポーネント | 起動方式と責務 |
| --- | --- |
| 管理ルート初期化 | `imdex init` で手動起動。画像ディレクトリを管理ルートとして共通設定に記録し、作業領域と初期化済みの DB を用意する。 |
| ディレクトリスキャン | `imdex scan` で手動起動。指定ルート以下を走査し、対象 JPEG のファイル状態を登録・再照合する。 |
| ファイル操作監視 | 独立した `imdex-watch` が Linux と Windows のファイル通知を使い、追加・更新・名前変更・削除をファイル状態へ反映する。Windows では SCM から起動・停止できる。 |
| メタ情報更新 | `imdex update` で手動起動。ファイル状態を読み、未処理・変更済みの現行世代を選ぶ。抽出結果の保存と処理済み世代への更新は DB 仕様に従う。 |
| 画像の更新スキップ管理 | `imdex image skip` で現存ファイルの現行世代に対し更新スキップを設定・一覧表示・解除する。任意の理由をカタログに保持する。 |
| 物体情報補間 | `imdex enrich` で手動起動。スキップ設定が有効でなく、物体情報に欠損がある登録済みの現行世代を選んで補間する。 |
| 検索 | `imdex search` で手動起動。明示的な条件に従ってメタ情報と索引を検索し、現行の対象パスを出力する。 |

## 2. データフロー

初回は `imdex init` で、管理ルート直下の `.imdex/` と `.imdex/database.sqlite3` を用意する。既存の初期化済み DB は再利用する。DB の準備後、管理ルートと LLM の接続先を含む共通設定をコメント付きで公開する。

スキャン、監視、更新、補間、検索は、同じ設定解決の規則で管理ルートを確定してから、初期化済みの DB を開く。管理ルートまたは共通設定ファイルの指定方法は設定仕様に従う。

### `imdex init`

共通設定の出力先を検査し、指定値または初期化時の既定値から LLM の API 基点を決める。DB を新規作成または再利用できることを確認してから共通設定を書き出す。

```mermaid
flowchart TD
    dir["管理ルートの位置引数"] --> init["imdex init"]
    output["出力先指定・環境変数・OS 既定位置"] --> init
    llm["LLM 接続先の指定または既定値"] --> init
    init --> verify["出力先と LLM 接続先を検証"]
    verify -->|"作業領域と DB を準備"| db[("SQLite")]
    db --> config["管理ルートと LLM 接続先を含む共通設定を公開"]
```

### `imdex scan`

スキャンは指定ルートを走査し、候補の存在と観測したファイル情報を初期化済みの DB の状態管理テーブルに登録する。スキャンと監視は同じ候補・除外規則を使う。

```mermaid
flowchart TD
    config["カタログ指定と設定"] --> scan["imdex scan"]
    root["管理ルートの JPEG"] -->|"走査・対象の観測"| scan
    db[("SQLite")] -->|"既存のファイル状態"| scan
    scan -->|"追加・変更・欠落の照合結果"| db
```

### `imdex-watch`

Windows のサービス起動では、SCM へ制御ハンドラーを登録してから設定、作業ログ、DB、通知購読を準備する。購読後に `Running` を報告し、初回再照合の終了は作業ログと DB で確認する。停止要求後は走査と新規の書き込みを止め、開始済みの DB 書き込みを終え、監視と DB を閉じてログをフラッシュした後に `Stopped` を報告する。サービスの失敗は SCM の終了情報と Application イベントログに記録する。

監視はルート以下のファイルイベントを受け、必要なパスを再確認してファイル状態を更新する。管理ルート内の改名・移動通知を対応付けられる場合は、ファイルの ID と抽出済みデータを保持してパスを更新する。ディレクトリ移動は、配下のパスと監視対象をまとめて更新する。通知欠落時はディレクトリを再照合する。監視開始時の初期再照合、スキャン中断時の削除判定、通知と照合の競合はプログラム設計・DB 仕様で扱う。

```mermaid
flowchart TD
    config["カタログ指定と設定"] --> watch["imdex-watch"]
    root["管理ルートのファイル"] -->|"起動時の走査・通知後の実体確認"| watch
    event["ファイル変更通知"] --> watch
    db[("SQLite")] -->|"既存のファイル状態"| watch
    watch -->|"初回再照合・通知の反映・必要時の再照合"| db
```

### `imdex update`

同じカタログに対する `imdex update` の多重実行を防ぐ。更新は対象選択前から終了まで同じカタログで一つだけ実行できる。SQLite の WAL により、検索や設定一覧の読み取りと短い DB 書き込みは並行できる。更新の対象選択や外部照会を含む実行期間の排他は、更新コマンドの多重実行を防ぐために行う。

更新対象を選ぶとき、現存ファイルの現行世代にスキップ設定があれば、そのファイルのメタ情報取得と地名取得をまとめて除外する。対象選択時に除外したファイル数を1件ずつ数え、標準出力に1行で表示する。開始時に除外したファイルを実行中に `imdex image skip clear` で解除した場合は、次回の `imdex update` の対象選択で未登録画像の通常登録や登録済み世代の地名再試行など、現行世代で残る処理を選ぶ。

`imdex update` が選んだファイルの ID・世代に対し、選択後に `imdex image skip set` で設定した場合は、当該ファイルの処理着手前と結果保存時に設定を再確認する。JPEG 読み込み、Exif 取得、画像解析、地名照会、Embedding は書き込みトランザクションの外で行う。すでに外部照会が始まっていた場合は応答を待ち、確定時にスキップが有効なら結果を保存しない。

- **通常登録** — 書き込みトランザクション内で現存する ID・世代・ファイル実体とスキップ設定を確認する。保存できる場合はメタ情報、タグ、各索引、処理済み世代を一括更新する。
- **地名のみの再試行** — 保存済み座標で地名照会を行う。確定時に ID・世代、再試行待ちの状態、座標、スキップ設定を確認し、地名と取得状態を更新する。
- **削除後処理** — 同じ世代の削除済み行であることを確認し、タグ、索引、メタ情報、ファイル状態行とスキップ設定を一括で整理する。

```mermaid
flowchart TD
    config["カタログ指定と設定"] --> update["imdex update"]
    root["対象 JPEG と Exif"] --> update
    update <-->|"JPEG ／ タグ・要約・物体情報"| llm["ローカル LLM"]
    update <-->|"GPS 座標 ／ 地名・照会結果"| geo["外部逆ジオコーディング API"]
    update <-->|"画像と要約 ／ 対応するベクトル"| embed["ローカル Embedding"]
    update <-->|"ファイル状態・スキップ設定 ／ 登録・索引更新・削除後処理"| db[("SQLite")]
```

### `imdex image skip`

```mermaid
flowchart TD
    args["画像・区分・理由または一覧"] --> cli["imdex image skip"]
    settings["カタログ指定と設定解決"] --> cli
    cli --> mode{"操作"}
    mode -->|"設定・解除"| write["現存 ID・世代を照合し設定を変更"]
    write -->|"設定または解除"| db[("SQLite")]
    mode -->|"一覧"| read["現行世代の設定と理由を参照"]
    db -->|"現行世代の設定と理由"| read
    read --> result["一覧を標準出力へ"]
```

設定と解除は短い書き込みトランザクションで現存と現行世代を照合する。一覧は読取専用で参照する。同一 ID・世代の改名・移動では設定を引き継ぎ、内容変更で進んだ世代や同名の新規画像には旧設定を適用しない。

### `imdex enrich`

物体情報を省いて登録した画像もタグと要約で検索できる。補間は登録済みの現行世代で物体情報に欠損がある画像から選ぶ。候補の選択、処理着手前、結果の確定時に、同じ現行世代のスキップ設定を照合する。処理着手前に設定が有効なら照会を始めない。すでに照会した画像は、確定時に設定が有効なら応答を保存しない。開始時にスキップ設定で除外した画像を実行中に解除した場合は、次回の `imdex enrich` で補間対象を選ぶ。

```mermaid
flowchart TD
    config["カタログ指定と設定"] --> enrich["imdex enrich"]
    db[("SQLite")] -->|"現行世代・物体情報の欠損・スキップ設定"| enrich
    root["対象 JPEG"] --> enrich
    enrich -->|"JPEG と補間の要求"| llm["ローカル LLM"]
    llm -->|"物体リストを含む応答"| enrich
    enrich -->|"現行世代・実体・スキップ設定を照合し物体リストを保存"| db
```

### `imdex search`

検索はメタ情報と索引を検索し、登録世代とファイル状態の現行世代が一致している画像の現行パスを返す。この照合により、削除や更新が通知された後に旧データが検索結果に残ることを防ぐ。 DB 内の参照順序は §3.1 に示す。

```mermaid
flowchart TD
    config["カタログ指定と設定"] --> search["imdex search"]
    args["検索条件・照会文または照会画像"] --> search
    db[("SQLite")] -->|"ファイル状態・メタ情報・索引を読取専用で参照"| search
    search -->|"ベクトル検索時の照会文または照会画像"| embed["ローカル Embedding"]
    embed -->|"照会ベクトル"| search
    search --> result["画像の絶対パスを標準出力へ"]
```

### 2.1 対象画像と除外

通常ファイルの JPEG を対象とし、候補の拡張子 `.jpg` と `.jpeg` を大文字・小文字を区別せず判定する。画像を開く段階で JPEG として読めるかを確認する。ディレクトリへのリンクとファイルへのリンクは追跡しない。

`kwgt/imgdist` の `is_shadow()` が候補探索の入口で AppleDouble 等を除外する構成を参考にする。`._` で始まる AppleDouble 名と `.AppleDouble` ディレクトリをスキャン・監視で共通に除外する。管理ルート直下の `.imdex/` とその配下も除外する。

### 2.2 メタ情報抽出

- JPEG から Exif の撮影日時と有効な GPS 座標を読む。値がない場合は欠損として扱う。GPS がある JPEG の登録時に、独立クレート `revgeo` を通して設定済みの外部 API へ撮影座標を送り、得られた地名文字列を保存する。国土地理院向けアダプタは `kwgt/exifgeo` の市町村コードと地名の組み立てを参考にする。該当なしと通信失敗の扱いは DB 仕様に従う。
- ローカル LLM の選択可能な REST プロバイダに画像を渡し、タグと要約を生成する。固定検証環境では Lemonade Server の `qwen3vl-it-4b-FLM` を使う。JSON 応答の型を検査し、撮影対象タグと状況タグを分けて取得する。要約等の言語指定をプロンプトに渡す。取得できた物体の個数・位置は、推定を含む結果として DB 仕様に沿って保存する。
- 画像と要約文をそれぞれ対応する Embedding モデルに渡す。検索時には、各索引に登録したものと同じモデル ID・リビジョンでベクトルを生成する。モデルを読み込む際、キャッシュにないファイルは指定リビジョンから取得する。画像類似検索の入力は画像、要約の意味検索の入力はテキストを想定する。

## 3. 検索と結果

タグ、撮影日、地名の正規表現、写真起点の近傍、要約の全文・意味、画像類似性の検索方式を提供する。`imdex search` は全文・意味の検索文を各オプションの値で受け取り、位置引数をカタログ指定に使う。地名と近傍検索は DB 内の地名または GPS 座標を使う。CLI で指定できる条件と組み合わせは CLI 仕様で、索引・識別子・撮影日時の意味は DB 仕様で定義する。要約全文は、3文字以上を trigram 索引、1〜2文字をリテラル部分一致で処理する。

手動操作の処理ログは `--log-level`、`RUST_LOG`、既定の `info` の順でレベルを決め、`--log-tee` で標準出力にも複製できる。検索の標準出力は画像パス、スキップ一覧の標準出力は指定した形式の一覧結果専用とする。この2操作での `--log-tee` は引数エラーとして終了コード `2` を返す。診断は標準エラー出力を使う。

### 3.1 検索時の DB アクセスフロー

```mermaid
flowchart TD
    args["検索条件を検証し、カタログを解決"] --> open["SQLite を読み取り専用で開く"]
    open --> begin["読み取りトランザクションを開始"]
    begin --> contract["catalog のスキーマ版とパス形式を確認"]
    contract --> profile["ベクトル検索時は embedding_profile と対応索引を確認"]
    profile --> anchor["近傍検索時は基準写真の現行 GPS を確認"]
    anchor --> live["file_state と image_metadata を結合し、現存行と世代を照合"]
    live --> sql["SQL でタグ・撮影日・全文の指定条件を照合"]
    sql --> place["地名の正規表現・近傍の距離条件を照合"]
    place --> candidates["条件を満たす file_id と相対パス"]
    candidates --> vector{"意味検索または画像類似検索か"}
    vector -->|"はい"| embed["照会ベクトルを生成"]
    embed --> rank["候補 ID に絞り、対応ベクトル索引で順位付け"]
    vector -->|"いいえ"| paths["相対パス順の結果を取得"]
    rank --> finish["読み取りトランザクションを終了"]
    paths --> finish
    finish --> output["画像の絶対パスを標準出力へ"]
```

検索は `file_state.file_id = image_metadata.file_id` で行を結合し、`present = 1` かつ `generation = source_generation` の画像を選ぶ。近傍検索の基準写真とベクトル検索のプロファイルも、同じ読み取りトランザクションで確認する。

| 指定条件 | 参照するデータと照合 |
| --- | --- |
| タグ | `image_tags.tag` を使い、指定したすべてのタグを持つ画像を選ぶ。 |
| 撮影日 | `image_metadata.captured_local` と指定範囲を照合する。 |
| 地名・近傍 | `image_metadata.place_name` に正規表現を適用する。近傍では基準写真と候補の GPS 座標から距離を計算する。 |
| 要約全文 | 1〜2文字は `image_metadata.summary` に部分一致を適用する。3文字以上は `summary_fts` を引き、`rowid` を `file_id` に対応付ける。 |
| 意味・画像類似 | `embedding_profile` と索引の整合を確認し、ローカルで照会ベクトルを生成する。絞り込み済みの `file_id` に対象を限定し、`summary_vec` または `image_vec` で順位を付ける。 |

### 3.2 DB の実体と関係

```mermaid
erDiagram
    file_state ||--o| image_metadata : "file_id の外部キー"
    file_state ||--o{ update_skip : "file_id の外部キー"
    image_metadata ||--o{ image_tags : "file_id の外部キー"
    file_state ||..o| summary_fts : "rowid の論理対応"
    file_state ||..o| summary_vec : "rowid の論理対応"
    file_state ||..o| image_vec : "rowid の論理対応"

    catalog {
        INTEGER id PK
        TEXT path_format
        INTEGER schema_version
    }
    file_state {
        INTEGER file_id PK
        BLOB relative_path
        INTEGER generation
        INTEGER present
        INTEGER processed_generation
    }
    image_metadata {
        INTEGER file_id PK, FK
        INTEGER source_generation
        TEXT captured_local
        REAL latitude
        REAL longitude
        TEXT place_name
        TEXT summary
        TEXT objects_json
    }
    update_skip {
        INTEGER file_id PK, FK
        INTEGER generation PK
        TEXT reason
    }
    image_tags {
        INTEGER file_id PK, FK
        TEXT kind PK
        TEXT tag PK
    }
    embedding_profile {
        TEXT kind PK
        TEXT model_id
        TEXT model_revision
        INTEGER dimension
        TEXT metric
    }
    summary_fts {
        INTEGER rowid
        TEXT summary
    }
    summary_vec {
        INTEGER rowid
        VECTOR embedding
    }
    image_vec {
        INTEGER rowid
        VECTOR embedding
    }
```

実線は DDL に定義された外部キー。破線はアプリケーションが `file_id` と仮想テーブルの `rowid` を対応付ける論理上の関係で、外部キー制約は設けない。カタログ全体の情報を記録する `catalog` と、ベクトル索引のモデル情報を種類別に記録する `embedding_profile` は、画像ごとの外部キーを持たない。列・制約の全定義は [DB 仕様](DB_SPECS.md) の DDL を参照する。

## 4. 実行環境と配置

- 固定 Linux aarch64 機で `imdex` と `imdex-watch` を実行する。管理画像は USB 接続 SSD を Linux 側から直接参照する。
- Windows x64 端末からの SMB 接続は固定機上のソースや試験入力へのアクセスに使う。Linux 側での DB と監視には固定機のローカルパスを、Windows サービスでの DB と監視には Windows ホストのローカルパスを使う。
- リムーバブルディスクでカタログを持ち運ぶ場合は、画像とルート直下の `.imdex/` を同じ管理領域として扱う。実行するホストで管理ルートまたは共通設定ファイルを指定し、同じ DB と画像の相対パスを利用する。
- Windows x64 上の Lemonade Server へは、Linux 機の `imdex update` と `imdex enrich` から設定した REST API の接続先へ画像データを送る。MS3 では `IMDEX_LLM_BASE_URL` の接続先で FLM/NPU を確認した。画像入力はサーバー側でモデルを4,096トークンに設定したときに確認できた。

## 5. 関連仕様

- DB の責務・配置、テーブルと索引、変更の反映と再開条件は独立した `DB_SPECS.md` に置く。
- コマンドと設定の外部仕様は `CLI_SPECS.md`、`CONFIG_SPECS.md` に置く。
- クレート、モジュール、処理の同期・非同期の具体構成は `PROGRAM_DESIGN.md` に置く。
