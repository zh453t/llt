# llt-gui 配置文件方案（草稿）

目标：把界面里「下次打开还想保留」的少量状态落盘，避免每次启动重新输入。

> **实现状态**：已按本方案落地（新增 `gui/src/config.rs`，改 `gui/src/main.rs`、`gui/src/app.rs`，后者现为 `gui/src/app/mod.rs`）。
> 实际验证结果见 §7 末尾。

本期范围（用户提出）：

| # | 状态 | 现状字段 | 现状默认值 |
|---|---|---|---|
| 0 | 当前标签页 | `tab` | 站站（第一位） |
| 0b | 深浅色 | `theme` | `system`（跟随系统，另有 `light` / `dark`） |
| 1 | 站站「模糊」 | `od_fuzzy` | `false` |
| 2 | 三种查询方式的查询词 | `train_query` / `station_query` / `od_from` + `od_to` | 空 |
| 3 | 车次详情经由「只看车站」 | `via_stations_only` | `true` |

明确不做（记录在案，避免以后当成 bug）：

- 选中的车次、同城车站勾选集、站站结果的车站筛选——属于「会话现场」，重启后回到干净状态更符合预期（查询日期已单独落盘，见 §3）。
- 窗口大小 / 位置 / 主题：与业务无关，见 §10 备选。
- 历史记录列表：第一版只存「上一次」；**现已实现**（每页最多 10 条、最近优先、查询去抖确认），见 §14。

---

## 1 现状梳理

`gui/src/app/mod.rs` 中相关字段与写入点：

| 字段 | 写入点 |
|---|---|
| `od_fuzzy` | `od_ui` 的复选框 → `refresh_od()` |
| `train_query` | `train_ui` 输入框 / 清空按钮 |
| `station_query` | `station_ui` 输入框 / 清空按钮 / 候选点选 / `follow_detail_link` / `go_back` |
| `station_fuzzy` | `station_ui` 复选框 / `follow_detail_link`（强制 `false`）/ `go_back`（还原 `ReturnPoint`） |
| `od_from` / `od_to` | `od_ui` 输入框 / 交换按钮 / 候选点选 |
| `via_stations_only` | `detail_ui` / `via_touch_page_ui` → `via_page_content_ui` / `via_side_ui`，收尾写回 `self.via_stations_only` |

两个关键约束：

1. **查询依赖数据库**。`refresh_*` 全部读 `self.db`，所以「恢复查询词」必须排在 `open_db()` 之后；`open_db()` 还兼作「重试」按钮的入口，恢复逻辑要能被重试路径再次触发。
2. **`station_query` 的一条特殊路径**：详情里点车站会把 `station_fuzzy` 置 `false` 再查询。车站页的模糊也一并持久化（已确认），落盘的就是「用户当下看到的状态」；副作用见 §5 末尾的已知行为。

`eframe::App` 在本仓库的实现方式是 `fn ui(&mut self, ui, frame)`；`on_exit(&mut self)`（未启 `glow` feature）与 `save(&mut self, _storage)`（仅 `persistence` feature 下会被调用）都可用。

---

## 2 方案选型

### A. 自建 JSON 配置文件（推荐）

新增 `gui/src/config.rs`，`serde` + `serde_json`（`serde_json` 已在 workspace 依赖里，`serde` 需补一行；`serde_derive` 已在 `Cargo.lock`，几乎无新增编译量）。

- 优点：是「配置文件」而不是二进制/框架私有格式，可手改、可删除、可 git 化；schema 与 egui 版本无关；纯函数易测（路径解析、读写、坏文件）；与 CLI 后续共享也容易。
- 缺点：要自己管路径、写盘时机、错误提示；约 200 行新代码。

### B. eframe 的 `persistence` feature

`eframe = { features = ["persistence"] }` + `impl App::save` + `eframe::get_value/set_value`。

- 优点：代码最少（约 20 行），自动 30 秒一存、退出必存，顺带保存窗口几何与主题偏好。
- 缺点：
  - 落盘位置是 `%APPDATA%\<app_id>\data\app.ron`，默认 `app_id` 就是窗口标题「LLT 时刻表」，得补 `.with_app_id("llt-gui")` 才能拿到干净路径；
  - `app.ron` 里混着 egui 的内存镜像（面板尺寸、折叠状态、`TableBuilder` 状态……），体积大、人不可读、跨 egui 版本可能失配；
  - 业务状态和 UI 框架状态绑死：以后想换 UI 框架或想让 CLI 读同一份配置，都要再迁一次；
  - 无法只重写「业务那几条」，每次都是整块 `app.ron`；
  - `save` 只在退出与 30 秒间隔调用，且**只在启用了 feature 时**——与 A 的持久性同档，没有质变。

### C. 存进 SQLite（`meta` 表或新表）

`out/timetable/llt-timetable.sqlite` 是 `llt build` 的产物，重建即覆盖；把用户偏好写进去会被一次更新抹掉，且 GUI 现在是**只读**连库（`Db` 只做查询）。直接排除。

### 对比

| 维度 | A 自建 JSON | B eframe persistence | C 存库 |
|---|---|---|---|
| 新增依赖 | `serde`（已传递编译） | `serde` + `ron` + feature | 无 |
| 代码量 | ~200 行（含测试） | ~20 行 | ~60 行 |
| 可读 / 可手改 | ✅ | ⚠️ RON + 大块 UI 状态 | ⚠️ |
| 与 egui 版本解耦 | ✅ | ❌ | ✅ |
| 可单元测试 | ✅ 纯函数 | ❌ 依赖 `Storage`/`Frame` | ✅ |
| 顺带存窗口/主题 | ❌ | ✅ | ❌ |
| 被 `llt build` 覆盖的风险 | 无 | 无 | **高** |
| 出错影响面 | 只回退偏好 | 可能丢整个 UI 状态 | 污染数据包 |

