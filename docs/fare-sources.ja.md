# 運賃の出典と 12306 公布運賃の同期

[中文](fare-sources.md) · [English](fare-sources.en.md) · [日本語](fare-sources.ja.md)

## 問題と出典

路路通のオフラインパッケージに含まれる運賃は 2 種類しかありません：`price_rates`（在来線向けの計算式付き 113 段階の標準運賃表）と
`p*` / `pk*` / `rwp` / `dwp`（338 組の特殊運賃駅対）。電車列車（G / D / C / S / X や、
新しく加わった `T` / `K` で始まる列車）の多くは特殊駅対表に含まれず、在来線の営業キロ表だけで推定すると実際の運賃から大きく外れます。
また `get_price_normal` の新冷房の計算分岐で快速加算が抜けていたため修正しました。

12306 の `otn/leftTicketPrice/queryAllPublicPrice` から**公布運賃**（割引なしの全額）を取得します：

```
GET https://kyfw.12306.cn/otn/leftTicketPrice/queryAllPublicPrice
    ?leftTicketDTO.train_date=YYYY-MM-DD
    &leftTicketDTO.from_station=<电报码>
    &leftTicketDTO.to_station=<电报码>
    &purpose_codes=ADULT
```

- 匿名の読み取り専用エンドポイントで、**同一都市グループ対**単位に問い合わせます（グループは `same_city_groups` / `same_city_members` 由来）。
  1 回のリクエストでそのグループ対間の全列車が返ります。駅対単位の照会のみで、列車単位や全量書き出しのエンドポイントはありません。
- 各列車の座席種別ごとの公布運賃は `queryLeftNewDTO.infoAll_list` に列挙されます（単位：1 角＝0.1 元、1 区間 10 文字：
  座席コード + 5 桁の運賃 + 4 桁の寝台番号）。硬座 / 軟座 / 硬臥上・中・下 / 軟臥上・下 の 7 スロットに変換します。
- `query*` の `yp_info_new`、`queryTicketPrice`（割引を含むリアルタイム実行運賃。リアルタイム照会で使用済み）、
  `queryTicketPriceFL`（実測で空応答）、および第三者データは採用しません。12306 の旅客運賃規則は公布運賃・実行運賃と
  端数規則のみを定めており、電車列車の運賃は市場調節価格のため計算式では再現できません。

## 同期と検索

1. `scripts/data/sync_fares.py`：同一都市グループの和集合から直通列車のあるグループ対を列挙し、各対に
   `queryAllPublicPrice` を要求して `llt-fares.sqlite` にキャッシュします（日付＋グループ対で進捗を記録し、
   中断後の再開に対応）。その結果を `(车次, 上车站, 下车站)` 単位で DB に書き戻します。
2. `public_fares(train_index, stops, fares)` に書き込みます。`fares` は停車順に列挙したすべての `(i, j)` 区間の
   マスク＋LEB128 運賃です（エンコード / デコードは `crates/lltdb/src/fare.rs`）。
3. `Db::fare` は `public_fares` のヒットを優先します（`FareSource::Official`）。同期されていない列車・区間や
   停車数が一致しない場合はローカル運賃推定にフォールバックします。

```powershell
# 通常：キャッシュを取得して DB へ書き込み（既定はデータ日付、ダイヤ改正日をまたぐと自動で 1 日補正）
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4

# キャッシュのみ書き込み、ネットワーク不要（DB 再構築後に再利用）
py scripts/data/sync_fares.py --import-only

# まず 1 つの駅対で検証
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force
```

- 既定の並列数は 1、各リクエスト後に 0.35 秒の間隔を置きます。`--jobs` は 2 までを推奨します。
- `--emu-only` は在来線のみのグループ対をスキップします（在来線は修正済みの営業キロ表の計算式を使用）。指定しない場合は在来線も公式運賃で上書きします。
- 同一都市グループ内の駅対（北京南→北京 など）はエンドポイントから返らず、ローカル推定にフォールバックします。
- キャッシュは「日付＋同一都市グループ対」で進捗を記録するため、データ日付が変わると再取得が必要です。
  新版 DB を読み込む際は現在の列車・停車で `fares` を再照合します。
