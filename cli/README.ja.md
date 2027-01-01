# llt — 路路通オフライン時刻表 CLI

[中文](README.md) · [English](README.en.md) · [日本語](README.ja.md)

`llt` は路路通（`com.lltskb.lltskb`）のオフラインデータパッケージ `an.db` を `llt-timetable.sqlite` または CSV に復号し、
読み取り専用の検索（列車 / 停車 / 駅 / 駅間 / 運賃）を提供します。検索セマンティクスは GUI と同じ `crates/lltdb` を共有します。

`an.db` は実際には ZIP コンテナで、`s.i`、`t.i`、`T0..T19.dat`、`S0..S9.dat` などの独自バイナリ断片を含みます。
形式と意味は [`../docs/llt-format-reverse-engineering.md`](../docs/llt-format-reverse-engineering.md)、
表構造は `crates/lltdata/src/export.rs` の DDL、モジュール / API 説明は
`crates/lltdata`、`crates/lltdb`、`crates/lltnet` のクレートドキュメントを参照してください。

## 使い方

```bash
# 更新が必要か確認（読み取り専用、終了コード：0 最新 / 3 更新あり / 4 ローカル DB 利用不可 / 5 エンドポイントに到達できない）
llt check

# DB 内容の data/i18n 訳表に対するカバレッジのみ確認（オフライン、欠落時は終了コード 6）
llt check --i18n --db out/timetable/llt-timetable.sqlite

# DB または CSV を生成
llt build                                    # 最新ならスキップ、そうでなければ最新データを取得して sqlite を生成
llt build --csv -o out                       # CSV のみ書き出し
llt build -i an.db -o out                    # ローカルの an.db（zip）を使用
llt build -i out/data/an -o out              # 展開済みディレクトリ（大文字小文字を区別しない）

# 検索（既定は「今日運転」）
llt query train G1                           # 完全一致を優先：G1 のみ
llt query train G1 --prefix --limit 0        # 前方一致：G1/G10/G101…
llt query train 54 --all                     # 列車番号 54 の全プレフィックス：G54/K54/Z54
llt query stops G1                           # 停車表の全体
llt query stops --index 5884                 # train_index で指定
llt query station 北京 --limit 0             # 北京に当日停車する列車
llt query od 北京 上海                       # 駅間の直通列車
llt query od 北京 上海 --json                # JSON 出力
llt query price T109                         # ローカル運賃（硬座 / 軟座 / 硬臥 / 軟臥）
llt query price Z132/Z133 北京丰台 广州白云   # 区間を指定
llt query price G1 --online                  # 12306 リアルタイム運賃（座席種別ごと、空席付き）
llt query pair 佳木斯 宝林                   # 運賃表における駅対の生レコード
```

### `build` の引数

| 引数 | 説明 |
|---|---|
| `-i`, `--input <FILE>` | 入力 `an.db`（zip）または展開済みディレクトリ。省略時はネットワークからダウンロード |
| `-o`, `--output <DIR>` | 出力ディレクトリ。既定は実行ファイルの置かれたディレクトリで、存在しない場合は作成 |
| `--csv` | CSV のみ出力し、sqlite は書かない |
| `--url <URL>` | データパッケージの URL。省略時はバージョンエンドポイントが返すミラーを順に試す |
| `--ver-url <URL>` | バージョンエンドポイント。既定は `http://down.lltskb.com/android.ver` |
| `--force` | 「最新」判定を無視して強制的に再ダウンロード・再構築 |
| `--no-version-check` | オンラインバージョン確認を行わずに構築 |
| `--keep-temp` | 一時ディレクトリを残してパスを表示（調査用） |
| `-q`, `--quiet` | 進捗と案内メッセージを抑制 |

### `check` と「最新」判定

`android.ver` バージョンエンドポイントへ 2 KB のリクエストを 1 回送るだけで、データバージョン・APK バージョン・`minSdk`・ミラー一覧が得られます。
データバージョンは主フィールドと各チャネルの `market[].version.data` のうち最新の有効値を採ります。応答が厳密な JSON でない
場合もあるため、パーサーが先に補修します。**解析失敗は常に「不明」とみなし、「最新」とはみなしません**。

`-i` を指定しない場合、`llt build` はまず次のように判定します：

| ローカルの状態 | 動作 |
|---|---|
| DB なし / `meta` なし / `schema_version` 不一致 | 再構築 |
| 表が欠けている、または行数が `meta.*_count` と一致しない | 再構築（前回の構築がロック・中断された） |
| 構造が最新・バージョン同一・DB が完全 | スキップし、バージョンと構築時刻を表示 |
| オンラインの方が新しい | `dataUrl` のミラーを順に試してダウンロード → 再構築 |
| ローカルの方が新しい | 上書きせず、`--force` の追加を案内 |
| エンドポイントに到達できない / 解析失敗 | 案内を出したうえでダウンロード・再構築を続け、スキップしない |

展開後、実際の `ver.txt` とエンドポイントが宣言するバージョンを照合します。`--csv` モードには `meta` 表がないため、代わりに
出力ディレクトリへ `meta.json`（バージョン / schema / 構築時刻 / 出典 / 行数）を書き出します。

### `query` サブコマンド

| サブコマンド | 説明 |
|---|---|
| `train <CODE>` | 完全な列車番号 `G1`、列車番号 `54`、スラッシュ区切りの列車番号 `G97`。`--prefix` で前方一致に切り替え |
| `stops <CODE>` | 全停車表。`--index <N>` で `train_index` を指定 |
| `station <NAME>` | ある駅に停車する列車を、その駅の発車時刻順に表示 |
| `od <FROM> <TO>` | 両駅間の直通列車（所要時間・営業キロ・日付またぎ付き） |
| `price <CODE> [FROM TO]` | 運賃。駅を省略すると全区間。`--online` で 12306 のリアルタイム運賃を照会 |
| `pair <A> <B>` | `p*` / `pk*` / `rwp` / `dwp` におけるある駅対の生レコード |