**结论：选 A。** B 的唯一优势（窗口几何）不值得让业务配置依赖 UI 框架的序列化格式；若以后确实想要窗口记忆，可单独再开 `persistence`，与 A 并存，互不影响。

---

## 3 数据模型与文件格式

`llt-gui.json`，按标签页分组（便于以后每个页面继续加字段）：

```json
{
  "version": 1,
  "ui":      { "tab": "od", "theme": "system", "rail_width": 420 },
  "train":   { "query": "G1" },
  "station": { "query": "北京", "fuzzy": false },
  "od":      { "from": "北京", "to": "上海", "fuzzy": true, "online": false },
  "detail":  { "via_stations_only": true },
  "data":    { "check_on_startup": true },
  "appearance": { "scale_percent": 100, "row_percent": 100 },
  "render":  { "backend": "auto" },
  "columns": {
    "od":      ["status", "code", "from", "depart", "arrive"],
    "train":   null,
    "station": null,
    "stops":   null,
    "widths": {
      "train": { "viewport": 721, "widths": [34, 167, 94] }
    }
  },
  "history": {
    "train":   ["G1", "G53"],
    "station": ["北京南", "北京"],
    "od": [
      { "from": "北京南", "to": "上海虹桥" },
      { "from": "上海虹桥", "to": "北京南" }
    ]
  }
}
```

`columns.<表>` 是「显示哪些列」（`null` = 按窗口宽度自动挑），顺序就是显示顺序；
`columns.widths.<表>` 是拖动表头分隔线后的列宽（逻辑点，取整），按表分开存：
`viewport` 记下量宽度时的布局宽度（`table_layout_width` 逻辑点 × 2，不含右侧临时面板）；
窗口尺寸变了就不再套用——旧列宽在新宽度下要么填不满、要么撑出横向滚动条，不如重新自适应。
启动首帧窗口还没被 `fit_window` 收敛到上次宽度时，会先保留保存的列宽并宽限几次绘制，
等窗口收敛到 `viewport` 再认领；只有宽限用完仍对不上（用户真的换了窗口尺寸）才重排。
列集合或列序一变，这份宽度也作废重算（宽度是按下标对应的）。

`ui.tab` 的取值就是三个标签页的 `snake_case` 名字：`od` / `train` / `station`，
缺省或第一次启动是 `od`（站站，界面第一页）。
`ui.rail_width` 是桌面左侧查询栏（`query_rail`）拖出来的宽度（逻辑点，取整）；缺省 / `null` 表示没拖过，
按窗口宽度的 24% 自适应（夹在 300–360 点）。只在用户拖动左栏边界时写回，窗口被动收窄时被压缩不会
覆盖配置里存的宽度；超出 300–560 点的值使用时夹回可拖范围。

`data.check_on_startup` 控制启动时是否静默检查线上数据版本，缺省 `true`（与原来一致）。
关掉后设置页「更新」里的手动「检查更新」仍照常可用；测试场景的 `LLT_OFFLINE=1` 优先级最高。

查询日期也会落盘（`train.date` / `station.date` / `od.date`）：启动时早于今天的日期一律改为今天，
今天与未来日期保留（见 `app::startup_date`）。

`od.online` 是站站页的「在线查询」开关，缺省 `false`（纯离线）。打开后按查询日期
查 12306 实时票价与余票（只查所选日期，今天查不到就显示 `—`），同一站对在内存里缓存 60 秒；
失败、无该车次或站点缺电报码时票价与余票都显示 `—`，在线查询打开后不再使用本地票价表。
成功查到的票价另有一份**盘上缓存** `llt-fares.json`（与 `llt-gui.json` 同级，键含日期，
只存票价不存余票，超 7 天或过期日期丢弃）：下次同一站对首帧先用它（抬头标 `(旧)`）
排序、后台照旧刷新。删掉这个文件就回到无缓存状态，不影响其他功能。
在线结果只影响显示、不写库。旧配置里的 `online_fares` 会作为 `online` 的别名读入。

`appearance.scale_percent` 是界面缩放百分比（80–160，缺省 100）：通过
`egui::Context::set_zoom_factor` 让字号、按钮与间距一起缩放，`Ctrl +` / `Ctrl -` /
`Ctrl 0` 改的也是同一个值，下一次落盘时写回这里；超出范围按 100% 处理。

`appearance.row_percent` 是表格行高的百分比（90–180，缺省 100）：**只动行距不动字号**，
结果是 `表格行高 × 界面缩放`，两个百分比相乘。它走 `theme::set_row_percent` 写一个进程级
数值，由 `theme::list_row_height` / `detail_row_height`（以及它们的表头版本）乘上去；
行高不会被压到贴字——低于「一行正文 + 2 点」时按这个下限算（桌面 28 × 90% = 25.2 仍在
下限之上，所以 90% 是实打实的 90%）。超出范围按 100% 处理。

`render.backend` 是启动时用的 wgpu 后端：`auto`（缺省）/ `vulkan` / `dx12` / `gl`。
`auto` 在桌面按 DX12 → Vulkan → GL 顺序探测，只启用命中的那一个；Android 交给系统。
这一项**只在建 wgpu 设备之前读一次**（见 §13），改了要重启；桌面设置页「外观 → 渲染后端」
可直接选择（改动后提示「重启后生效」），Android 不提供这一项。环境变量 `WGPU_BACKEND`
优先级比它高（调试 / 量内存用）。

兼容规则：

