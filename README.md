# 路路通 (NG)

本地解码与查询路路通发布的离线时刻表。

仓库含有的内容如下：

| 入口 | 形态 | 说明 |
|---|---|---|
| **Android** | APK（`org.llt.timetable`） | 触摸界面，(Android 8.0 +) |
| **桌面** | `llt-gui.exe` | 桌面视图 |
| **命令行** | `llt` | 更新数据、查询、导出 CSV / JSON，见 [`cli/README.md`](cli/README.md) |

## 安装与使用

### Android

1. 从 Release 页下载 APK (Android 8.0 +)
2. **APK 不含数据库**，第一次启动（或应用升级后库结构变了）界面是恢复页，须点「下载数据 / 下载并重建」下载数据库并解码，也可以「导入备份」导入外部数据文件。
3. 之后更新只需「检查更新 → 下载并重建」；启动时也会静默检查一次。

### 桌面 (Windows)

0. 从 Release 页下载安装包，或自行编译，见「从源码构建」一节
1. 没有库（或库结构过旧）时界面是恢复页，点主按钮下载 / 重建，或者导入备份。
2. 导入本地数据库：将数据库 `llt-timetable.sqlite` 放在 exe 同目录；
   亦可用 `--db <path>` 或环境变量 `LLT_DB` 指定。
3. 配置写在 exe 旁的 `llt-gui.json`（当前标签页、查询词、搜索历史、主题、列设置与列宽、侧栏宽度、渲染后端）。 `--config <path>` 或 `LLT_CONFIG` 制定配置文件存放位置 。默认只启用一个 `wgpu` 渲染后端（DX12 → Vulkan → GL 探测），详见 [`docs/gui-config.md`](docs/gui-config.md)。

### 命令行

```bash
llt check                      # 比对本地库与线上版本（0 最新 / 3 有更新 / 4 本地库不可用）
llt build                      # 下载数据包、解码、生成 llt-timetable.sqlite (若已是最新则跳过)
llt build --csv -o out         # 只导出 stations / trains / stops.csv
llt query train G1             # 查询车次（默认今天开行，附交路与经由）
llt query od 北京 上海 --json   # 站到站直达，JSON 输出
llt query price G1 --online    # 12306 实时票价（按席别，失败不回落本地表）
```

完整用法见 [`cli/README.md`](cli/README.md)。

## 三种查询方式

| 标签页 | 输入 | 结果 |
|---|---|---|
| **站站** | 出发站 + 到达站 | 表格视图：直达车次<br>路线视图 (实验性)：直达与中转方案，类似 [Yahoo!路線情報](https://transit.yahoo.co.jp) |
| **车次** | 车次 | 查询特定车次，支持模糊查询 (`1` -> `D1`, `G1`, `C19` 等)；本地库无结果时自动向 12306 查一次 |
| **车站** | 站名或城市名 | 该站当日经停的全部列车 |

- 结果列表中 `●` 表示当日开行，`○` 表示不开行
- **票价与余票**：本地价格默认由时刻表数据估算（动车组不准）；可用
  `scripts/data/sync_fares.py` 把 12306 公布票价同步进库里的 `public_fares` 表，
  `Db::fare` 会优先使用官方公布票价，其余仍走本地估算。来源与用法见
  [`docs/fare-sources.md`](docs/fare-sources.md)。

## 数据

- 来自路路通的离线数据包（`an.db`，实质 zip 容器），解码成 SQLite
- 主要从数据库获取 `trains` / `stops` / `stations` 三张主表；交路、餐车、经由、同城与票价来自 `llt build` 一并写入的附带表。结构不匹配时已生成的库会触发重建。

## 常见问题

- **默认打开了恢复页、显示「还没有时刻表数据」**：库文件不在可执行程序旁边，或路径不对。用 `--db` 指过去，或在应用里下载 / 导入一份。
- **显示「数据需要重建」**：应用升级时改过库结构（`meta.schema_version` 与当前工具不符），旧库不能再用。点「下载并重建」下载一份新数据即可。
- **配置没保存**：程序所在目录不可写（如 `Program Files`、只读共享盘）。用 `--config` 或  `LLT_CONFIG` 指到可写位置。
- **数据来源**：时刻、里程、开行规律全部来自数据库，本项目只做换算与展示；相关内容另见 [`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md)。

## 从源码构建

```bash
cargo build --workspace --release   # -> target/release/llt.exe、target/release/llt-gui.exe
cargo test --workspace              # 默认用提交的 fixtures 迷你库，不依赖本机数据
```

Android 的 APK 单独构建（需要 `NDK`；`Gradle` 由仓库 `wrapper` 自带，见 [`docs/android.md`](docs/android.md)）：

```powershell
pwsh -File android/build.ps1 -Release   # -> android/app/build/outputs/apk/release/app-arm64-v8a-release.apk（发布用）
```

使用 Inno Setup 构建 Windows 安装包（需 7.2+，脚本位于 `scripts/installer/`）：

```powershell
pwsh -File scripts/installer/build.ps1 -Build   # -> out/installer/llt-gui-setup-<版本>.exe
```

界面调试用的 PowerShell 脚本在 `scripts/debug/`（清单与参数见该目录`README.md`）。

参与开发另见 [`CONTRIBUTING.md`](CONTRIBUTING.md)（提交规范）、
[`AGENTS.md`](AGENTS.md)（项目结构、命令与验证流程）；
界面行为与实现细节在 [`gui/README.md`](gui/README.md)，数据格式在
[`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md)。

## 说明

数据版权归原提供方，本项目仅解码其公开发布的离线数据包，仅供个人查询使用。请自行遵守数据来源的服务条款。