共通引数：

| 引数 | 説明 |
|---|---|
| `--db <FILE>` | DB パス。省略時は下の順序で探索 |
| `--strict` | `--db` と `$LLT_DB` のみを有効とし、暗黙の探索を行わない（スクリプト向け） |
| `--date <DATE>` | 照会日 `YYYY-MM-DD` または `YYYYMMDD`。既定は今日 |
| `--all` | 日付で絞らず、すべての運転区間を表示（`--date` と排他） |
| `--limit <N>` | 最大表示件数、既定 50。`0` は制限なし |
| `--json` | JSON 出力（`query station` は `same_city` も含む） |
| `--color <WHEN>` | `auto`（既定、端末出力時のみ有色）/ `always` / `never`。グローバル引数 |

オンライン運賃：`--online` は `lltnet` 経由で 12306 の空席照会エンドポイントからリアルタイム運賃を取得します（電報コードは
`line_stations` を優先し、なければ `tele_aliases` にフォールバック）。失敗してもローカル運賃表にはフォールバックしません。
ローカルデバッグでは `LLT_ONLINE_BASE` で mock サービスを指定できます。

### データベースの探索（`query` / `check` / GUI 共通 `lltdb::path`）

| 順序 | 場所 | 説明 |
|---|---|---|
| 1 | `--db <path>` | 指定した場合は実在しなければエラー |
| 2 | `$LLT_DB` | 同上 |
| 3 | 実行ファイルと同じディレクトリ | `llt build` の既定出力先 |
| 4 | カレントディレクトリ | `./llt-timetable.sqlite`、`./out/timetable/llt-timetable.sqlite` |
| 5 | 上位のリポジトリ `out/timetable` | 開発環境のみ（exe パスに `target` を含む、または祖先に `[workspace]` を持つ `Cargo.toml` がある）、最大 6 階層 |

`query` は実際に使用した DB とその出典を stderr に表示します（`-q` で無効化）。

### 日付の意味

- 列車：`trains.date_from` ~ `date_to` に照会日が含まれるかで判定；
- 駅 / 駅間：停車の「何日目」から始発日を逆算して運転規則を判定し、夜行列車・日付またぎ列車は「その駅でその日に乗車できる」かで分類；
- `--all` は日付による絞り込みを行いません。

### 出力と JSON

- 表は stdout、見出しと案内は stderr。単位は列見出しに書き、数値のみの列は右揃え、先頭列は左揃え。
  色は対応ストリームが端末の場合のみ有効（`--color` / `NO_COLOR` / `CLICOLOR_FORCE` で上書き可能）。
- 列車列（中国語 UI の `车次`）はその駅／出発駅での列車名（`stops.display_train`）。JSON の `train` は引き続き
  `trains.train` の完全名で、別に `display_train` を持ちます。
- `--json` 最上位：`train` / `station` / `od` は
  `{query, date, total, shown, truncated, items: [...]}`、`stops` は
  `{query, train, train_index, count, stops: [...]}`。項目のフィールド名は表の列名と同じ（`arrive_min`、
  `duration_min` など）で、`od` / `station` にはさらに `state`（`running` / `not_yet` / `expired` / `stopped`）、
  `station` の `day` は到着時点の旅程の何日目か、`stops` の項目にはさらに `display_train`、`platform`、`is_turn` があります。
- `query train` / `stops` の項目には追加で 3 組のフィールドがあります：`duties`（運用・担当・編組・分割区間）、
  `via`（`seq`、`station`、`line`、`km`、`is_station`、`station_index`）、`dining_cars`。
  さらに旅程全体の `fare`（各運賃、出典 `Normal` / `Pk` / `Official` と `pairs`、算出不能時は `null`）。
- `is_station` と `station_index` は充要条件（`train_routes.points` の復号時に対で与えられます）。
- `query station` の JSON にはさらに `same_city`：鏡像グループを統合した `stations`（自身が先頭）と、
  元のグループ情報を保つ `groups` が含まれます。

### 成果物

- SQLite：`llt-timetable.sqlite`（主表 `stations` / `trains` / `stops`、付随表
  `lines`、`line_stations`、`route_lines`、`route_nodes`、`train_routes`、`duties`、
  `duty_segments`、`duty_trains`、`dining_cars`、`city_nodes`、`same_city_groups`、
  `same_city_members`、`tele_aliases`、`price_rates`、`price_pairs`、`price_items`、
  `public_fares` と `meta`。schema バージョンは [`../crates/lltdata/src/export.rs`](../crates/lltdata/src/export.rs) 参照）。
- CSV（`--csv`）：上記の表に対応する CSV と `meta.json`。列集合は Python 版の同名 CSV と一致します。
- SQLite はまず同一ディレクトリの一時ファイルへ書き、成功後にアトミックにリネームします。対象がロックされている場合は案内を表示します。

## 終了コード

- `0` 成功 / 最新 / ローカルの方が新しい（上書きしない）
- `1` 実行時エラー（引数パス、ダウンロード、復号、書き込み失敗、列車が見つからない等）
- `2` CLI の使い方エラー（`--date` と `--all` の同時指定など）
- `3` `check`：オンラインに新しいデータ（または構造が古く再構築が必要）
- `4` `check`：ローカル DB が未存在・構造が古い・不完全
- `5` `check`：バージョンエンドポイントに到達できない
- `6` `check --i18n`：訳表に欠落、または食堂車表記を解析できない