- 所有结构体加 `#[serde(default)]`，字段缺失就取默认值 → 老文件缺字段、新版本加字段都不会解析失败；
- 未知字段忽略（**不要**加 `deny_unknown_fields`），降级运行也安全；
- `version` 目前只作标记与将来迁移的判断依据，读到更高版本不报错，直接按已知字段尽力解析；
- 字段**值**非法（例如 `"tab": "diagram"`）算解析失败：整份回退默认值 + 顶部提示 + 原名改 `.bad`，
  这是刻意的——宁可一次性回到默认，也不要带着半个状态运行；
- 写盘用 `serde_json::to_vec_pretty`，UTF-8 无 BOM、LF、缩进 2、字段顺序固定（`serde` 按声明顺序），保证 diff 友好。

默认值必须与现在硬编码的一致：`train.query=""`、`station.fuzzy=false`、`od.fuzzy=false`、`od.online=false`、`detail.via_stations_only=true`、`data.check_on_startup=true`。这样「没有配置文件」时行为和今天完全一样（默认不联网查询，仅检查版本号）。

---

## 4 文件位置与优先级

```
1. --config <path> / --config=<path>
2. 环境变量 LLT_CONFIG
3. <exe 目录>/llt-gui.json        （默认；绿色版语义）
4. <当前目录>/llt-gui.json        （取不到 exe 路径时的兜底）
```

理由（已确认按「就近 exe 旁」）：

- 绿色版语义：`llt-gui.exe`、`llt-timetable.sqlite`、`llt-gui.json` 放同一个目录，整个目录复制走，配置跟数据一起过去，不往宿主机写任何东西。
- 代价：exe 在 `Program Files`、只读共享盘或 `target/debug` 里时可能写不进去（`cargo clean` 也会一起删掉）。这种情况下界面提示一次「保存配置失败」，并指向 `--config` / `LLT_CONFIG`——这两个开关同时也是测试与多套配置的入口，术语与 `--db` / `LLT_DB` 保持一致。
- 不做「系统配置目录」分支：多一条隐式路径就多一处「我的配置到底在哪」的困惑，需要时用 `--config` 显式指定。

解析逻辑是纯函数 `resolve(explicit, env, exe_dir, cwd) -> PathBuf`，便于单测（参考 `lltdb::path::collect`）。

---

## 5 读写时机

### 启动

```
fonts::install / theme::install
load(config_path)                      ← 失败只降级，不阻断
LltApp { 字段 = 配置值, error = 提示 }
open_db()
  ├─ 成功 → refresh_train_search(); refresh_station(); refresh_od()
  └─ 失败 → 显示 db_error_ui（保留「重试」）
```

- 标签页直接恢复成上次那一页；焦点按该页的规则落位（站站落在还空着的那一侧）。
- **恢复后主动查询一次**，否则界面上会出现「有查询词、有清空按钮、却没有结果」的空转状态（输入框只在 `changed()` 时查询，切标签页不会重查）。
- 三次刷新都在 `open_db()` 成功后执行，因此「重试」按钮也要在成功分支里补一次恢复查询（现在的 `open_db()` 是 `db_error_ui` 里唯一的入口，改一处即可）。
- 三种查询的启动开销都有限：车次是前缀/`LIKE`；站站有 `OD_RESULT_LIMIT = 500` 封顶；车站的 `station_board_multi` 没有 `LIMIT`，同城组最多几千行，实测量级仍在毫秒级。若以后出现启动卡顿，再改成「首次切到该标签页时再刷新」的懒恢复（多一个 `pending: [bool; 3]`，代码约 +10 行），不影响文件格式。

### 运行期

不在每个修改点散落 `save()`（`refresh_*` 是逐键触发的，逐键写盘既浪费又会产生半截输入）。改为**帧首快照对比 + 去抖**：

```rust
fn persist(&mut self, ctx: &egui::Context) {
    let snapshot = self.settings();                     // 各字段 Clone + Eq
    if snapshot == self.persisted {
        self.dirty_since = None;
        return;
    }
    let now = Instant::now();
    let since = *self.dirty_since.get_or_insert(now);
    if now.duration_since(since) < SAVE_DEBOUNCE {
        ctx.request_repaint_after(SAVE_DEBOUNCE);       // 没有输入时补一次唤醒
        return;
    }
    self.store(&snapshot);                              // 写盘 + 记录快照
    self.dirty_since = None;
}

fn store(&mut self, snapshot: &config::Settings) {
    if let Err(err) = config::save(&self.config_path, snapshot) {
        if !self.save_failed {                          // 同一条错误只报一次
            self.save_failed = true;
            self.error = Some(format!("保存配置失败（{}）：{err}", self.config_path.display()));
        }
    } else {
        self.save_failed = false;
    }
    self.persisted = snapshot.clone();                  // 失败也记「已处理」，避免 500 ms 一次重试
}
```

- 逐帧只做一次 7 字段比较，成本可忽略；打字过程中最多每 500 ms 落盘一次，停手 0.5 s 内必定落盘。
- 复选框这类离散操作也走同一条路径，不需要单独的 save 调用点。

### 退出

`fn on_exit(&mut self)` 里做一次无条件 `save`（`save_failed` 为真时跳过，避免关窗时再弹错误）。

- 该签名依赖 eframe 的 `glow` feature：本仓库 `eframe` 走默认 feature（wgpu），且 `NativeOptions.renderer = Wgpu`，所以是 `fn on_exit(&mut self)`；如果哪天 feature 统一把 `glow` 打开，这里会编译失败而不是静默出错，注意同步改了即可（在 doc 注释里写明）。
- 强制结束进程（任务管理器 / 断电）会丢最后 0.5 s 内的改动，属于可接受范围。

### 写盘安全

```rust
fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    fs::rename(&tmp, path)          // Windows 上 std::fs::rename 覆盖已存在文件
}
```

先写临时文件再 `rename`，避免写一半掉电留下截断的 JSON（Windows 的覆盖式 rename 是原子的）。

