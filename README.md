# imdex

imdex は、ローカル LLM で JPEG のタグや要約、物体情報を抽出し検索環境を提供するツールです。タグ、撮影日、地名、写真の近傍、要約の全文・意味、画像の類似性で検索できます。画像の追加・変更は独立した `imdex-watch` を用いて自動的に監視させることが可能です。

## 構成

imdexはLemonade serverを用いてタグ抽出や要約の作成を行います。このため、コマンド実行環境の他にLemonade serverが動作する環境を用意する必要があります。また国土地理院逆ジオコーディングAPIを使用するのでネットワークにアクセスできる必要があります。

```mermaid
flowchart LR
    subgraph "画像ストレージホスト"
        fs@{ shape: cyl, label: "指定のディレクトリ" }
        db[("データベース")]
        watch["imdex-watch\n(サービス)"]
        imdex["imdex"]

        watch -->|監視| fs
        watch -->|ファイル情報更新| db
        imdex <-->|ファイル情報\nメタ情報\n地理情報| db
    end

    subgraph "APIプロバイダホスト"
        lemonade@{ shape: fr-rect, label: "LLM runtime\n(Lemonade server)" }
    end

    subgraph "国土地理院"
        revgeo@{ shape: fr-rect, label: "逆ジオコーディングAPI" }
    end


    lemonade -->|メタ情報| imdex
    revgeo --> |地名情報| imdex
```

なお上記のAPIプロバイダホストと画像ストレージホストは同じホストで運用可能です。

また以下のモデルでの運用を想定しています。

- `qwen3vl-it-4b-FLM`
- `gemma4-it-e4b-FLM`

## 導入手順

次の手順で導入を行います。

1. バイナリを入手する
2. 初期化
3. 初期スキャン
4. ファイル監視の開始
5. メタ情報の取得

以下に詳細を記述します。

### 1. バイナリを入手する

GitHubのリリースから使用する OS と CPU に合う配布物を入手し、`imdex` と `imdex-watch` を `PATH` が通った場所に置きます。

ソースからビルドする場合は、Rust、Cargo、C のビルドツールを用意し、リポジトリのルートで次を実行します。実行ファイルは `target/release/` に生成されます。

```sh
cargo build --release --locked
```

### 2. 初期化

管理したい既存のディレクトリを `imdex init` に指定します。Lemonade Server を `imdex` と同じマシンで既定のポート `13305` で動かす場合は、接続先を省略できます。共通設定の `llm.base_url` に `http://127.0.0.1:13305/v1` が書き込まれます。

```sh
imdex init "./photos"
```

別のマシンで動かす場合は、ホスト名や IP アドレスを `--llm-provider` に指定します。API 基点 URL も指定できます。

```sh
imdex init --llm-provider lemonade-host:13305 "./photos"
```

出力先を省略すると、`IMDEX_CONFIG` が設定されていればその場所に、未設定なら OS の既定位置に、項目の説明と既定値を含む共通設定が作成されます。[設定の保存先](docs/CONFIG_SPECS.md#11-共通設定の作成)

### 3. 写真の初期スキャン

フォルダー内の JPEG のファイル状態をカタログに登録します。この時点ではメタ情報の読み込みは行われません。

```sh
imdex scan
```

### 4. ファイル監視の開始（任意）

`imdex-watch` を実行すると、写真フォルダーの変更がリアルタイムにファイル情報データベースに反映されます。自動起動するサービスとして使う場合は、[Windows・Linux のサービス設定](docs/SERVICE_SETUP.md)を参照してください。

なお、ファイル情報データベースが更新されても`imdex update`が実行されるまでメタ情報の取得は行われません。

### 5. メタ情報の取得

Lemonade Server を起動し、手順 2 で作成された設定ファイルの `llm.base_url` を確認します。画像解析モデルには `qwen3vl-it-4b-FLM` が設定されています。接続先で別のモデルを使う場合は `llm.model` を変更します。GPS 座標付き画像の地名を取得する場合は `geocoding.provider` も設定します。次を実行すると、初回に必要な Embedding モデルの不足ファイルを Hugging Face Hub から取得します。

Embedding のリビジョンを変更する場合は、設定ファイルの `[embedding]` にある `rev` を編集します。事前配置済みのモデルも利用できます。[設定例](docs/CONFIG_SPECS.md#共通設定)・[Embedding モデルとキャッシュ](docs/CONFIG_SPECS.md#21-embedding-モデルとキャッシュ)

```sh
imdex update
```

なお、メタ情報の収集はRyzen AI 7 350をAPIプロバイダとした場合、画像一枚あたり5～8秒程度かかります。

## 検索方法

メタ情報を取得した後は、`imdex search` で写真を探せます。たとえば、要約に「橋」が含まれる写真を探すには、次を実行します。結果は画像の絶対パスで表示されます。

```sh
imdex search --full-text "橋"
```

タグが「桜」の写真を探すには `imdex search --tag "桜"`、要約の意味から探すには `imdex search --semantic "雪に覆われた山"` を使います。

撮影日、地名、基準写真からの距離、画像の類似性でも検索できます。指定方法や条件の組み合わせは、[CLI 仕様の検索条件](docs/CLI_SPECS.md#3-検索条件)を参照してください。

## メタ情報の更新
`imdex-watch`をサービスとして起動している場合は適当なタイミングで`imdex update`を実行しメタ情報の追加取得を行って下さい。
`imdex-watch`を起動していない場合は`imdex scan`でファイル走査を行った後に`imdex update`で追加取得を行って下さい。

## ライセンス
[MIT License](LICENSE)
