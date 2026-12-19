# プログラム設計書

## 1. Rust ワークスペース

`commands/imdex` は実行ファイル `imdex` と6つの手動サブコマンドを提供する。`commands/imdex-watch` は独立したサービス用実行ファイル `imdex-watch` を提供する。共有ライブラリは `core`、`embedding`、`revgeo` とする。コマンド側は Rust 標準の `core` と区別するため、プロジェクトの `core` を `imdex_core` として参照する。`gui` は将来の追加候補。

| クレート・モジュール | 責務 |
| --- | --- |
| `imdex init` | 管理ルートの検証、作業領域と DB の初期化、共通設定の書き込み。 |
| `imdex scan` | 初期・再スキャン。共通の対象判定とファイル状態更新を使う。 |
| `imdex-watch` | 常駐監視。ファイル通知と、共通の対象判定・ファイル状態更新を使う。 |
| `imdex update` | 現行世代の対象選択とファイル単位のスキップ集計、Exif、地名、画像解析、Embedding の呼び出し。現行世代の検査と結果保存。 |
| `imdex image` | 画像管理の入口。配下の `skip` で現行世代のスキップの設定・一覧・解除を行う。 |
| `imdex enrich` | 物体情報に未取得があり、スキップ設定が有効でない現行世代を選び、画像解析で物体リスト全体を再取得して置き換える。 |
| `imdex search` | 検索条件の解析、検索クエリーの実行、検索パスの取得。必要時にクエリーの Embedding を計算する。 |
| `core` | 対象・除外規則、パスとファイル状態、SQLite の共通処理。 |
| `core::cli` | 既存カタログを開く操作に共通の位置引数を定義する。両パッケージが `core` のオプション機能 `cli` を有効にする。 |
| `core::config` | カタログ指定の判定、共通設定と管理ルートの選択、ローカル設定の合成、初期化時の共通設定の出力先の選択を行う。 |
| `embedding` | 設定から確定したモデルのリビジョンで要約・JPEG の特徴量を生成する。検索と更新から直接利用し、`core::embedding_profile` の既定モデルを共有する。キャッシュ不足時に限り、モデルファイルを取得する。 |
| `revgeo` | 名前付き緯度・経度から表示用地名を解決する共通インターフェースとプロバイダ用アダプタ。地名あり、該当なし、問い合わせ失敗を区別する。`imdex` 固有の設定型や DB に依存しない。 |

管理ルートを解決してから `.imdex/database.sqlite3` を結合する処理を `core` で共有する。`imdex init` が作業領域と DB を用意し、他の操作は初期化済みの DB を開く。検索とスキップ一覧は読取専用で開く。スキャンと監視はルート直下の `.imdex/` を共通の除外規則で扱う。

SQLite の共通処理には `rusqlite` を使い、`sqlite-vec` は実際にベクトル索引を扱う経路に組み込む。監視用の `notify` は `imdex-watch` に、Exif の `kamadak-exif` と OpenAI 互換 API の `async-openai` を使う画像解析処理は更新と補間で共用する。逆ジオコーディングの `revgeo` は更新で使う。`revgeo` の外部 REST 呼び出しには `reqwest` を使う。`fastembed` は更新とベクトル検索で使う。共通引数定義の `clap` 依存は `core` の `cli` 機能を有効にしたときに導入する。設定・OS ディレクトリ解決の共通処理は `core` に置く。JPEG のデコードには `image`、非同期ランタイムには `tokio` を使う。画像解析、JPEG 準備、Exif 抽出、Embedding の依存は手動側に置く。`imdex-watch` は設定とファイル状態処理に必要な `core` 機能、通知、停止処理を使う。

## 2. 起動と設定解決