### 读取异常处理

| 情况 | 处理 |
|---|---|
| 文件不存在 | 用默认值，**不**提示（首次启动的常态，标签页即第一页「站站」） |
| JSON 语法错 / 字段类型错 | 用默认值 + 顶部错误条「配置文件解析失败，已使用默认设置」，并把坏文件改名 `llt-gui.json.bad`（避免下一帧被覆盖后无处查证） |
| 目录不可写 | 用内存值运行 + 一次错误提示；后续改动不再重试 |
| 与另一实例同时运行 | 后写覆盖，不做文件锁（配置里全是 UI 偏好，冲突无害）；在文档里写明 |
| 值越界（如超长查询词） | 加载时截断到上限（车次 32、站名 32 字符）即可，不做严格校验 |

---

## 6 改动清单

| 文件 | 改动 | 规模 |
|---|---|---|
| `Cargo.toml` | `[workspace.dependencies]` 增 `serde = { version = "1", features = ["derive"] }` | +1 |
| `gui/Cargo.toml` | 增 `serde`、`serde_json` | +2 |
| `gui/src/config.rs`（新） | `Settings` / `Tab`（serde）、`resolve` / `resolve_path` / `load` / `save` + 15 个单测 | 719（其中测试约 316） |
| `gui/src/main.rs` | `Args::parse_from`（`--db` / `--config` 一次解析）+ 2 个单测；`LltApp::new` 多传一个配置路径 | +92 / −29 |
| `gui/src/app.rs`（现 `app/mod.rs`） | 新增 `config_path` / `persisted` / `dirty_since` / `save_failed` 字段；`new()` 先加载再 `open_db`、恢复标签页与焦点；`open_db()` 成功分支追加 `refresh_restored_queries()`；`ui()` 帧首调用 `persist()`；`on_exit()`；`settings()` / `store()` / `focus_field()` | +130 / −20 |
| `README.md` | 一段「配置文件」：路径、字段、删了会怎样 | +10 |
| `docs/gui-config.md` | 本文 | — |

`Settings` 与界面的映射只有两个函数，借 `&mut self` 直接读写既有字段，不引入中间状态层：

```rust
impl Settings {
    fn apply(&self, app: &mut LltApp) { app.train_query = self.train.query.clone(); /* … */ }
}
impl LltApp {
    fn settings(&self) -> Settings { Settings { train: Train { query: self.train_query.clone() }, /* … */ } }
}
```

`station_fuzzy` 已纳入（`gui/src/config.rs` 的 `station.fuzzy`），`via_stations_only` 同理——它已经是 `detail_ui` 里「读出来、改在局部、再写回」的字段，不涉及额外管道。

---

## 7 测试计划

单元测试（`gui/src/config.rs`，纯函数、不碰 GUI）：

1. `save` → `load` 往返一致（含中文站名、空字符串、`via_stations_only=false`）；
2. 文件不存在 → 全默认，且不产生告警；
3. 坏 JSON / 字段类型错 → 全默认 + 有告警 + 生成 `.bad`；
4. 老文件缺 `detail` 段 → 该段取默认（`true`），其余保留；
5. 未知字段 / 更高 `version` → 正常解析，不报错；
6. `resolve` 优先级：`--config` > `LLT_CONFIG` > exe 目录 > 当前目录（纯函数传参，参考 `lltdb::path` 的测试写法）；
7. 写盘失败（目录只读 / 父路径是文件）→ 返回 `Err` 且不留 `.tmp`。

实现时另有：标签页 / 渲染后端按 `snake_case` 往返、末知标签页回退默认、查询词截断、
缩放 / 行高越界、`load_backend` 容忍任意值，共 15 个测试。

手工验收（`cargo run -p llt-gui`）：

| 场景 | 期望 |
|---|---|
| 改动三项 → 等 1 秒 → 直接结束进程（非正常退出）→ 重启 | 三项都恢复 |
| 切换模糊、填三组查询词 → 正常关窗 → 重启 | 三项恢复，且三个标签页各自已有结果（不是空白） |
| 删掉配置文件 → 重启 | 回到今天的默认行为（无模糊、空查询、只看车站勾选） |
| 写入 `{` 坏文件 → 重启 | 能启动、顶部有提示、`.bad` 文件存在 |
| 把 `llt-gui.json` 放在 exe 旁 → 重启 | 读写的就是这一份 |
| 目录改为只读 → 改设置 | 界面不崩，提示一次「保存配置失败」 |
| `--db` 指向错路径 → 启动 → 改成对的 → 点「重试」 | 重试成功后恢复的查询词直接出结果 |

构建门槛：`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --all -- --check`。

### 实施时已跑过的验证（Windows 11 / 250% 缩放 / 数据 20261108）

| 验证 | 结果 |
|---|---|
| 写配置 + 启动，`ui.tab=station` | 直接停在「车站」页，焦点在该页输入框 |
| 写配置 + 启动，`train.query=G1` | 输入框直接是 `G1`，且已带结果「694 条匹配」（启动即恢复查询） |
| `station.query=北京` + `fuzzy=true` | 车站页：模糊勾选、同城组/候选站/车站筛选就位、「11 站 · 2172 趟经停」 |
| `od.from/to=北京/上海` + `fuzzy=true` | 站站页：模糊勾选、两侧输入就位、「58 趟直达」结果已在 |
| `detail.via_stations_only=false` | 改一次别的设置触发写盘后，文件里仍是 `false`（说明读入内存的是 false，写回的是内存快照） |
| 手输字符 → 自然关窗 | 0.5 s 后 `llt-gui.json` 出现在 exe 旁；未改动时不会产生任何写入 |
| `--config <temp>\llt-gui.json` 指向一份坏 JSON | 正常启动、原文件改名 `.bad`、新文件写在指定位置，exe 旁不产生配置 |
| `cargo test --workspace` / clippy / fmt | 13 个 GUI 单测通过（含 6 个参数解析与 8 个读写路径），无告警 |

