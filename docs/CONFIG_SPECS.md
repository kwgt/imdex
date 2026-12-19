# 設定ファイル仕様書

## 1. 読み込みと優先順位

1. 位置引数が通常ファイルの場合は、そのファイルを共通設定として選ぶ。位置引数がディレクトリの場合と省略時は、`IMDEX_CONFIG`、OS の既定位置の順で共通設定を選ぶ。Linux の既定位置は有効な `XDG_CONFIG_HOME` がある場合は `$XDG_CONFIG_HOME/imdex/config.toml`、未設定の場合は `$HOME/.config/imdex/config.toml`。他の OS は既定設定ディレクトリ配下の `imdex/config.toml` を使う。
2. ディレクトリの位置引数があれば、それを管理ルートとする。通常ファイルを指定した場合と省略時は、選んだ共通設定の `catalog.root` から管理ルートを決める。この項目の欠落、空文字列、型の不一致、非ディレクトリを診断する。DB はそのルート直下の `.imdex/database.sqlite3` を使う。
3. `<管理ルート>/.imdex/config.toml` があれば、ローカル設定として読み込む。指定された項目ごとに共通設定・既定値を上書きし、省略された項目は引き継ぐ。ローカル設定に `[catalog]` が含まれる場合は、ファイル名と原因を診断して終了する。
4. `IMDEX_LLM_BASE_URL` など、対応する環境変数を設定の合成後に適用する。CLI に対応する設定値は明示した CLI 値を優先する。認証トークンは専用の環境変数から取得する。

位置引数の通常ファイルまたは `IMDEX_CONFIG` で明示したファイルを読み込めない場合は、その指定と原因を診断して終了する。空の `IMDEX_CONFIG` も明示指定のエラーとする。OS の既定ファイルとローカル設定は読み込み時の `NotFound` を未配置として扱う。参照先が欠損したリンクも含む。読取権限や構文のエラーなどは対象ファイルと原因を診断する。

設定に記した相対パスは、その値を指定した設定ファイルのパスの親ディレクトリを基準とする。共通設定をシンボリックリンクで指定した場合、`catalog.root` の基準は指定したリンクの親とする。CLI の相対パスと `IMDEX_CONFIG` に指定した相対パスは、実行時の作業ディレクトリを基準とする。

| 操作・引数 | 対象の設定 | 処理 |
| --- | --- | --- |
| 既存カタログを開く操作にディレクトリを指定 | 共通設定の `catalog.root` | 指定ディレクトリを管理ルートとし、共通設定の `catalog.root` は管理ルートの決定に使わない。共通設定にある他の項目は読み込む。 |
| 既存カタログを開く操作に通常ファイルを指定 | 共通設定の選択 | 指定ファイルを使う。`IMDEX_CONFIG` と OS の既定位置は共通設定の選択に使わない。 |
| `imdex init <TARGET-DIR>` | 出力する `catalog.root` | 指定ディレクトリの絶対パスを新しい共通設定に記録する。 |
| `imdex init --llm-provider <ADDRESS>` | 出力する `llm.base_url` | 指定を API 基点 URL にして記録する。省略した場合は `http://127.0.0.1:13305/v1` を記録する。 |
| `imdex init --config-output <FILE>` | 共通設定の出力先 | 出力先の選択で `IMDEX_CONFIG` と OS の既定位置より優先する。 |
| `imdex init --overwrite` | 出力先の既存共通設定 | 既存の項目を取り込まず、ファイル全体を新しい共通設定に置き換える。 |
| `imdex update --prompt-mode <MODE>` | `llm.prompt_mode` | 明示したモードで初回画像解析の設定を上書きする。 |
| `imdex update --interval <WORK> <REST>` | `update.interval` | 明示した稼働時間と休止時間の組で上書きする。 |
| `imdex enrich` | `llm.prompt_mode` | この項目は使わず、補間では `full` の初回プロンプトを使用する。 |
| `imdex --log-level <LEVEL>`、`imdex --log-tee` | TOML の設定項目 | 対応する TOML 項目はない。ログレベルの明示指定は `RUST_LOG` より優先し、並行出力は CLI で切り替える。 |

### 1.1 共通設定の作成

`imdex init` は `--config-output`、`IMDEX_CONFIG`、OS の既定位置の順で共通設定の作成先を選ぶ。位置引数で受け取った画像ディレクトリの絶対パスを `catalog.root` として保存する。