Windows の `--win-service` は `windows_service` のディスパッチャーへ進む。サービススレッドで制御ハンドラーを登録して `StartPending` を報告し、プロセス引数を検証する。管理ルート・必須作業ログ・既存カタログの準備で起動チェックポイントを進め、再帰監視の登録後に `Running` を報告して共通の監視ループを実行する。`Stop` と `Shutdown` は停止フラグを立てて `StopPending` を報告する。初回再照合を含む走査の区切りと DB 書き込みの開始前に停止を確認する。監視の解除、DB の終了とログのフラッシュ後、`Stopped` を報告する。失敗は処理段階ごとにサービス固有の終了値と Application のイベント ID を割り当てる。

`imdex` の `main()` は引数を解析し、サブコマンドごとの実行関数を呼ぶ。`imdex-watch` の `main()` は独自に引数を解析して監視を起動する。それぞれの入口で診断の表示と終了コードへの変換を行う。検索条件は設定や DB を開く前に検証する。実行関数には解決済みの値を渡し、内部処理で CLI の再解析や設定の再読込を行わない。

`imdex init` は必須の位置引数で既存の管理ルートを受け取り、共通設定の出力先を `--config-output`、`IMDEX_CONFIG`、OS の既定位置の順で選択する。作業領域と DB の準備前に上書き可否を確認し、`--llm-provider` の入力を補完・検証して `llm.base_url` を決める。URL の検証規則は画像解析クライアントと共用し、API への接続は画像解析時に行う。DB がなければスキーマを初期化し、既存の DB はスキーマ版とパス形式を確認して再利用する。DB の確認・準備後に共通設定を書き込む。`--overwrite` の省略時は、作成先が事前確認の後に作成された場合も既存ファイルを保持する。

共通設定の生成では、各テーブルの見出しと各項目の説明をコメントとして出力する。パスや URL などの値は TOML のシリアライズ処理を使って出力する。生成対象の項目に実行時の既定値がある場合は、生成処理と実行時の設定解決で同じ値を参照する。

スキャン・監視・更新・補間・検索・スキップ管理は、`core::config` で省略可能な位置引数を判定する。指定が既存ディレクトリなら管理ルート、通常ファイルなら共通設定として扱う。共通設定ファイルが位置引数で指定されていなければ `IMDEX_CONFIG`、OS の既定位置の順で選ぶ。ディレクトリの指定を省略した場合は共通設定の `catalog.root` から管理ルートを決める。ルート確定後、`.imdex/config.toml` を任意で読み込む。ローカル設定の `[catalog]` を検査し、指定項目を合成してから対応する環境変数と明示 CLI 値を適用する。パス項目の相対値を解決するときは、その値の入力元を使う。DB が見つからなければ、DB のパスと `imdex init <TARGET-DIR>` を案内する。

`imdex` のトップレベルで `image` を受け付け、`image` 配下の `skip` から `set`、`list`、`clear` を振り分ける。各操作ではカタログを指定する位置引数を受け付ける。`set` と `clear` は `--photo` を検証する。`set` の `--reason` は省略可能とし、値が指定された場合は空白のみの理由を拒否する。画像指定は近傍検索と同じ `id:<ファイルID>` またはパスを受け付け、相対パスの基準は起動時の作業ディレクトリとする。構文上の誤りは終了コード2、DB・画像の不在や SQLite の書き込み失敗などの実行時エラーは1とし、診断を標準エラーに出す。設定・解除・一覧の成功時は0とする。

処理ログに `core::logging` を利用する。各管理ルートの `log_rCURRENT.txt` にコマンド名・PID を付けて追記する。レベルの判定と書式には flexi_logger を使い、共通のファイル出力は `log.lock` を使ってプロセス間で直列化する。ロックは起動時のファイル確認と、サイズ確認・ローテーション・追記の間に保持する。対話起動でファイル出力を開始できなければ標準エラーを使う。Windows サービス起動ではファイル出力を開始できない場合に起動エラーを報告する。終了時のフラッシュが完了するまでロガーを保持する。

