# DB 仕様書

## 1. 配置とアクセス

管理ルート直下の `.imdex/` を作業領域とし、SQLite ファイルを `<root>/.imdex/database.sqlite3` に置く。`imdex init` が作業領域を用意し、DB がなければスキーマ版とパス形式を記録した空の DB を初期化する。初期化済みの DB があれば再利用する。スキャン・監視・更新・補間・検索・スキップ管理は初期化済みの DB を開く。検索とスキップ一覧は読取専用で開く。

新規 DB のパス形式は `portable-utf8-v1`。両ベクトル索引と、設定仕様にある既定モデルの ID・固定リビジョン・次元・距離尺度を記録した `embedding_profile` を初期化時に用意する。既存の互換 DB を再利用するときは保存済みの形式とプロファイルを保持する。

| コマンド | ファイル状態管理 | メタ情報管理 |
| --- | --- | --- |
| 管理ルート初期化 | カタログとファイル状態テーブルの初期化 | メタ情報テーブル・索引の初期化 |
| スキャン・監視 | 対象ファイルの読取・更新 | — |
| メタ情報更新 | 現行状態の参照、処理済み世代と削除処理の更新 | メタ情報・索引の読取・更新、現行世代のスキップ設定の参照と旧設定の整理 |
| 物体情報補間 | 現行状態の参照、ファイル実体と世代の照合 | 現行世代のスキップ設定の参照、`objects_json` の読取・更新 |
| 検索 | 現行世代・有効なパスの照合 | 条件検索・索引の読取 |
| スキップ設定・解除 | 現存・現行世代とパスの照合 | 現行世代の設定・解除 |
| スキップ一覧 | 現存・現行世代とパスの照合 | 有効な設定の読取 |

ローカルの SQLite ファイルには WAL を採用し、読み取りと書き込みを並行できるようにする。同時に書き込める接続は1つとし、更新結果の確定、スキップ設定・解除、監視の状態更新などの書き込みは SQLite が直列化する。各接続で外部キー制約を有効にする。複数の索引を参照する検索は同じ読取トランザクションで現行世代を照合する。通常登録などの書き込み確定範囲は §5 に示す。

リムーバブルディスク上のカタログは同時に1台のホストで開く。別のホストへ引き渡す前に全接続を閉じ、安全に取り外す。WAL が残るときは DB と一緒に保持する。

Windows サービスのカタログは Windows ホストのローカルディスクに置く。DB と関連する WAL・SHM は同じ作業領域で扱い、停止時は開始済みの書き込みを確定またはロールバックしてから接続を閉じる。

## 2. ファイル状態管理

| テーブル | 列と制約 |
| --- | --- |
| `catalog` | 管理単位を表す1行。 `id INTEGER PRIMARY KEY` は1、`schema_version INTEGER NOT NULL` は2。 `path_format TEXT NOT NULL` にパス形式を保持する。 |
| `file_state` | `file_id INTEGER PRIMARY KEY AUTOINCREMENT`、`relative_path BLOB NOT NULL`、`generation INTEGER NOT NULL`（1以上）、`present INTEGER NOT NULL`（0または1）、`size_bytes INTEGER`、`modified_sec INTEGER`、`modified_nsec INTEGER`、`processed_generation INTEGER`。処理済み世代は NULL または現行世代以下。現存行の `relative_path` に部分ユニーク索引を設ける。 |

`relative_path` は管理ルート起点の相対パス。実行時に指定したルートに結合して画像を参照する。DB はホスト固有の絶対ルートを保持しない。Windows/Linux 共通形式 `portable-utf8-v1` は UTF-8 の `/` 区切りを BLOB に保存する。共通形式で扱えない名前や名前の衝突を診断する。Linux 固有のファイル名バイト列を保持するカタログは、別のパス形式で識別する。

ID と世代の組で抽出結果を照合し、削除後に同名で追加されたファイルには新規 ID を割り当てる。部分ユニーク索引を使い、削除済みの旧行はメタ情報の整理まで保持できるようにする。

Windows の改名・移動で照合するボリュームシリアルと128ビットのファイル ID は、監視プロセスの観測に使う。スキーマ版2にはこれらを保存しない。移動後も `file_id`・世代が同じなら、その組に保存済みのスキップ設定が有効となる。途中で停止した走査の結果は欠落や世代変更の確定に使わない。

通常のメタ情報登録候補は `present = 1` で `processed_generation` が未設定か `generation` と異なる行。この候補と登録済みの地名再試行候補について、現存行と同じ `file_id`・`generation` の設定が有効なら処理を保留する。削除された行は `present = 0` とし、更新コマンドが関連するメタ情報と索引を整理する。削除済みの ID は再利用しない。

## 3. メタ情報管理