`llm.base_url` には `--llm-provider` から決めた API 基点 URL を保存する。入力形式と補完規則は [CLI 仕様 §2.1](CLI_SPECS.md#21-管理ルート初期化) に従う。省略時の `http://127.0.0.1:13305/v1` は、新規作成または `--overwrite` で生成するファイルに書き込む値とする。実行時は設定の合成後に `IMDEX_LLM_BASE_URL` を適用する。

生成する TOML では各テーブルの直前に、説明を `#` だけの行で挟んだ日本語の見出しを置く。テーブル宣言の後に空行を置き、各項目の直前に日本語の説明を付ける。`[catalog]`、`[llm]`、`[embedding]`、`[update]` の項目を有効な設定行として出力する。`llm.provider` に `openai-compatible`、`llm.model` に `qwen3vl-it-4b-FLM`、`llm.prompt_mode` に `normal` を設定する。Embedding の2項目には §2.1 のモデル名と既定リビジョンを設定する。`update.interval` は稼働300秒・休止30秒を出力する。代替 LLM モデル `gemma4-it-e4b-FLM` と `geocoding.provider` はコメントアウトした設定例として出力する。出力形式は [§3 の共通設定例](#共通設定) を参照する。

Linux の既定位置は `$XDG_CONFIG_HOME/imdex/config.toml`（`XDG_CONFIG_HOME` が未設定の場合は `~/.config/imdex/config.toml`）、Windows では `%APPDATA%\imdex\config.toml`。

作成先に既存ファイルがある場合、既定では対象パスを示してエラーにする。`--overwrite` を指定した場合は新しい共通設定でファイル全体を置き換える。書き込みは DB の初期化または確認が成功した後に行う。ローカル設定は、項目単位で上書きしたいときにユーザーが管理ルートへ配置する。

指定した作成先が、対象ルートのローカル設定、DB または DB の付随ファイルと同じ場合はエラーにする。
コマンドが使用する `.imdex/log/` ディレクトリ自体と、その中のログ・ロックの名前も作成先との衝突を診断する。
作成先のシンボリックリンクがこれらを指す場合もエラーにする。それ以外の既存のシンボリックリンクへの明示上書きでは、リンクそのものを共通設定に置き換える。
DB の準備後に共通設定の公開だけが失敗した場合は、初期化済みの DB を保持する。再実行時は DB の互換性を確認して共通設定の公開を試みる。

### 1.2 Windows サービスのカタログ指定

`imdex-watch --win-service` には、ローカルディスク上の管理ルートまたは共通設定の絶対パスを渡す。共通設定を渡す場合は `catalog.root` をその設定の配置先に基づいて解決し、管理ルートもローカルディスク上に置く。サービス実行アカウントの環境で設定を解決するため、対話セッションのカレントディレクトリやネットワークドライブの割り当てに依存しないパスを使う。

サービス実行アカウントには、実行ファイルの実行権限、親ディレクトリ・設定・画像の読み取りに必要な権限、`.imdex/` 内の DB・WAL・SHM・作業ログ・ロックの更新に必要な権限を与える。作業ログを開けない場合はサービスが起動に失敗する。原因は SCM の終了情報と Application イベントログのイベント ID・挿入データで確認でき、イベントソースの事前登録は不要。

## 2. 項目案

| 項目 | 意味 |
| --- | --- |
| `catalog.root` | 管理ルート。共通設定から読み込み、ディレクトリの位置引数を指定した場合はそのディレクトリを優先する。 |
| `llm.provider` | ローカル LLM が提供する API の種類。対応する値は `openai-compatible`。 |
| `llm.base_url` | LLM の API 基点。`imdex init` は `--llm-provider` の指定からこの値を決める。`IMDEX_LLM_BASE_URL` が設定されている場合は実行時にこの値を上書きする。 |
| `llm.model` | プロバイダ上の画像解析モデル ID。Lemonade Server での候補は `qwen3vl-it-4b-FLM` と `gemma4-it-e4b-FLM`。 |
| `llm.output_language` | 要約・タグ・物体名の出力言語。既定は `ja`。日本語と英語の出力指定を合成 JPEG で確認した。 |
| `llm.max_image_pixels` | 画像解析 API へ送る JPEG の総画素数上限。正の整数で指定し、既定は `500000`。上限を超える画像は縦横比を保って縮小する。 |
| `llm.prompt_mode` | `imdex update` の初回画像解析モード。文字列の `full`、`normal`、`restricted` を指定する。優先順位は `--prompt-mode`、ローカル設定、共通設定、既定値 `full`。要求内容と再試行は [CLI仕様 §2.2](CLI_SPECS.md#22-メタ情報更新) を参照。 |
| `llm.max_concurrent_requests` | 同時に画像解析 API を利用する画像数の上限。整数の `1` または `2` で指定し、既定は `1`。各画像の再試行も同じ枠で実行する。 |
| `embedding.image_model`、`embedding.text_model` | 画像・要約それぞれのモデル ID とリビジョン。指定形式と既定値は §2.1 を参照。 |
| `update.interval` | `imdex update` の稼働時間 `work` と休止時間 `rest`。秒単位の正の整数を両方指定する。ローカル設定は `interval` 全体を上書きする。CLI と共通・ローカル設定のいずれにも指定がなければ休止なし。 |
| `geocoding.provider` | 登録時に使用する逆ジオコーディングのプロバイダ。初版の候補 ID は `gsi`。`revgeo` に選択済みアダプタの設定を渡す。 |

API が認証を要求する場合は、環境変数 `IMDEX_LLM_API_KEY` から取得する案とする。スキャン・監視では LLM、Embedding、逆ジオコーディングの設定値を要求しない。更新・検索も、実行する機能が使う項目を検証する。地名付与に外部 API を利用するのは GPS 座標付き画像を更新するとき。地名検索と写真起点の近傍検索は DB の保存値を使う。

`imdex enrich` は画像解析の接続先・モデル・出力言語・送信画像上限を共用する。補間は保存済みの欠損で対象画像を選び、要求には常に `full` の初回プロンプトを使用する。

### 2.1 Embedding モデルとキャッシュ

各モデルは `name` と `rev` を持つテーブルで指定できる。`name` は下表の対応モデル ID、`rev` は40桁の16進数のコミット ID。`rev` またはモデル項目全体を省略すると、下表の既定リビジョンを使う。従来の文字列形式（例 `image_model = "Qdrant/clip-ViT-B-32-vision"`）も既定リビジョンを使う。共通設定とローカル設定がともにテーブル形式の場合は `name` と `rev` を項目単位で合成する。文字列とテーブルを切り替える場合は項目全体を置き換える。

| 用途 | モデル ID と既定リビジョン |
| --- | --- |
| 要約 | `intfloat/multilingual-e5-small`、`614241f622f53c4eeff9890bdc4f31cfecc418b3` |
| 画像 | `Qdrant/clip-ViT-B-32-vision`、`e0c24ed0fa57fa3e4f97f30de74c51d944036ace` |

`imdex update` と意味・画像類似検索でモデルを初めて読み込むときに、必要なファイルをキャッシュで確認する。不足分は Hugging Face Hub から指定のコミット ID で取得し、転送完了後に公開する。事前配置済みのファイルはそのまま使え、必要なファイルがそろっていれば Embedding の取得に通信は発生しない。読み込みや取得に失敗した場合は、モデル ID・リビジョン・対象ファイルを診断する。

キャッシュ位置は `HF_HUB_CACHE`、`$HF_HOME/hub`、OS のキャッシュディレクトリ配下の `imdex/huggingface/hub` の順で選ぶ。各モデルの `models--<所有者>--<名前>/snapshots/<リビジョン>/` 以下に、要約モデルでは `onnx/model.onnx`、`tokenizer.json`、`config.json`、`special_tokens_map.json`、`tokenizer_config.json`、画像モデルでは `model.onnx` と `preprocessor_config.json` を置く。

リビジョンを変更した場合は、`imdex update` で該当種類の索引を再構築する。新しいリビジョンは既存のモデルと同じファイル構成・出力次元に対応する必要がある。検索時の設定と DB の索引プロファイルが一致しない場合は `imdex update` を案内する。

## 3. 設定例

### 共通設定

Windows で `--llm-provider` を省略した場合の生成例。

```toml
#
# カタログ情報
#
[catalog]

# 管理対象とするディレクトリのパス
root = '\\?\P:\photo'

#
# 画像解析 LLM
#
[llm]

# LLM が提供する API の種類
provider = "openai-compatible"

# LLM API の接続先
base_url = "http://127.0.0.1:13305/v1"

# 接続先で使用する画像解析モデルの ID（代替を使う場合は値を変更）
model = "qwen3vl-it-4b-FLM"
# model = "gemma4-it-e4b-FLM"

# 要約・タグ・物体名の出力言語
output_language = "ja"

# 画像解析 API に送信する JPEG の総画素数上限
max_image_pixels = 500000

# 初回の画像解析モード（full、normal、restricted）
prompt_mode = "normal"

# 同時に画像解析 API を利用する画像数の上限（1 または 2）
max_concurrent_requests = 1

#
# Embedding
#
[embedding]

# 画像の Embedding に使用するモデル ID とコミット ID
image_model = { name = "Qdrant/clip-ViT-B-32-vision", rev = "e0c24ed0fa57fa3e4f97f30de74c51d944036ace" }

# 要約の Embedding に使用するモデル ID とコミット ID
text_model = { name = "intfloat/multilingual-e5-small", rev = "614241f622f53c4eeff9890bdc4f31cfecc418b3" }

#
# メタ情報更新
#
[update]

# SSD を過熱から保護するための稼働時間と休止時間（秒）
# SSD が過熱しない環境や HDD では不要です。この行をコメントアウトできます。
interval = { work = 300, rest = 30 }

#
# 逆ジオコーディング
#
[geocoding]

# GPS 座標から地名を取得するプロバイダ
# provider = "gsi"
```

接続先で別の画像解析モデルを使う場合は `llm.model` の値を変更する。GPS 座標付き画像の地名を取得する場合は `geocoding.provider` を設定する。

### ローカル設定

`<管理ルート>/.imdex/config.toml` に次の内容を置くと、初回の画像解析モードと出力言語を上書きする。

```toml
[llm]
prompt_mode = "restricted"
output_language = "en"
```

`IMDEX_LLM_BASE_URL` は設定の合成後に `llm.base_url` へ適用する。既存の共通設定は `imdex scan ./photos.toml` のように位置引数で指定できる。管理ルートも指定する場合は `IMDEX_CONFIG=./photos.toml imdex scan /mnt/photos` のように環境変数を組み合わせる。

## 4. OpenAPI Schema Object による定義

以下の YAML は、設定ファイルの TOML を読み込んだ後のデータ構造を表す。共通設定には `CommonConfig`、ローカル設定には `LocalConfig` を使う。ファイルごとに設定を省略できる。位置引数から管理ルートを得られない場合の `catalog.root` や、画像解析を行うときの `llm.provider`、`llm.base_url`、`llm.model` など、実行方法によって必要になる項目は設定合成後に確認する。既定値は設定を合成した後に該当する値が未指定の場合に適用する。CLI と環境変数による選択・上書きは §1 に従う。

```yaml
openapi: 3.1.1
info:
  title: imdex 設定スキーマ
  version: 0.2.0
paths: {}
components:
  schemas:
    CommonConfig:
      allOf:
        - $ref: '#/components/schemas/ConfigFields'
        - type: object
          properties:
            catalog:
              $ref: '#/components/schemas/Catalog'
    LocalConfig:
      allOf:
        - $ref: '#/components/schemas/ConfigFields'
        - type: object
          not:
            required: [catalog]
    ConfigFields:
      type: object
      properties:
        llm:
          $ref: '#/components/schemas/Llm'
        embedding:
          $ref: '#/components/schemas/Embedding'
        update:
          $ref: '#/components/schemas/Update'
        geocoding:
          $ref: '#/components/schemas/Geocoding'
    Catalog:
      type: object
      properties:
        root:
          type: string
          minLength: 1
          description: カタログの管理ルート。位置引数が管理ルートを指定していないときに必要。
    Llm:
      type: object
      properties:
        provider:
          type: string
          enum: [openai-compatible]
        base_url:
          type: string
          format: uri
          description: HTTP(S) の API 基点。ユーザー情報、クエリー、フラグメントは含めない。
        model:
          type: string
          minLength: 1
        output_language:
          type: string
          minLength: 1
          default: ja
        max_image_pixels:
          type: integer
          minimum: 1
          default: 500000
        prompt_mode:
          type: string
          enum: [full, normal, restricted]
          default: full
        max_concurrent_requests:
          type: integer
          enum: [1, 2]
          default: 1
    Embedding:
      type: object
      properties:
        image_model:
          oneOf:
            - const: Qdrant/clip-ViT-B-32-vision
            - type: object
              required: [name]
              properties:
                name:
                  const: Qdrant/clip-ViT-B-32-vision
                rev:
                  $ref: '#/components/schemas/ModelRevision'
        text_model:
          oneOf:
            - const: intfloat/multilingual-e5-small
            - type: object
              required: [name]
              properties:
                name:
                  const: intfloat/multilingual-e5-small
                rev:
                  $ref: '#/components/schemas/ModelRevision'
    ModelRevision:
      type: string
      pattern: '^[0-9A-Fa-f]{40}$'
    Update:
      type: object
      properties:
        interval:
          type: object
          required: [work, rest]
          properties:
            work:
              type: integer
              minimum: 1
              description: 休止までの稼働時間（秒）。
            rest:
              type: integer
              minimum: 1
              description: 休止時間（秒）。
    Geocoding:
      type: object
      properties:
        provider:
          type: string
          enum: [gsi]
```