手動操作の CLI は `--log-level` の `error`、`warn`、`info`、`debug`、`trace`、`off` を解析し、明示値、`RUST_LOG`、既定の `info` の順でフィルターを決める。CLI の値が不正なら引数エラーとして終了する。CLI で指定せず `RUST_LOG` を解釈できない場合は、標準エラーに警告を出して `info` を使う。監視は従来どおり `RUST_LOG` と既定の `info` で設定し、これらの手動操作用フラグを受け付けない。

`--log-tee` は選択したフィルターを通過した処理ログを標準出力にも複製する。ファイルログが確保できないときの標準エラーへのフォールバックと、引数・実行エラーなどの標準エラーの診断を維持する。`off` は処理ログを抑止し、CLI の診断は標準エラーへ出す。検索は `--log-level` を受理する。検索のログファイルは作成せず、`--log-tee` は設定や DB を開く前に引数エラーとして標準エラーへ診断し、終了コード `2` とする。検索結果の標準出力には画像パスと区切り文字を出す。

スキップ一覧での `--log-tee` は設定や DB を開く前に拒否し、終了コード `2` とする。

更新では対象選択時の「スキップ件数」を標準出力に1行で出す。`imdex image skip list` は既定でファイル ID・世代・相対パス・理由の表を標準出力に書く。`--format jsonl` を指定すると、ファイルの現行世代ごとに1行の JSON Lines を出力する。各行に `file_id`、`generation`、`relative_path`、`reason` を含め、理由が未設定なら `reason` を `null` とする。Unix でパスを UTF-8 にできない場合の JSON Lines は `relative_path` を `null` とし、パスのバイト列を `relative_path_base64` に記録する。どちらの形式もパス順とし、端末の有無にかかわらず指定された形式または既定の形式を使う。設定が0件の場合は空出力とする。

### 2.1 モジュール分割と呼び出し依存

サブコマンド固有の引数と起動処理を手動バイナリに置く。更新・補間・スキップ管理の処理は同じ `imdex` パッケージのライブラリターゲットで共用し、バイナリの起動処理から更新・補間・スキップ管理の実行関数を呼ぶ。このターゲットは `imdex-watch` の依存に含めない。

| 配置 | モジュールと責務 | 主な呼び出し先 |
| --- | --- | --- |
| `commands/imdex/src/main.rs`、`cli.rs` | `main` は引数解析、コマンドへの振り分け、エラーと終了コードの出力を担当する。`cli` はサブコマンド、手動操作共通のログ引数、操作固有の引数を定義する。 | `core::cli`、`core::config`、各操作の実行関数。検索条件の検証は設定を開く前に実行する。 |
| `commands/imdex/src/init.rs`、`init/settings.rs` | `init` は管理ルートの確定、LLM 接続先の解決、実行順を担当する。`settings` は出力先の予約位置の確認、コメント付き TOML の生成、一時ファイルでの書き出し、設定の公開を担当する。 | `core::config` の出力先選択、`core::db::initialize`、`core::logging`。 |
| `commands/imdex/src/scan.rs` | 候補の走査、DB への状態反映、確定件数のログを担当する。 | `core::photo`、`core::reconcile`、`core::file_state`、`core::db`。 |
| `commands/imdex/src/lib.rs`、`update.rs`、`update/pipeline.rs`、`enrich.rs` | ライブラリ入口が更新・補間の実行関数と `PromptMode` を公開する。`update` は対象選択、索引状態の確認、処理集計を行い、`pipeline` は画像準備・外部照会・Embedding を段階別に実行する。`enrich` は物体情報の欠損とスキップ設定を照合して対象を選び、条件を満たす場合に取得したリストを保存する。 | `core::db`、`catalog`、`source`、`extract`、`llm`。更新から `rebuild` と `embedding` を使用する。 |
| 手動バイナリの画像コマンドとライブラリのスキップ管理処理 | 画像指定をカタログ内の現行画像に解決し、世代を照合してスキップを設定・解除する。有効な設定をカタログから取得し、起動処理で表または JSON Lines に整形して出力する。 | 共通のカタログ指定、`core::db`。 |
| 同ライブラリの `catalog.rs`、`source.rs`、`rebuild.rs`、`extract.rs`、`llm.rs` | `catalog` は更新対象の選択と、通常登録・地名再試行の結果を確定する際の照合と保存、`source` は画像読み込み時の実体確認、`rebuild` は索引の確認と切替を担当する。`extract` は画像準備・Exif 抽出と外部クライアントの初期化を担当し、`llm` は画像解析要求、再試行、応答の検証を担当する。 | `extract::exif`、`extract::prepared_jpeg`、`llm::enrichment`、`revgeo`、`embedding`。 |
| `commands/imdex/src/search.rs`、`vector.rs` | `search` は引数を検証済みの条件に変換し、同じ SQLite スナップショットでフィルタを適用する。`vector` はベクトル検索入力を索引と照合し、照会ベクトル生成と順位付けを行う。標準出力への結果の書き出しは検索の起動処理が担当する。 | `core::db` の読取専用接続、`vector`、`embedding`。 |
| `commands/imdex-watch/src/main.rs`、`watch.rs`、`events.rs` | 独立した `main` が引数と設定を解決する。`watch` が通知登録、停止受付、初期再照合と変更反映を管理し、`events` が通知を分類して移動を対応付ける。 | `core::cli`、`core::config`、`core::{photo,reconcile,file_state,db,logging}`、`notify`、停止通知。 |
| `core/src/{cli,config,db,logging,photo,reconcile,file_state}.rs` | 共通のカタログ位置引数、設定解決、固定 DB パスと接続、ロガー、対象・除外規則、ファイル状態の照合と適用を担当する。 | 各機能で有効にした Cargo の依存。共有クレートから手動操作や監視の入口は呼ばない。 |