一处实施细节：`--config --db x` 这类「选项后面紧跟另一个选项」的写法，不再把 `--db` 当成路径吃掉
（`Args::parse_from` 用 `peekable` 判断），单测覆盖。

---

## 8 风险评估

| 风险 | 可能性 | 影响 | 缓解 |
|---|---|---|---|
| 启动时同步查询拖慢首帧 | 低 | 低 | 有上限的查询已在毫秒级；预留「首次进页再刷新」开关 |
| 恢复查询词但库版本变了（车次/车站已不存在） | 中 | 低 | 现有 UI 已有「没有匹配 / 没有找到」空状态；不额外处理 |
| 配置与数据包不配套（比如车站改名） | 低 | 低 | 同上，空状态兜底 |
| 逐帧比较 + 去抖逻辑写错导致频繁写盘 | 低 | 中 | 单测覆盖 `persist` 的状态机（把去抖抽成纯函数 `should_write(now, dirty_since, changed)`） |
| `on_exit` 签名随 eframe feature 变化 | 低 | 编译期暴露 | docs 注明；不启用 `glow` |
| 坏配置阻断启动 | 低 | 高 | 解析失败一律回退默认值，绝不 `unwrap`/`?` 向上冒泡 |
| 多实例互相覆盖 | 中 | 低 | 只存 UI 偏好；文档说明 |
| 用户找不到配置文件 | 中 | 低 | 错误提示里带完整路径；README 写明位置 |

行为回归面很小：不碰 SQL、不碰 `lltdb`、不新增网络；无配置文件时所有字段取今日默认值。

---

## 9 工作量

| 项 | 估时 |
|---|---|
| `config.rs` + 单测 | 1.5–2 h |
| `main.rs` / `app.rs` 接入（含去抖与错误提示） | 1 h |
| 手工验收 + README | 0.5 h |
| 合计 | 约 3–4 h；实际增改约 600 行（含测试与文档），其中业务代码约 250 行 |

与现有代码风格一致（无 `unwrap`、错误走 `self.error`、纯函数抽出来测），review 成本低。

---

## 10 备选与将来

- **历史记录列表**：已落地为 `history: { train: [String], station: [String], od: [{from,to}] }`（每页 10 条、去重、最近优先），UI 与触发口径见 §14。进一步可扩展的方向：单条删除（行尾 `×`）、每页保留条数可配、带查询日期/结果数的历史项。
- **窗口几何 / 主题**：单开 eframe `persistence`（互不干扰），或存进 JSON 的 `window: {size, pos}` 并在首帧应用；后者更可控，但与 `fit_window()` 的收敛逻辑要合并。
- **查询日期**：标签页已经落盘（`ui.tab`）；日期若也要「接着上次继续看」，加 `ui.date` 即可，代价是启动不再固定是「今天」。
- **配置迁移**：`version` 已经占好位；真正需要不兼容变更时按 version 分支改字段名。

---

## 11 已确认的决策

0. **标签页落盘**（`ui.tab`）：重启回到上次那一页；第一次启动是第一位「站站」。
1. **查询词恢复 + 搜索历史**：每个输入框仍恢复最后一次的值；另在 `history` 段保存三个查询页各自的最近查询（§14）。原「只存上一次、不存历史列表」的第一版决策已被取代。
2. **车站页的「模糊」一起存**（`station.fuzzy`），与站站查询的模糊各自独立。
3. **默认落盘位置 = 可执行文件旁**（绿色版），只读目录靠 `--config` / `LLT_CONFIG` 兜底。
4. **配置格式保持 JSON**，不换 YAML、不另建 SQLite 配置库（复核结论见 §15）。

### 已知行为（不算 bug，记录在案）

- 从车次详情点车站会切到「车站」页并把模糊关掉（现有交互），这个状态同样会被持久化。若此时直接退出、没点「← 上一个车站」，下次启动看到的就是跳转后的车站而不是原来的同城查询。想避免只能放弃「所见即所存」，取舍上选了后者。
- 多个实例同时开启时后写覆盖先写，不做文件锁：配置里全是 UI 偏好，冲突无害。
- 强制结束进程会丢掉最后 0.5 秒内的改动（去抖窗口）；正常关窗由 `on_exit` 兜底。

## 12 Android

Android 上没有「可执行文件旁」这个语义，所以隐式查找不参与：`android/src/lib.rs`
直接指定路径，配置落在应用私有目录（与随 APK 下发的数据库同一目录）：

```
/data/user/0/org.llt.timetable/files/llt-gui.json
```

字段、去抖写盘、坏文件回退、查询词截断全部与桌面一致；`--config` / `LLT_CONFIG`
在 Android 上不生效（进程没有命令行入口）。详见 [`android.md`](android.md)。

Android 的 `Platform::gpu` 是 `GpuPick::Auto`（后端交给 wgpu）：设备上有 Vulkan 就 Vulkan、
没有就 GLES，桌面那套「探测一个」只会多花启动时间。

---

## 13 渲染后端与内存（`render.backend`）

起因：release 版在任务管理器里常驻 350–400 MB，而界面本身很小。量下来这些内存
**不是我们代码的**，是显卡驱动的：