| テーブル | 列と制約 |
| --- | --- |
| `image_metadata` | `file_id INTEGER PRIMARY KEY`（`file_state.file_id` を参照）、`source_generation INTEGER NOT NULL`、`captured_local TEXT`、`offset_minutes INTEGER`、`latitude REAL`、`longitude REAL`、`place_name TEXT`、`place_status TEXT NOT NULL`、`summary TEXT`、`summary_language TEXT`、`objects_json TEXT`。取得できない値は NULL。座標は有効な緯度・経度を1組で保存する。 |
| `image_tags` | タグの逆引き用。 `file_id` は `image_metadata.file_id` を参照し、`kind TEXT`（撮影対象・撮影状況）と非空の `tag TEXT` を持つ。主キーは `(file_id, kind, tag)`。 |
| `embedding_profile` | `kind TEXT PRIMARY KEY`（画像・要約）、`model_id TEXT`、`model_revision TEXT`、`dimension INTEGER`（正）、`metric TEXT`。画像・要約のベクトルはそれぞれの索引に保存する。 |

物体情報は画像1枚の `objects_json` にまとめる。各要素は物体名 `name` を持ち、得られた場合は個数 `count` と画像内位置 `boxes` を保持する。

| 項目 | 未取得 | 明示的な空結果 | 値あり |
| --- | --- | --- | --- |
| `objects_json` | SQL の `NULL` | JSON の `[]` | 物体エントリの配列 |
| 各物体の `count` | JSON のフィールド省略 | — | 正の整数 |
| 各物体の `boxes` | JSON のフィールド省略 | JSON の `[]` | 矩形の配列 |

明示的な空配列は、物体リストでは物体なし、矩形では提示できる矩形なしという有効な応答を表す。要求を省いた値、応答にない値、型や範囲が不正な値は未取得とする。非空配列の全要素を検証で除いた場合も未取得とする。有効な要素がある配列は、その要素を保存する。取得状態は `objects_json` に表し、補間対象は保存値から選ぶ。

矩形は左上を原点とする画像内の0〜1000の `[左, 上, 右, 下]` とし、正の面積を持つ正規化座標を画像からの推定値として扱う。Exif の向きを適用して画像解析した結果は、補正後の表示向きで保存する。

撮影日には Exif のローカル日時を使い、時差が記録されている場合は別列に保持する。地名は登録時に選択した逆ジオコーディング API の表示名を `place_name` として保存する。`image_metadata.place_status` は座標なし（`no_gps`）、取得済み（`obtained`）、該当なし（`not_found`）、一時失敗による再試行待ち（`retry`）を区別する。再試行待ちでもその他のメタ情報と索引を登録する。次回の更新では、現行世代の保存済み座標を使って地名だけを照会し、既存の抽出・Embedding 結果を再利用する。同じ更新実行中は同一対象を繰り返し選ばない。

### 3.1 スキップ設定

| テーブル | 列と制約 |
| --- | --- |
| `update_skip` | `file_id INTEGER NOT NULL`、`generation INTEGER NOT NULL`（1以上）、`reason TEXT`（未設定は SQL の `NULL`）。主キーは `(file_id, generation)`。 |

`file_id` は `file_state.file_id` を `ON DELETE CASCADE` で参照する。現存ファイルの現行世代と一致する設定を有効とし、1世代につき1行を保持する。同じ ID・世代を維持する改名・移動では設定を引き継ぐ。内容変更で世代が進んだ場合や、削除後に同名のファイルを新規登録した場合は、旧設定との照合が成立しない。旧世代の設定は次回の更新で整理する。削除されたファイルの設定は状態行の削除に伴って消去する。

新規設定で理由を省略した場合は `NULL` を保存する。同じ ID・世代の再設定で理由を省略した場合は現在の理由を保持する。理由を指定した場合は空白のみの入力を拒否し、指定値で置き換える。

## 4. 検索索引