矢印は呼び出しまたはモジュール参照の向き。監視と走査はファイル状態処理を共有し、解析・推論は手動操作内に閉じる。

```mermaid
flowchart LR
    subgraph manual["commands/imdex"]
        main["main / cli"]
        init["init / settings"]
        scan["scan"]
        update["lib / update / pipeline"]
        enrich["lib / enrich"]
        skip["画像のスキップ管理"]
        search["search / vector"]
        metadata["catalog / source / rebuild"]
        extract["extract / llm"]
        main --> init
        main --> scan
        main --> update
        main --> enrich
        main --> skip
        main --> search
        update --> metadata
        enrich --> metadata
        update --> extract
        enrich --> extract
    end
    subgraph watch_package["commands/imdex-watch"]
        watch_main["main"]
        watch["watch / events"]
        watch_main --> watch
    end
    subgraph shared["imdex_core"]
        config["cli / config"]
        state["photo / reconcile / file_state"]
        db["db / db::init / db::vector"]
        logs["logging"]
    end
    main --> config
    watch_main --> config
    init --> db
    init --> logs
    scan --> state
    scan --> db
    scan --> logs
    watch --> state
    watch --> db
    watch --> logs
    update --> logs
    enrich --> logs
    metadata --> db
    search --> db
    skip --> db
    update --> embed["embedding"]
    search --> embed
    extract --> geocode["revgeo"]
    watch --> notify["notify"]
```

### 2.2 主要型の生成と所有関係

