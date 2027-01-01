# 路路通 (NG)

[中文](README.md) · [English](README.en.md) · [日本語](README.ja.md)

次世代の路路通：よりシンプルで速く、広告なし。ローカルで使える列車時刻表アプリ。

このリポジトリに含まれるもの：

| エントリ | 形態 | 説明 |
|---|---|---|
| **Android** | APK (`org.llt.timetable`) | タッチ操作対応（Android 8.0 以上） |
| **デスクトップ** | `llt-gui.exe` | デスクトップ版 |
| **コマンドライン** | `llt` | データ更新、検索、CSV / JSON 書き出し。詳しくは [`cli/README.md`](cli/README.md) |

## 3 つの検索方法

| タブ | 入力 | 結果 |
|---|---|---|
| **駅間** | 出発駅 + 到着駅 | 表ビュー：直通列車<br>経路ビュー（実験的）：直通と乗換案内。[Yahoo!路線情報](https://transit.yahoo.co.jp) に似ています |
| **列車** | 列車番号 | 特定の列車を検索。あいまい検索に対応（`1` -> `D1`, `G1`, `C19` など）。ローカル DB に結果がない場合は 12306 に 1 回自動で問い合わせます |
| **駅** | 駅名または都市名 | その駅に当日停車する全列車 |

- 検索結果の `●` はその日に運転、`○` は運転なしを表します
- **運賃と空席**：ローカル運賃は既定で時刻表データから推定します（新幹線や特急の電車列車では不正確です）。
  `scripts/data/sync_fares.py` で 12306 の公布運賃を `public_fares` テーブルに同期すると、
  `Db::fare` が公式公布運賃を優先し、それ以外はローカル推定にフォールバックします。
  出典と使い方は [`docs/fare-sources.md`](docs/fare-sources.md) を参照してください。

## インストールと使い方

### Android

1. Release ページから APK をダウンロード（Android 8.0 以上）
2. **APK にはデータベースが含まれません**。初回起動時（またはアプリ更新で DB 構造が変わった時）は復旧ページになり、
   `データをダウンロード` / `ダウンロードして再構築` でデータベースをダウンロード・復号するか、
   `バックアップをインポート` で外部データファイルを読み込めます。
3. その後の更新は `更新を確認` → `ダウンロードして再構築` だけで済みます。起動時にも一度だけ静かに確認します。

### デスクトップ (Windows)

1. Release ページからインストーラーをダウンロード、またはソースからビルド（「ソースからビルド」参照）。
2. データベースがない（または構造が古すぎる）場合は復旧ページになり、主ボタンでダウンロード / 再構築、
   またはバックアップをインポートできます。
3. ローカルデータベースを使う場合（任意）：`llt-timetable.sqlite` を実行ファイルと同じディレクトリに置きます。
   `--db <path>` または環境変数 `LLT_DB` で場所を指定することもできます。
4. 設定は実行ファイルと同じディレクトリの `llt-gui.json` に保存されます（開いているタブ、検索語、検索履歴、テーマ、
   列設定と列幅、サイドバー幅、描画バックエンド）。`--config <path>` または `LLT_CONFIG` で設定ファイルの
   場所を上書きできます。既定では `wgpu` 描画バックエンドを 1 つだけ有効にします
   （DX12 → Vulkan → GL の順に試行）、詳しくは [`docs/gui-config.md`](docs/gui-config.md)。

### コマンドライン

```bash
llt check                      # ローカル DB とオンライン版を比較（0 最新 / 3 更新あり / 4 ローカル DB 利用不可）
llt build                      # データパッケージをダウンロード・復号し llt-timetable.sqlite を生成（最新ならスキップ）
llt build --csv -o out         # stations / trains / stops.csv のみ書き出し
llt query train G1             # 列車を検索（既定は今日運転、運用と経由付き）
llt query od 北京 上海 --json   # 駅間直通、JSON 出力
llt query price G1 --online    # 12306 リアルタイム運賃（座席種別ごと、失敗時はローカル表に戻らない）
```

使い方の詳細は [`cli/README.md`](cli/README.md) を参照してください。

## よくある質問

- **復旧ページに `時刻表データがまだありません` と表示される**：実行ファイルの隣に DB がない、またはパスが違います。
  `--db` で指定するか、アプリ内でダウンロード / インポートしてください。
- **設定が保存されない**：実行ファイルのあるディレクトリに書き込めません（`Program Files`、読み取り専用の
  共有ドライブなど）。`--config` または `LLT_CONFIG` で書き込み可能な場所を指定してください。

## データ

- 路路通のオフラインデータパッケージ（`an.db`、実体は zip コンテナ）を復号して SQLite に変換します。時刻・営業キロ・運転日はすべて DB 由来で、このプロジェクトは換算と表示のみを行います
- 主に `trains` / `stops` / `stations` の 3 表を読み込みます。運用・食堂車・経由・同一都市グループ・運賃は
  `llt build` が書き込む付随表から取得します。構造が一致しない場合は既存 DB の再構築が発生します。データ形式は [`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md) を参照してください。

## ソースからビルド

```bash
cargo build --workspace --release   # -> target/release/llt.exe, target/release/llt-gui.exe
cargo test --workspace              # 既定で同梱の fixtures ミニ DB を使用、ローカルデータ不要
```

Android APK は別途ビルドします（`NDK` が必要。`Gradle` はリポジトリ同梱の `wrapper` を使用。詳しくは [`docs/android.md`](docs/android.md)）：

```powershell
pwsh -File android/build.ps1 -Release   # -> android/app/build/outputs/apk/release/app-arm64-v8a-release.apk（リリース用）
```

Windows インストーラーは Inno Setup（7.2 以上、スクリプトは `scripts/installer/`）でビルドします：

```powershell
pwsh -File scripts/installer/build.ps1 -Build   # -> out/installer/llt-gui-setup-<version>.exe
```

GUI デバッグ用の PowerShell スクリプトは `scripts/debug/` にあります（一覧と引数は同ディレクトリの `README.md`）。

開発に参加する場合は [`CONTRIBUTING.md`](CONTRIBUTING.md)（コミット規約）、
[`AGENTS.md`](AGENTS.md)（プロジェクト構成・コマンド・検証手順）を参照してください。
画面の挙動と実装詳細は [`gui/README.md`](gui/README.md)、データ形式は
[`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md) を参照してください。

## 注意

データの権利は元の提供者に帰属します。本プロジェクトは公開されているオフラインデータパッケージを
復号するだけで、個人の検索用途に提供しています。データ提供者の利用規約を必ず守ってください。