| 方式 | 索引と照合 |
| --- | --- |
| タグ | タグから画像を逆引きする索引 `(tag, file_id)` を設け、指定した語に一致する現行の画像を選ぶ。 |
| 撮影日 | 保存された撮影日時の範囲を通常索引で検索する。 |
| 地名 | `place_name` に対して正規表現を照合する。値のない行は地名条件に一致しない。 |
| 写真の近傍 | ファイル ID またはパスで指定した登録済み写真の現行 GPS 座標を基準に、候補写真との地表距離を評価する。球面上の距離を Haversine 式で計算する。半径は CLI で指定し、省略時は 1 km とする。基準写真自体は除く。 |
| 要約の全文 | `file_id` をキーにケースを保持する SQLite FTS5 trigram 索引を使う。3文字以上の検索語は、文字列を引用してリテラルの句として照合する。1〜2文字は `instr` で本文への部分一致を評価する。[SQLite FTS5](https://www.sqlite.org/fts5.html#the_trigram_tokenizer) |
| 要約の意味・画像類似 | sqlite-vec の索引をそれぞれ設け、`file_id` を行 ID に対応させる。画像は画像モデル、要約はテキストモデルを使う。距離尺度はコサイン距離とする。検索前に照会ベクトルと索引のモデル ID・リビジョン・次元を照合する。現行世代と検索条件を満たす行 ID を `rowid IN (対象行の SELECT)` で KNN に渡し、その範囲内の上位を選ぶ。 |

- 要約は `intfloat/multilingual-e5-small`、384次元。登録用の要約に `passage:`、照会文に `query:` を付ける。
- 画像は `Qdrant/clip-ViT-B-32-vision`、512次元。登録と参照画像の埋め込みで同じ前処理を使う。

上位件数の境界に同距離の候補がある場合は、絞り込み済みの対象を距離とパス順で再評価する。

設定で使用するモデル・リビジョンが保存済みのプロファイルと異なる場合、`imdex update` が変更した種類の Embedding を別領域で全件再計算する。現行世代との照合後、索引と `embedding_profile` を1トランザクションで切り替える。公開前に新しい設定で検索した場合は、不一致を診断し `imdex update` を案内する。

## 5. 更新と再開

1. スキャン・監視は対象を登録し、内容の変更または削除を観測したときに世代を進める。スキャンで欠落を確定するのは対象範囲の照合が完了した場合とし、更新時に現在のパスと世代を再確認して監視による後続の変更を保護する。
2. ルート内で移動元・移動先を対応付けられる改名・移動では、`file_id` と内容の世代を維持してパスを更新する。同一性を確認したディレクトリの移動は、配下のパスをパス要素単位で一括更新し、移動後の配下を照合する。移動先で旧ファイルが置き換えられた場合は先にその行を削除済みにする。監視ルート外へ移動したと確認できた行は、`present = 0` にして世代を進める。親ディレクトリの移動では配下の対象行に適用する。通知の片側しか観測できない場合や監視停止中の移動は再照合し、同一性を確認できない対象は削除・新規として処理する。
3. 更新コマンドは対象の ID と世代を控え、長時間の読み込みや推論をトランザクションの外で行う。保存時は読み取った画像と現行のファイル・世代の対応を確認し、無効・変更済みの結果を破棄する。改名後も読み取ったファイルとの同一性を確認できれば結果を再利用できる。
4. 通常登録は、スキップ設定と現行世代の照合、およびメタ情報本体、タグ、全文索引、ベクトル索引、処理済み世代の更新を同じ書き込みトランザクションで行う。地名だけの再試行は、同じ照合に加えて登録済みの地名状態と座標を再確認し、`image_metadata` の地名と地名状態を確定する。削除後処理ではメタ情報・索引を整理してから状態行を消去する。状態行に紐付くスキップ設定も同じトランザクションで消去する。
5. 検索は `present = 1` と登録世代・現行世代の一致を条件に、状態行の現行パスを返す。複数の索引結果を使う場合は同じ読取トランザクションを使う。未コミットの抽出結果は公開せず、失敗後は未処理の現行世代を選び直す。
6. 回帰確認には、ファイル・ディレクトリ移動時の再抽出件数と監視継続、上書き移動、通知欠落、削除後の同名再登録、更新中断、失敗後の再実行を含める。スキップ設定についても、改名・移動、世代更新、削除後の同名再登録、設定・解除と確定の競合を確認する。

初期・再スキャンではサイズと更新時刻の秒・ナノ秒を観測する。いずれかが変わった現存行、または以前の観測値が欠損した現存行は、観測値を記録して世代を進める。読取・観測・パス変換の失敗、走査中断または状態競合を検出した場合は、その実行の差分を確定せず再実行できる。

### 5.1 物体情報の補間

- `present = 1` で `generation = processed_generation` かつ `generation = source_generation` の画像のうち、物体リスト、またはリスト内の個数・矩形に未取得がある行を選ぶ。明示的な空結果は取得済みとして扱う。
- 補間候補の選択時と処理着手前に、同じ ID・現行世代のスキップ設定を照合し、有効な設定があれば対象から除外する。開始時に除外した画像の設定を実行中に解除した場合は、次回の `imdex enrich` の対象選択で判定する。
- 読み取りと問い合わせは書き込みトランザクションの外で行う。結果を確定する SQLite の書き込みトランザクションでは、ファイルの実体、現在の ID・世代、および書き込み先の欠損を再確認する。さらに同じ現行世代のスキップ設定を照合し、有効な設定があれば取得済みの応答を保存しない。
- 有効な応答の物体リストを使って、`objects_json` 全体を1トランザクションで置き換える。任意の個数・矩形は新しいリストの値に従う。物体リストが有効な空配列の場合は、`[]` を保存する。照会や応答の検証に失敗した場合は既存の物体リストを保持する。処理済み世代、要約・タグ・Exif・地名、検索索引は初回登録時の値を保持する。ファイルの置換・削除や世代変更のため照合できない結果は破棄する。失敗または中断後の再実行は、その時点で残る欠損を対象とする。

### 5.2 スキップ管理と確定時の照合

- 同じカタログに対する更新コマンドの多重実行を防ぐファイルロック `.imdex/update.lock` は、`imdex update` だけが対象選択前に取得し、終了まで保持する。
- 設定・解除は、現存と解決済みの ID・世代を再照合し、該当行を追加・更新または削除するまでを短い書き込みトランザクションで処理する。一覧は読取専用の同一スナップショットで現存と現行の ID・世代を照合し、設定と現在のパスを取得する。
- `imdex update` は対象選択で現行世代の設定を照合する。選択したファイルの同じ ID・世代に対し `imdex image skip set` が設定を確定した場合に備え、処理着手前と結果保存時の書き込みトランザクションで設定を再照合する。照会を始めていれば完了させ、保存時に設定が有効なら結果を破棄する。開始時に除外した画像を実行中に `imdex image skip clear` で解除した場合は、次回の更新の対象選択で現行世代に残る処理を選ぶ。

## 6. テーブルと索引の DDL

新規 DB の初期化には、スキーマ版2の次の DDL を使用し、初期化時に `catalog.schema_version` へ `2` を記録する。FTS5 と sqlite-vec の仮想テーブルが内部で管理するテーブルは各モジュールが生成する。

```sql
CREATE TABLE catalog(
    id INTEGER PRIMARY KEY CHECK(id = 1),
    path_format TEXT NOT NULL,
    schema_version INTEGER NOT NULL CHECK(schema_version > 0)
);
CREATE TABLE file_state(
    file_id INTEGER PRIMARY KEY AUTOINCREMENT,
    relative_path BLOB NOT NULL CHECK(typeof(relative_path) = 'blob'),
    generation INTEGER NOT NULL CHECK(generation >= 1),
    present INTEGER NOT NULL CHECK(present IN (0, 1)),
    size_bytes INTEGER,
    modified_sec INTEGER,
    modified_nsec INTEGER,
    processed_generation INTEGER CHECK(processed_generation BETWEEN 1 AND generation)
);
CREATE UNIQUE INDEX file_state_live_path ON file_state(relative_path) WHERE present = 1;
CREATE TABLE update_skip(
    file_id INTEGER NOT NULL REFERENCES file_state(file_id) ON DELETE CASCADE,
    generation INTEGER NOT NULL CHECK(generation >= 1),
    reason TEXT CHECK(reason IS NULL OR length(trim(reason)) > 0),
    PRIMARY KEY(file_id, generation)
);
CREATE TABLE image_metadata(
    file_id INTEGER PRIMARY KEY REFERENCES file_state(file_id),
    source_generation INTEGER NOT NULL CHECK(source_generation >= 1),
    captured_local TEXT,
    offset_minutes INTEGER,
    latitude REAL CHECK(latitude BETWEEN -90.0 AND 90.0),
    longitude REAL CHECK(longitude BETWEEN -180.0 AND 180.0),
    place_name TEXT,
    place_status TEXT NOT NULL CHECK(place_status IN ('no_gps', 'obtained', 'not_found', 'retry')),
    summary TEXT,
    summary_language TEXT,
    objects_json TEXT,
    CHECK((latitude IS NULL) = (longitude IS NULL))
);
CREATE INDEX image_metadata_date ON image_metadata(captured_local);
CREATE TABLE image_tags(
    file_id INTEGER REFERENCES image_metadata(file_id) NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('subject', 'scene')),
    tag TEXT NOT NULL CHECK(length(tag) > 0),
    PRIMARY KEY(file_id, kind, tag)
);
CREATE INDEX image_tags_lookup ON image_tags(tag, file_id);
CREATE TABLE embedding_profile(
    kind TEXT PRIMARY KEY CHECK(kind IN ('summary', 'image')),
    model_id TEXT NOT NULL,
    model_revision TEXT NOT NULL,
    dimension INTEGER NOT NULL CHECK(dimension > 0),
    metric TEXT NOT NULL
);
CREATE VIRTUAL TABLE summary_fts USING fts5(summary, tokenize='trigram case_sensitive 1');
CREATE VIRTUAL TABLE summary_vec USING vec0(embedding float[384] distance_metric=cosine);
CREATE VIRTUAL TABLE image_vec USING vec0(embedding float[512] distance_metric=cosine);
```