| 型 | 生成と所有 | 利用と寿命 |
| --- | --- | --- |
| `core::config::Config` | 共通の設定解決が `root: PathBuf` と合成済みの `values: Table` を所有する値を返す。初期化は出力先選択と設定の公開を別に実行する。 | 更新・補間の実行関数へ値を渡し、処理中は `values` を借用する。走査・監視は `root` を借用して起動し、監視が正規化したルートを自身の状態に保持する。検索は実行中に `&Config` を受け取る。 |
| `core::logging::RunLogger` | ファイルログを使う操作の入口が1実行につき1個生成し、解決したログ設定を渡す。`LoggerHandle` が共通ログの出力先を保持する。 | 起動処理が `&mut RunLogger` で開始し、個別の診断は共有参照で通知する。各追記でロックを取得・解放し、終了時に出力をフラッシュする。 |
| `Search<'a>`、`Reference`、`Query<'a>` | 検索起動処理が解析済み引数から `Search` を生成し、ベクトル検索でのみ `Query::Text` または `Query::Image` を作る。`Search` はタグ・日付・全文検索語を引数から借用し、正規表現と近傍の `Reference` を所有する。 | `Search::execute` に設定と任意の `Query` を渡す。参照写真と検索結果は同じ読取トランザクションで取得し、戻り値のパスを起動処理が出力する。 |
| `watch::State` | 監視の `run` が正規化した管理ルート、SQLite 書き込み接続、ファイル識別情報を所有する状態を作る。 | 監視ループが `State` を更新し、再照合と移動を処理する。停止後は接続を解放する。 |
| `update::Remote<'a>`、`enrich::Enricher<'a>` | 更新では画像解析ワーカー等で、補間では実行単位で生成する。それぞれ `Extractor` と任意の非同期ランタイムを所有する。 | 設定を借用したまま同じ処理環境内でクライアントを再利用する。初回照会が必要になった時点でランタイムを初期化する。 |
| `extract::Extractor<'a>` | 設定の `Table` を借用し、最初の画像解析時に `VisionClient` を、最初の地名照会時に `Geocoder` を生成・所有する。 | 更新は画像解析と地名照会、補間は画像解析を呼ぶ。画像解析が不要な経路では LLM 接続を作らない。 |
| `llm::VisionClient` | `Extractor` が有効値から作る。OpenAI 互換 API の接続、モデル ID、出力言語を所有する。 | 送信用 JPEG と要求モードから解析結果を取得して呼び出し元に返す。更新と補間で同じクライアント型を使う。 |
| `embedding::Session` | 設定から確定したプロファイルを所有し、必要になったモデルの実体を保持する。 | 更新では索引再構築と通常登録が共有する。検索では `Query` が DB の索引と照合したプロファイルを使う。 |

図の黒ひし形は所有、破線は借用または利用を表す。設定や引数の借用が呼び出し元の寿命を越えて残ることはない。

```mermaid
classDiagram
    class Config {
        +PathBuf root
        +Table values
    }
    class Args
    class Search {
        +parse()
        +execute()
    }
    class Query
    class Reference
    class RunLogger {
        +start()
        +error()
        +warn()
    }
    class LoggerHandle
    class File
    class State
    class Connection
    class Remote
    class Enricher
    class Extractor
    class VisionClient
    class Geocoder
    class Session
    class TargetLoop

    Search ..> Args : 条件を借用
    Query ..> Args : 照会入力を借用
    Search *-- Reference : 近傍検索時
    Search ..> Config : 実行中に参照
    Search ..> Query : ベクトル検索時
    Search ..> Connection : 読取専用
    RunLogger *-- LoggerHandle : 起動後
    RunLogger *-- File : ファイル出力時
    State *-- Connection : 書き込み用
    Remote *-- Extractor
    Enricher *-- Extractor
    Extractor ..> Config : values を借用
    Extractor *-- VisionClient : 初回の画像照会で生成
    Extractor *-- Geocoder : 初回の地名照会で生成
    TargetLoop ..> Session : 更新中に借用
```

### 2.3 基本設計の機能と実装の対応

表の機能名と行の順序は[基本設計書](BASE_DESIGN.md) §2 のデータフローの記載順に対応する。型の生成・所有・借用は前節のとおり。