| 项目 | 本机实测 | 是什么 |
|---|---|---|
| AMD Vulkan 驱动的两块 `PAGE_NOCACHE` | 128 + 64 MB | `amdvlk64.dll` 起设备时映射的 GPU 可见堆（核显上就是系统内存） |
| 表面缓冲 | ≈27 MB | 4K 屏 250% 缩放，窗口 3616×1889×4 |
| DX12 / GL 驱动各自的堆 | ≈90 MB | wgpu 默认把 `PRIMARY \| GL` 里的后端**全部**实例化，我们只用其中一个 |
| 字体文件 | 16 MB | `fonts.rs` 用 `fs::read` 整份读进私有堆（思源黑体常规 + 粗体各 8 MB） |
| 其余（egui 字形图集、sqlite 页缓存、查询结果） | ≈30 MB | 业务数据，不值得再抠 |

对照实验：纯 winit 空窗口 = 2.4 MB；eframe + wgpu 的 hello world = 240 MB（只开 Vulkan）。
所以能动的只有前两行——而表面缓冲只能靠窗口大小，底层大头另有其事。

### 两项改动

1. **只启用一个后端**：`Platform::gpu = GpuPick::Probe(DESKTOP_GPU_CANDIDATES)`（DX12 →
   Vulkan → GL，第一个能列出适配器的就只用它；全部探不到才退回 wgpu 默认的全开）。
   配置里的 `render.backend` 可以钉死某一个，`WGPU_BACKEND` 环境变量优先于两者。
   `options()` 不再自带 `wgpu_options`，而是由 `run_with` 在 `run_native` 之前填好。
2. **字体改成只读映射**：`fonts.rs::map_font` 用 `memmap2` 把字体文件映射进来
   （`FontData::from_blob` 本来就接受「已经共享的字节」），那一份从私有堆变成文件缓存。

### 实测（Windows 11 / Radeon 核显 / 4K 屏 250% / 数据 20261108）

| 配置 | 专用内存（常驻） | 相对改动前 |
|---|---|---|
| 改动前：后端全开 + `fs::read` 字体 | 365 MB | — |
| 改动后缺省（探测 → Vulkan） | **264 MB** | −101 MB |
| `render.backend = "gl"` | **241 MB** | −124 MB |
| `render.backend = "dx12"` | 357 MB | −8 MB |

- 启动耗时：窗口出现 77 ms → 139 ms（探测多建了一个 wgpu 实例，一次性）；
  用 `WGPU_BACKEND` 跳过探测时仍是 77 ms。
- 稳定性：连续 90 s 数字不动（不是泄漏）；GL 是例外，它启动后 10 s 内会自己把
  85 MB 还回去（339 → 253），拿它做对比时别只看刚打开那一瞬。
- 渲染检视：三种后端各截图对比过（浅/深色、站站结果表、改窗口尺寸后重绘），无差异。

### 已知限制（选 GL 之前先看这里）

- GL 依赖显卡厂商的 GL 3.3 驱动。远程桌面 / 没装驱动的虚机里只有微软的 GDI Generic
  GL 1.1，wgpu 起不来，**窗口都出不了**（DX12 还能退到 WARP）。所以缺省不用 GL，
  它是需要自己写进配置的选项。
- 探测顺序后来改成 **DX12 优先**（原来是 Vulkan 优先）：wgpu 30.0.2 在 Vulkan 上给空
  bind group layout 预建 descriptor pool 时 `poolSizeCount == 0`，Intel 核显旧驱动
  （`igvk64.dll`，UHD 630 等）会直接访问违例，进程一启动就退出、**没有窗口**；
  DX12 能列出适配器时根本不会加载 Vulkan 驱动。`render.backend` / `WGPU_BACKEND`
  仍可显式钉死 Vulkan。
- 换机器（NVIDIA / Intel、1080p）数值差别很大，建议先在目标机器上量一遍再定缺省：
  任务管理器的「内存」列就是这里的专用内存；想拆开看具体是哪个后端占的，用
  `WGPU_BACKEND` / `render.backend` 分别跑一遍对比即可。

---

## 14 搜索历史（`history`）

实现位于 `gui/src/history.rs`（纯数据与规范化，带单测）与 `gui/src/app/mod.rs`（记录时机、下拉与设置页）。

### 数据模型

`llt-gui.json` 顶层新增 `history` 段（`#[serde(default)]`，老配置没有该段时为空）：

```json
{
  "history": {
    "train":   ["G1", "G53"],
    "station": ["北京南", "北京"],
    "od": [
      { "from": "北京南", "to": "上海虹桥" },
      { "from": "上海虹桥", "to": "北京南" }
    ]
  }
}
```

- 下标 0 是最新一条；每个列表最多 `HISTORY_LIMIT = 10` 条。
- 规范化：车次去空白并转大写；站名与站站站名去首尾空白（全角转半角由查询侧统一口径传入）；单条最多 32 字符。
- 去重：已存在时提到最前，不产生重复项；站站按 `(from, to)` 有序对区分方向，不合并反向。
- 加载时 `History::sanitize()` 清洗手改配置：去空项、去重、截断超长字符串、截断超出上限的条目。非法历史项不算整份配置解析失败。
- 空写盘、删字段、加未知字段都按既有兼容规则处理（见 §3）。

### 何时记一条

只记「确认过的有效查询」，不记逐键前缀：

| 页面 | 有效条件 | 记录内容 |
|---|---|---|
| 车次 | `normalize_code(query)` 非空 | 规范化后的车次号（`g1` → `G1`） |
| 车站 | `station_board_for.is_some()`（已解析到车站 / 同城组） | 用户输入解析后的站名 / 城市名 |
| 站站 | `od_plan_query.is_some()`（两站都已解析且不是同一同城组） | `(出发, 到达)` 一站对 |

触发时机：

