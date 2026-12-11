# 設定ファイル仕様書

## 1. 読み込みと優先順位

1. 共通設定ファイルを `--config <FILE>`（短縮形 `-c <FILE>`）、環境変数 `IMDEX_CONFIG`、`$XDG_CONFIG_HOME/imdex/config.toml` の順で選ぶ。XDG が未設定なら OS の既定設定ディレクトリ配下の `imdex/config.toml` を使う。読み込み時に明示指定したファイルを読めない場合は診断する。既定ファイルが存在しない場合は既定値を使う。
2. 管理ルートを `--root` または共通設定の `catalog.root` から決める。両方ある場合は `--root` を優先する。DB はそのルート直下の `.imdex/imdex.sqlite3` を使う。
3. `<管理ルート>/.imdex/config.toml` があれば、ローカル設定として読み込む。指定された項目ごとに共通設定・既定値を上書きし、省略された項目は引き継ぐ。ローカル設定に `[catalog]` が含まれる場合は、ファイル名と原因を診断して終了する。ローカル設定が存在しない場合は処理を続ける。存在する設定ファイルの読み込み・構文エラーは診断する。
4. `IMDEX_LLM_BASE_URL` など、対応する環境変数を設定の合成後に適用する。CLI に対応する設定値は明示した CLI 値を優先する。認証トークンは専用の環境変数から取得する。

相対パスは、その値を指定した設定ファイルの親を基準にする。CLI の相対パスと `IMDEX_CONFIG` から指定した設定ファイルの相対パスは、実行時の作業ディレクトリを基準にする。

### 1.1 共通設定の作成

`imdex-init` は上記と同じ優先順位で共通設定の作成先を選ぶ。位置引数で受け取った画像ディレクトリの絶対パスを `catalog.root` として保存する。

作成先に既存ファイルがある場合、既定では対象パスを示してエラーにする。`--overwrite` を指定した場合は新しい共通設定でファイル全体を置き換える。書き込みは DB の初期化または確認が成功した後に行う。ローカル設定は、項目単位で上書きしたいときにユーザーが管理ルートへ配置する。

指定した作成先が、対象ルートのローカル設定、DB または DB の付随ファイルと同じ場合はエラーにする。
コマンドが使用する `.imdex/log/` ディレクトリ自体と、その中のログ・ロックの名前も作成先との衝突を診断する。
作成先のシンボリックリンクがこれらを指す場合もエラーにする。それ以外の既存のシンボリックリンクへの明示上書きでは、リンクそのものを共通設定に置き換える。
DB の準備後に共通設定の公開だけが失敗した場合は、初期化済みの DB を保持する。再実行時は DB の互換性を確認して共通設定の公開を試みる。

## 2. 項目案

| 項目 | 意味 |
| --- | --- |
| `catalog.root` | 管理ルート。共通設定ファイルまたは `--root` で指定する。 |
| `llm.provider` | ローカル LLM の API プロバイダ。初期候補は OpenAI 互換。 |
| `llm.base_url` | LLM の API 基点。固定環境では Windows x64 上の Lemonade Server のアドレスを指定する。`IMDEX_LLM_BASE_URL` が設定されている場合はこの値を上書きする。 |
| `llm.model` | プロバイダ上の画像解析モデル ID。Lemonade Server での初期候補は `qwen3vl-it-4b-FLM`。 |
| `llm.output_language` | 要約・タグ・物体名の出力言語。試用版の既定は `ja`。日本語と英語の出力指定を合成 JPEG で確認した。 |
| `llm.max_image_pixels` | 画像解析 API へ送る JPEG の総画素数上限。正の整数で指定し、既定は `500000`。上限を超える画像は縦横比を保って縮小する。 |
| `llm.prompt_mode` | `imdex-update` の初回画像解析モード。文字列の `full`、`normal`、`restricted` を指定する。優先順位は `--prompt-mode`、ローカル設定、共通設定、既定値 `full`。要求内容と再試行は [CLI仕様](CLI_SPECS.md#22-メタ情報更新) を参照。 |
| `llm.max_concurrent_requests` | 同時に画像解析 API を利用する画像数の上限。整数の `1` または `2` で指定し、既定は `1`。各画像の再試行も同じ枠で実行する。 |
| `embedding.image_model`、`embedding.text_model` | 画像・テキストそれぞれのモデル。索引に使用したモデルとの対応が必要。試用の初期候補は DB 仕様を参照する。 |
| `geocoding.provider` | 登録時に使用する逆ジオコーディングのプロバイダ。初版の候補 ID は `gsi`。`revgeo` に選択済みアダプタの設定を渡す。 |

API が認証を要求する場合は、環境変数 `IMDEX_LLM_API_KEY` から取得する案とする。スキャン・監視では LLM、Embedding、逆ジオコーディングの設定値を要求しない。更新・検索も、実行する機能が使う項目を検証する。地名付与に外部 API を利用するのは GPS 座標付き画像を更新するとき。地名検索と写真起点の近傍検索は DB の保存値を使う。

`imdex-enrich` は画像解析の接続先・モデル・出力言語・送信画像上限を共用する。補間は保存済みの欠損で対象画像を選び、要求には常に `full` の初回プロンプトを使用する。

### 2.1 Embedding モデルの事前配置

意味検索と画像類似検索では、DB の索引に対応する固定リビジョンを
Hugging Face Hub 形式のキャッシュに事前配置する。キャッシュ位置は
`HF_HUB_CACHE`、`$HF_HOME/hub`、OS のキャッシュディレクトリ配下の
`huggingface/hub` の順で選ぶ。モデルのファイルを読めない場合は、
必要なモデル ID とリビジョンを診断する。

| 用途 | モデル ID とリビジョン |
| --- | --- |
| 要約 | `intfloat/multilingual-e5-small`、`614241f622f53c4eeff9890bdc4f31cfecc418b3` |
| 画像 | `Qdrant/clip-ViT-B-32-vision`、`e0c24ed0fa57fa3e4f97f30de74c51d944036ace` |

各リポジトリの `snapshots/<リビジョン>/` に、要約モデルでは
`onnx/model.onnx`、`tokenizer.json`、`config.json`、
`special_tokens_map.json`、`tokenizer_config.json` を配置する。
画像モデルでは `model.onnx` と `preprocessor_config.json` を配置する。

## 3. 設定例

### 共通設定

```toml
[catalog]
root = "/mnt/photos"

[llm]
provider = "openai-compatible"
base_url = "http://lemonade-host:13305/v1"
model = "qwen3vl-it-4b-FLM"
output_language = "ja"

[geocoding]
provider = "gsi"
```

### ローカル設定

`<管理ルート>/.imdex/config.toml` に次の内容を置くと、初回の画像解析モードと出力言語を上書きする。

```toml
[llm]
prompt_mode = "restricted"
output_language = "en"
```

`IMDEX_LLM_BASE_URL` は設定の合成後に `llm.base_url` へ適用する。 `IMDEX_CONFIG` は共通設定ファイルの選択に使う。