| 基本設計の機能 | 実行入口 | 主担当モジュール | 主要な Rust の型 | 共有処理 |
| --- | --- | --- | --- | --- |
| 管理ルート初期化 | `imdex init` | `init`、`init::settings` | `settings::Target`、`db::Initialization`、`RunLogger` | `core::config` で共通設定の出力先を選び、`core::db::initialize` で作業領域の DB を初期化または確認する。`core::logging` が初期化の経過を記録する。 |
| ディレクトリスキャン | `imdex scan` | `scan` | `Config`、`file_state::Snapshot`、`file_state::Change<'a>` | 共通設定から管理ルートを得る。監視と共通の `core::photo`、`core::reconcile`、`core::file_state` で画像候補の判定、観測、状態の照合と反映を行う。 |
| ファイル操作監視 | `imdex-watch` | `watch`、`events` | `Config`、`watch::State`、`file_state::Snapshot` | 共通設定から管理ルートを得る。走査と共通の候補判定・再照合を使う。`State` が書き込み接続と実体の識別情報を保持する。 |
| メタ情報更新 | `imdex update` | `update`、`update::pipeline`、`catalog`、`rebuild` | `Config`、`PromptMode`、`update::Remote<'a>`、`embedding::Session` | 補間と JPEG 準備、`Extractor` と `VisionClient` を共用する。`Session` で索引再構築と通常登録に使うモデルを再利用する。 |
| スキップ管理 | `imdex image skip` | 画像操作の起動処理、スキップ管理 | `Config`、画像の ID・世代 | 設定・解除は SQLite の短い書き込みトランザクションで行う。一覧は読取専用接続を使う。 |
| 物体情報補間 | `imdex enrich` | `enrich`、`source`、`llm::enrichment` | `Config`、`enrich::Enricher<'a>`、`Extractor<'a>`、`VisionClient` | 更新と共通の JPEG 準備と画像解析クライアントで照会する。`Enricher` が `Extractor` を所有し、`Extractor` が初回の照会でクライアントを作る。 |
| 検索 | `imdex search` | `search`、`vector` | `Config`、`Search<'a>`、`Reference`、`Query<'a>` | 共通設定から管理ルートを得て、`core::db` で読取専用接続を開く。`Search` が参照写真と検索結果を同じスナップショットで照合し、意味・画像類似検索で `embedding` を使う。 |

## 3. 同期とエラー境界

- SQLite の WAL で読み取りと書き込みを並行させる。SQLite は書き込みを直列化し、スキャン、監視、補間、スキップ管理、更新結果の確定はそれぞれ短い書き込みトランザクションで行う。監視イベントに対する再確認と、再走査の照合の競合は状態行の世代で検出する。対象候補判定は監視・スキャンで共有する。
- 推論、逆ジオコーディング、Embedding 生成は DB 書き込みの外で実行する。REST 境界では async クライアントを想定し、SQLite や CPU 上の同期処理と分ける。監視は Linux の `notify` が返す移動の `Both`、または同じトラッカーの `From`・`To` を利用する。同じ移動を重複適用せず、ディレクトリ移動は配下のパス更新と移動先の照合を行う。通知を対応付けられない場合や再走査要求時は再照合する。固定 Linux 環境ではローカルファイルロックについて、別プロセスからの取得競合と保持側を強制終了した後の再取得を確認した。
- 常駐監視は通知の登録後に初期再照合を行う。片側の移動通知は250ミリ秒の照合期間を設ける。Linux ではデバイス番号と inode を照合する。Windows では、改名前後の通知と、フォルダー間の移動を示し得る削除・追加通知を、ボリュームシリアルと128ビットのファイル ID で一意に照合する。移動元には直前に DB へ反映した識別値を使い、移動先の実体を反映前に再確認する。片側のまま期限を迎えた通知や曖昧な組は再照合する。その際、Windows で旧名が登録済みの実体を指し、親ディレクトリの列挙で旧綴りが消えて新しい綴りが一意に確認できた場合は、大小文字だけの改名として実体を照合する。通知欠落や受信キューの超過では再購読して全体を再照合する。Windows の再解析ポイントの先は走査しない。
- 抽出開始時の ID・世代と保存時の状態が異なる場合は古い結果を破棄する。技術検証では更新中断、再実行、名前変更・削除との競合を確認する。
- 通常抽出では画像準備、外部照会、要約 Embedding と SQLite 書き込みを別の画像間で重ねる。同時に扱う抽出対象は最大3件。画像解析の同時数には `llm.max_concurrent_requests` を使い、再試行は同じ画像の枠で扱う。DB 書き込みは単一の接続に集約し、画像の ID・世代と読み取り時のファイルハンドルを確定まで保持する。
- `imdex update` は設定された稼働時間を単調時計で測る。稼働時間を超えた後は次の対象を投入する前にキューを回収し、DB の書き込みを終えてから休止する。索引再構築でも同じ時刻を引き継ぎ、個別の再計算の間、または索引を公開するトランザクションの前に休止する。
- 画像解析に送る JPEG は、総画素数の上限に収まるよう縮小し、その後に Exif の向きを適用する。変換した画像は向きタグを持たない。Exif 情報の読み取りと画像 Embedding は元 JPEG を使い、矩形なし再試行は最初と同じ送信画像を使う。
- 内部の成否返却はコーディング規約どおり `anyhow::Result` を基本とし、外部 API と CLI の境界では処理失敗、再処理可能な対象、引数の誤りを区別できるようにする。