- **停手去抖**：输入每次产生有效查询时重置 1.2 s 计时器（`HISTORY_SETTLE`），到点才记最终输入；期间继续打字不会把 `G` / `G1` / `G12` 塞进历史。计时器会主动 `request_repaint_after`，停手后即使没有新输入事件也会到点记录。
- **立即确认**：输入框按 Enter、点候选站 / 候选同城组、点历史项、输入框失焦、切换标签页时立即记，不等去抖。
- **退出兜底**：`on_exit` 先 `flush_pending_history()` 再去抖保存配置，避免关窗前 1.2 s 内的查询丢失。
- **启动不记**：启动时 `refresh_restored_queries()` 重跑上次查询词不会重复写历史。
- 清空输入框会取消尚未落地的待记项；历史变化与普通配置共用 `persist()` 的 500 ms 去抖与原子写盘，**不单独写文件或直写数据库**。

### 界面排版与交互取舍

- **不铺常驻 chip 行**：在输入框下常驻一排历史 chip 会永久占一行高度，窄窗（≤ 820 切底部面板、≤ 580 上下排）和手机横屏里结果表本就被压得很紧。改为一颗小按钮「历史」+ 按需弹出的下拉：**平时零额外高度**，点开才占层。
- **桌面左栏（宽 ≥ 820 且左栏展开）**：输入框独占整行（车次 / 车站页也是），输入框以下由 `rail_query_options_ui` 排成对齐的表单，不再把日期 / 模糊 / 清空 / 列设置平铺换行：
  - `日期` 行：短标签列（`theme::RAIL_LABEL_WIDTH = 32`，刚好放下两个汉字，标签与控件只隔一个 `GAP_S`）+ 日期（星期 + 今天）；
  - `匹配` 行（站站 / 车站）：标签列 + 模糊站名复选框；车次页没有这一行；
  - 操作条：`[历史] [列设置] [清空]` 三颗等宽按钮铺满栏宽，没有历史 / 没有可清内容时置灰常驻，位置不随字数跳动；
  - 车站页有摘要时加一行 `当前  北京 · 11 站`。
  - 下方分区沿用短标签列：`视图 [表格][路线]` 一等分两段按钮、筛选里的车次类型（每个类单独一行，类名后跟该类的字头前缀；默认全部选中、没有「全部」按钮；点类名一次取消 / 恢复该类全部前缀，字头支持多选取消 / 补选）、出发 / 到达 / 车站 chips、`票务 [ ] 在线查询`，右侧控件与换行后的 chips 都从同一条竖线开始。
  - 路线参数区换成四字标签列（`theme::ROUTE_LABEL_WIDTH = 56`）：`出发晚于` / `换乘等待`（值带「小时」后缀，悬停写明是上限） / `排序`，三行之间对齐，且不把上面的短标签行拉宽。
- **窄窗 / 触摸屏（无桌面左栏）**：仍走 `query_row_tail` 的紧凑横排，顺序为 `输入 → 历史 → 日期（星期 / 今天）→ 模糊 → 清空 → 摘要`；同一颗「历史」按钮，不在底栏重复放第二颗。筛选 chips 行也复用同一标签列宽度，便于窄屏换行对齐。
- **没有历史时**：按钮置灰，悬停说明「暂无搜索历史」，不弹空面板。
- **下拉面板**：固定宽 260 点（窄窗按可用宽度收）；抬头「最近查询」右端「清空」，点清空进入两步确认（「确认 / 取消」），防误触；行高用 `theme::list_row_height()`，整行可点、选中/键盘高亮用 `selected` 样式；最大高度按窗口高度 35% 夹到 4–8 行，超出滚动。
- **键盘与互斥**：下拉打开时 ↑ / ↓ 移动高亮、Enter 选中、Esc 收起（`poll_history_keys` 在帧首消费，抢在焦点导航与结果表之前）；再点一次「历史」收起；点输入框、输入文字、切页时自动收起；打开历史会关掉候选站下拉，二者不会叠在一起。
- **点一条的反馈**：车次 / 车站填回对应输入框，站站同时填回出发与到达，立即重查并把该条提到最前；触摸屏点完顺手收键盘、焦点还给输入框。
- **设置页**：「搜索历史」小节显示 `车次 N · 车站 N · 站站 N` 与带确认的「清空搜索历史」；「恢复默认设置」只重置外观 / 行高 / 渲染后端 / 左栏宽度 / 表格列 / 启动项，不动历史。
- 单条删除（行尾 `×`）暂未做；每页 10 条 + 整页清空足够覆盖当前使用规模，需要时再补。

### 验证