### 3.1 画像解析の保存状態と補間

- 更新の3モードは共通の Rust 型で表現する。CLI と設定の値を解決してからプロンプトを組み立て、[CLI仕様](CLI_SPECS.md) に従って再試行する。実際に要求した項目を採用し、`restricted` では物体リストを、`normal` では矩形を未取得にする。タグ・要約と各検索索引は通常の登録経路で確定する。
- 物体リストは `Option<Vec<DetectedObject>>`、個数は `Option<u64>`、矩形は `Option<Vec<[f64; 4]>>` で表現する。型や範囲の検証で要素を除く前に、入力が明示的な空配列かを判定する。`imdex update` と `imdex enrich` は、物体型、送信用 JPEG の正規化、画像解析クライアントを共用し、[DB仕様](DB_SPECS.md) の欠損・空結果の対応を使う。
- 補間候補の選択時と処理着手前に、同じ ID・現行世代のスキップ設定を照合する。有効な設定があれば対象から除外する。開始時に設定で除外した画像を実行中に `imdex image skip clear` で解除した場合は、次回の `imdex enrich` の対象選択で現行世代に残る欠損を確認する。
- 補間対象を選んだら、更新の `full` の初回プロンプトで画像全体を1回照会する。応答は更新と共通の規則で検証し、物体リスト全体を置き換える。応答に要約・タグが含まれていても、保存に使うのは物体リストだけとなる。物体リストの欠損、応答形式の不正、通信失敗時は既存値を保持する。
- 画像の読み込みと解析は書き込みトランザクションの外で行う。確定時に現行の ID・世代、ファイル実体、現在の欠損を照合する。さらに、同じ書き込みトランザクションでスキップ設定を再照合し、有効な設定があれば取得済みの応答を破棄する。補間の書き込みは `objects_json` に限る。

### 3.2 更新対象の選択とスキップ

同じカタログに対する更新コマンドの多重実行を防ぐファイルロックは、`imdex update` だけが取得する。対象選択の前に管理ルートの `.imdex/update.lock` を取得し、終了まで保持する。

対象選択では、現存、現行世代、メタ情報の登録世代、地名状態とスキップ設定を同じ読取スナップショットで照合する。通常登録または地名再試行が必要なファイルに有効な設定があれば、そのファイルの処理をまとめて保留する。削除後処理は削除済みの ID と世代を選ぶ。

| 対象 | 処理 |
| --- | --- |
| 現行世代のメタ情報が未登録でスキップ設定が無効 | 通常登録する。有効な Exif 座標があれば地名照会を行い、他のメタ情報とともに登録する。 |
| メタ情報が現行世代で登録済み、地名が再試行待ちでスキップ設定が無効 | 登録済み座標を使って地名だけを照会し、地名と地名状態を更新する。 |
| 通常登録または地名再試行が必要でスキップ設定が有効 | ファイル単位で保留する。 |
| 削除済み | 削除後処理を行う。 |