- `cargo test -p llt-gui --lib`：`history` 4 条纯逻辑测试（MRU 去重、上限与空项、站站方向、手改清洗）、`config` 缺历史段旧文件 / 手改超量清洗 / 往返、`app` 的 `egui_kittest` 历史下拉测试（未点开无内容、点开列出、点行回报下标、清空两步确认）与左栏排版测试（标签列对齐、操作条三等分同高、不超出侧栏）。
- inspection 实跑（临时场景脚本，截图落 `out\agent\`，不入库）：
  - 1280×800 浅色 / 深色：站站查询后表格左栏（日期 / 匹配 / 操作条 / 视图 / 筛选 / 票务）、路线视图（出发晚于 / 换乘等待 / 排序对齐）、站站模糊多同城站筛选、车站页（当前摘要 + 类型逐行 + 字头前缀 + 其他 + 筛选）、车次页（整行输入 + 操作条）逐一检查对齐与溢出；默认全选、点类型取消 / 恢复整类、字头多选取消与类内单独补选也实点核对；
  - 900×800 深色（左栏收到最小宽度 300 + 非今天的日期）：日期行的「今天」按钮仍放得下，路线参数不溢出；
  - 420×800 深色：无桌面左栏的紧凑横排保持原样；历史下拉 / 点条重查 / 落盘 `history` 段与之前一致。
- 未真机验证：触摸模式下底栏布局的历史入口弹出方向（egui `Popup` 自带越界翻转，逻辑与桌面共用 `query_row_tail`）。

---

## 15 配置格式复核：JSON / YAML / SQLite 数据库

> 问题：配置文件用 JSON、YAML 还是 SQL 数据库更符合这个应用的要求？
> 结论：**保持 JSON（`llt-gui.json`）**。需要单独存的历史/缓存仍用旁边的小 JSON 文件（如 `llt-fares.json`）；不与只读时刻表库混用，也不引入 YAML。

### 应用对这个文件的实际要求

1. **数据很小、弱结构化**：当前配置约 0.8–1.5 KB；加历史后最多 30 条短字符串 / 站对，仍 < 4 KB。是「偏好快照」而非关系数据。
2. **人可读、可手改、可删可备份**：绿色版语义（exe 旁一套目录直接复制），用户要能打开看一眼改主题 / 后端 / 列设置。
3. **与时刻表库解耦**：`llt-timetable.sqlite` 是 `llt build` 的产物，重建即覆盖，且 GUI 通过 `lltdb` 只读打开——用户偏好写进去会被一次更新抹掉（§2 的 C 方案，直接排除）。
4. **依赖与维护成本低**：workspace 已依赖 `serde` + `serde_json`，没有 YAML 解析器；不引入新依赖是明确约束。
5. **写盘安全与容错**：原子写（临时文件 + rename）、坏文件改名 `.bad` 并用默认值启动、缺字段用默认值、未知字段忽略、纯函数可做单测。
6. **前后向兼容**：`version` 标记 + `#[serde(default)]` + 忽略未知字段，老版本升级不丢配置。
7. **单进程为主、低频写**：输入/操作去抖 0.5 s 写一次；多实例同时运行只会后写覆盖先写，且内容都是偏好，无害；没有并发读写、事务或索引需求。
8. **跨平台一致**：Windows 桌面 + Android（应用私有目录）共用同一份纯 Rust 读写；不能有平台专属锁或旁文件依赖。

### 对比

| 维度 | JSON（现状） | YAML | SQLite 配置库（独立文件） |
|---|---|---|---|
| 新增依赖 | **0**（`serde_json` 已在 workspace） | 需 `serde_yaml`（上游已归档停更）或 `serde_yml` 等替代；编译时间、Android 包体都增加 | 需新增一份可写库文件与建表/迁移代码；`rusqlite` 虽有，但 GUI 只读写文本的逻辑要整体改写 |
| 可读 / 手改 | ✅ 结构直白；不支持注释和尾逗号 | ✅ 支持注释、更紧凑；但缩进敏感，手改易错 | ❌ 需 SQLite 工具查看，不能直接阅读/编辑/对比 diff |
| 类型明确度 | ✅ 类型严格，`"on"` / 日期等按 schema 解析 | ⚠️ 隐式类型多：`on/off/yes/no`、未加引号的日期、前导零、制表符宽度都可能变义 | ✅ 建表约束强，但迁移需改 schema |
| 版本兼容 | ✅ 缺字段默认 + 忽略未知字段，已有多轮验证 | ✅ serde 同样支持，但语法/解析器行为带来额外风险 | ⚠️ 需要显式 schema 版本与迁移步骤；旧文件字段缺失靠 `ALTER TABLE` / 默认值 |
| 原子写与恢复 | ✅ 已实现 `.tmp` + rename + `.bad` 回退 | ✅ 可照搬，但要换解析器 | ✅ 事务安全；但文件损坏后无法手改抢救，且 WAL 可能留下 `-wal`/`-shm` 旁文件，影响绿色版「拷一个文件就走」 |
| 启动开销 | 毫秒级（KB 级文本） | 同量级但解析器更重 | 需开连接、读 schema / 查询，远高于读 4 KB 文本；且建 wgpu 设备前还要先 `load_backend` 单独读一项，文本读一次即可 |
| 并发 / 规模 | 整份快照写盘；30 条历史绰绰有余 | 同 JSON | 优势在大量数据、索引、部分更新、并发事务——本应用完全用不上 |
| 出错影响面 | 只回退偏好，数据包不受影响 | 同 JSON（但手改更容易触发整体回退） | 需管理库文件损坏/锁竞争/迁移失败，影响面更大 |
| 测试成本 | ✅ 纯文本往返、坏文案例易测 | 需覆盖解析器怪癖 | 需临时库文件、连接与迁移测试 |
| 已有资产 | ✅ 已落地并有一组配置/历史测试与文档 | 需重做读写、迁移、手改兼容 | 需重做全部持久化 |

### 结论与边界

- **JSON 胜在「刚好够用 + 零新增依赖 + 已有成熟容错」**：本应用要的是可读、可手改、可随目录带走、坏了能退回默认的偏好快照；JSON 的缺点（没注释、略啰嗦）对此场景无实际影响——文件由程序整份写出，手改只改个别开关。
- **YAML 的收益（注释、少些括号）换不来成本**：多一个解析依赖及维护风险（`serde_yaml` 已停止维护），缩进与隐式类型让手改更容易触发「整份回退默认」，而配置里几乎没有需要注释解释的复杂结构。
- **SQLite 适合「数据」不适合「偏好」**：它的事务/查询/索引能力在这里没有用武之地，反而牺牲可读性、绿色版单文件语义与解析容错；唯一合理的用法是**另建**用户库（不能碰只读时刻表库），那也应等数据规模真正上来再做。
- **何时重新评估**：若历史从「每页 10 条」演进成无上限、带时间戳/结果摘要/搜索统计，或需要多设备同步、加密、并发写入/部分更新，可考虑拆出独立的 `llt-history.sqlite`（或继续用 JSON Lines），`llt-gui.json` 里的偏好仍保持 JSON——按数据类型分文件，而不是把偏好塞进 SQL。