地名の確定結果は取得済み、該当なし、有効な GPS なしを指す。地名照会の一時失敗は `retry` として次回へ回し、同じ更新実行中に対象を再選択しない。スキップ設定を解除した後は、現行世代の通常登録か、必要な地名再試行を選ぶ。

スキップ件数は、最初の対象選択で通常登録または地名再試行の候補から設定によって除外した現存ファイルを、1ファイル1件で数える。処理が不要な画像、削除後処理、カタログ全体の索引再構築、対象選択後の再確認で保留した画像は集計の対象外とする。件数の集計には対象選択で参照した DB の状態を使う。終了時の要処理件数は、その時点で実行可能な対象を数える。

### 3.3 スキップ管理と保存時の競合

設定・解除は SQLite の短い書き込みトランザクションで、指定画像が現存し、解決した ID と世代が現行かを再確認して該当行を変更する。新規設定で理由を省略すれば未設定とし、同じ ID・世代の再設定で理由を省略すれば既存の理由を保持する。指定した理由は既存の理由を置き換える。現行世代の設定がない場合の解除は成功とする。設定・解除による書き込みはスキップ設定の行に限る。一覧は読取専用トランザクションで現在のパスと有効な設定を取得する。

`imdex update` の対象選択後に、選択したファイルの同じ ID・世代へ `imdex image skip set` で設定された場合に備え、処理着手前と結果保存時に対象の現存・ID・世代とスキップ設定を再照合する。着手前に有効な設定を確認した対象は保留する。JPEG 読み込み、外部照会、Embedding は書き込みトランザクションの外で実行する。すでに始まった外部照会は完了させ、結果保存時の書き込みトランザクションで設定が有効なら結果を破棄する。

開始時にスキップ設定で除外されたファイルを `imdex update` の実行中に `imdex image skip clear` で解除した場合、その実行は開始時の対象リストで進める。次回の `imdex update` の対象選択で、現行世代に残る通常登録または地名再試行を選ぶ。

通常登録の確定時には、現行のパスが指すファイル実体も照合し、メタ情報・タグ・全文索引・ベクトル索引・処理済み世代を同じ書き込みトランザクションで更新する。登録済み地名の再試行では登録世代・登録座標・地名状態も照合し、地名と地名状態を確定する。

同じ ID・世代を維持する改名・移動は新しいパスで照合し、スキップ設定を引き継ぐ。旧世代の設定は次回の更新で整理し、削除後処理では状態行と一緒に関連行を消去する。照合に失敗した結果は破棄し、再実行ではその時点の現行世代の状態から残る処理を選ぶ。

## 4. ビルドと依存境界

- SCM 連携の `windows-service` と Windows API の `windows-sys` は Windows ターゲットで使う。`service_test_catalog` は実機検証用の example として監視製品と別にビルドする。
- Cargo の仮想ワークスペースで `resolver = "3"` を指定し、共有ライブラリと2件のコマンドパッケージを定義する。
- 固定 Linux aarch64 環境で `cargo check --workspace` と `cargo build --workspace` を行う。別のビルド出力先で `cargo build -p imdex-watch` を実行し、`cargo tree -p imdex-watch -e normal,build` とリンク結果で常駐監視の依存境界を確認する。監視の依存に手動パッケージ、画像解析・Embedding の依存が含まれていないことを確認する。`cargo tree -p core --no-default-features` で `core` 単体からの `clap` の分離を確認する。機能依存の導入後も同じ確認を行う。
- 前ミッションの MS3 の一時構成では、共有 `core` に rusqlite、監視に notify、更新・検索側に Embedding、更新側に HTTP と `revgeo` を置いた。`imdex-watch` の単体・全体ビルド結果を照合し、この配置を当時の OP2 の実装に引き継いだ。Lemonade の画像付き REST 動作は実機で確認済み。`async-openai` を使う製品クライアントの組み込みは当時の OP2 の確認項目とした。
