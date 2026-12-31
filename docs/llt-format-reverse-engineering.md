# LLT 离线时刻表数据格式逆向报告

对象：`com.lltskb.lltskb` 5.3.9 的离线数据包 `an.db`。解密后的字段、判定口径与边界情况都落在
`crates/lltdata/src/*.rs` 的模块文档与 `crates/lltdb/src/{date,fare,extras,transfer}.rs`
的实现里；本文件保留格式规格、语义判据与历史坑位，不再重复代码注释。

> 文中条数、字节数是 20261105/20261127 快照的测量值；实测 20261030 → 20261205 六个数据包
> 格式与编码完全未变，只有条目数量变化。当前规模以运行后的 `meta` 表或 `meta.json` 为准。

## 1 结论

- **不是加密**：无密钥 / IV / MAC，站名与车次明文 UTF-8，匿名 HTTP 可下载；难点是无文档、
  无魔数、无版本号、非标准编码（`base255` / `base128`）以及代码混淆。
- **强度是混淆级**：格式即唯一秘密；数据层没有校验，可被篡改而客户端静默接受。
- **可核对性**：全部 20 个 `T*.dat` 分片能恰好消费完；跨天时刻、累计里程、同城组、经由里程
  都能用总里程 / 站名交叉校验。

## 2 分发与结构

| 层 | 内容 | 说明 |
|---|---|---|
| 分发 | `http://down.lltskb.com/an.db`（`android.ver` 的 `dataUrl`） | 实为 ZIP，64 条目，压缩比约 2.54× |
| 索引 | `s.i` / `t.i` | `u16be count` + `count × (u16be len + UTF-8)`，即 Java `writeUTF` |
| 分片 | `T0..T19.dat`、`S0..S9.dat` | 按「编号 % N」路由，片内 key 升序、步长恒定 |
| 记录 | `[key 2B][head 15B][stop × N]`（车次分片为 `N × 7B`） | 变长但可逐条切分，文件恰好消费完 |

## 3 编码原语

| 原语 | 定义 | 用途 |
|---|---|---|
| `base255` | `b0*255 + b1`，字节值 ≤ `0xFE` | 车次号、站号、停站数、里程 |
| `base128` | `b0 + b1<<7 + b2<<14 + b3<<21`（定长 LEB128） | `YYYYMMDD` 日期 |
| 字符串 | `u16be 长度 + UTF-8` | `.i` 索引；其他文件多用 `1B 长度 + UTF-8` |

`base255` 用 255 而非 256 换取 **`0xFF` 恒不出现**（可作哨兵），65,024 上限足够站号 / 里程 / 停站数。

## 4 数据文件规格

### 索引与主表

**`s.i` / `t.i`**：`u16be count` 后跟 `count` 个 `u16be len + UTF-8` 名称；编号即数组下标。

**`T{N}.dat`**（车次 `i` 在 `T[(i+1)%20].dat`，`S{N}.dat` 同理 `(j+1)%10`）：

```
key   2B base255 → 车次编号
head 15B [0]车型 id        [1][2]保留       [3..6]开行起 YYYYMMDD
         [7..10]开行止      [11..12]保留     [13..14]停站数 N
stop  N × 7B：站号 base255 | 时 | 分 | 停留分钟 | 累计里程 km base255
```

车型 id 高 4 位新/空调，低 4 位 `0` 普快、`1` 快/特快、`2` 普客、`3` 动车、`4/6` 高速、`7` 市郊。
时刻语义：首站取发车分钟，中间站为到达、发车 = 到达 + 停留，末站为到达；00:00–23:59 循环，
**跨天没有字段**，由 lltdb 按累计分钟进位。`S{N}.dat` 为 `key 2B 站号 | count 2B | count × 2B 车次号`。

### 交路与餐车（`jlb.dat`）

```
S1 int32 n; n × { i32 起始日, i32 终止日, i32 v1, i32 v2,
                  b255 企业 id, 1B len+UTF8 编组, 1B len+UTF8 交路串 }
S2 int32 n; n × { i32 车次号, i32 起始日, i32 终止日, 1B len+UTF8 餐车 }
```

交路串如 `DJ5904#G549#G748#G1049`：`#` 分段为套跑链，`/` 为同车次方向变体；匹配时拆段后
用「段首车次号 == 查询车次」且 `起始日 <= 查询日 <= 终止日`。企业 id 指向 `extra.dat` S1。

### 票价文件（`p0–p4` / `pk0–pk9` / `rwp` / `dwp`）与普通票价表

两套记录布局，键都是「站对」（正反向均可命中）：

```
LAYOUT_P : [a 2B base128][b 2B base128][n 1B] + (6n−1) B
           内容 = [n][pA 2B][pB 2B] + (n−1) × {车型 2B, v1 2B, v2 2B}     ← p* / rwp / dwp
LAYOUT_PK: [a 2B base255][b 2B base255][n 1B] + n × {车型 2B, flag 1B, 值...} ← pk*
           flag 位：1=硬座 2=软座 4=硬卧(3 值) 8=软卧(2 值) 16/32=保留
```

- `p0–p4` 为动车组两价，`rwp` / `dwp` 为卧铺两价，`pk*` 为特殊站对四组价（命中即覆盖普通公式）。
- `pk*` 只收录 338 个特殊计价站对；其余按里程查 `price_rates`（113 行普通票价表），公式在
  `crates/lltdb/src/fare.rs`（`get_price_normal` 的空调/非空调与快速/普快分支；已修正新空调
  普快漏收加快费）。表内金额单位都是「角」，输出时偶数为整数元、奇数为 `.5`。
- 普通表 20 列：`[0..1]` 里程上下限、`[2..3]` 非空调硬/软座、`[4]` 快速加价、
  `[5..7]` 非空调硬卧上中下、`[8..9]` 非空调软卧上下、`[11..12]` 空调硬/软座、
  `[13]` 空调快速加价、`[14..16]` 空调硬卧、`[17..18]` 空调软卧、`[19]` 空调费。

### `extra.dat`（五段）

```
S1 base255 n; n × (1B len+UTF8)                              企业/担当段表
S2 base255 n; n × { b255 车次, b255 企业, 1B nSt,
                     nSt × { b255 站号, 1B nJpk,
                             nJpk × { u32 start, u32 end, 1B len+UTF8 检票口 } } }
S3 b255 nA; nA × b255; b255 nB; nB × b255; b255 nC; nC × b255  复兴号三色（后写覆盖前写）
S4 b255 n; n × { b255 车次, 1B k, k × b255 站号 }           调向站（车次 × 车站）
S5 base255 n; n × base255                                    市域列车
```

`extra.dat` 的 S1 企业表供交路使用，S4 调向站写进 `stops.is_turn`；复兴号三色与市域列车
按项目决定不落库（只顺序跳过、校验消费完）。S2 检票口段目前为空。

### `plat.dat`、`xw.dat`、`sn.dat`

```
plat.dat: u32 count; count × { u32 车次, u32 车站, 1B len+UTF8 站台/出站口 }
xw.dat  : b255 n; n × { b255 车次, b255 席别掩码, 1B k, k × { b255 里程, 1B nameIdx } }
sn.dat  : S1 short n; n × writeUTF（城市名，虚拟 id 从 10000 起）
          S2 short n; n × { short gid, 1B k, k × short 车站索引 }
          S3 short n; n × (1B len + UTF8 "站名-电报码")
```

- `plat.dat` 同 `(车次, 车站)` 后者覆盖前者；写进 `stops.platform`，取值多为 `"1"`…`"19"` 等站台号。
- `xw.dat` 按里程分段决定该站显示车次名的第几段（`t.i` 车次名按 `/` 拆开）；无记录时按全 1
  席别掩码，取最后一个 `km <= 停站里程` 的分段，`nameIdx` 越界回落第 0 段；写进 `stops.display_train`。
  车次 `seat_mask` 写进 `trains.seat_mask`，决定四列票价是否显示。
- `sn.dat`：`gid` 是规范节点（车站下标或 `≥10000` 的城市虚拟节点），**gid 自身不在成员向量里**，
  App 查询时插到首位；互为镜像的组（如天津 `192` 与 `2310`，成员仅差自身）要取并集。
  同城组写入 `same_city_groups` / `same_city_members`，供「模糊站名」与同城选择使用。

### `routes.dat` 与 `sp.dat`

```
routes.dat:
  S1 int32 nLines; nLines × { i32 lineCode, 1B len+UTF8 lineName, i32 nItems,
                              nItems × { 1B len+UTF8 站名, 1B len+UTF8 电报码, i32 flag, i32 里程 } }
  S2 int32 nRoutes; nRoutes × { 1B len+UTF8 车次内部编号, 1B len+UTF8 终到站, i32 nPoints,
                                nPoints × { 1B len+UTF8 站名, i32 lineCode } }

sp.dat（六段）:
  S1 int32 n;  n × 16B { i32, i32, i32, b255, b255 }          多方案记录（TSDD）
  S2 int32 n;  n × (1B len+UTF8)                               车次内部编号（索引=车次编号）
  S3 b255 n;   n × (b255 id + 1B len+UTF8)                     省
  S4 int32 n;  n × (i32 站号 + b255 市 + b255 省)              站 → 行政区
  S5 int32 n;  n × (b255 站号 + 1B len+UTF8 "省 市 区")         站 → 文本
  S6 int32 n;  n × (1B len+UTF8 "站名,城市")                    站名 → 城市别名
```

- `routes.dat` 线路记录里 code 0 是占位模板需跳过；车次经由表的 key 是 `sp.dat` S2 的**内部编号**
  （如 `D6420/D6421 → 5c000D642005`），不是车次号。
- 车次经由只存「换线点」序列，完整逐点经由由线路表按相邻点在各自线路上的区间展开，里程按
  线路内里程差累计；相邻同名站合并，跨线点线路名用 `/` 拼接。
- `sp.dat` S2 的编号同时用于在线时刻表 / 列车状态接口。其余 S1/S3–S6 不落库。

### 写入 SQLite 的结构（schema 10）

由 `crates/lltdata/src/export.rs` 定义：`meta`、`stations`、`trains`、`stops`（`WITHOUT ROWID`，
`arrive` / `depart` / `dwell_min` / `day` 为从累计分钟推导的虚拟列），以及 `lines` /
`line_stations`、`route_lines` / `route_nodes` / `train_routes`（按车次压缩的 `points` BLOB）、
`duties` / `duty_segments` / `duty_trains`、`dining_cars`、`city_nodes` / `same_city_groups` /
`same_city_members`、`tele_aliases`、`price_rates` / `price_pairs` / `price_items`、
`public_fares`。`stops` 不再存 `train` / `station` 文本，查询时连接 `trains` / `stations`；
`train_routes.points` 的点格式与解码见 `crates/lltdb/src/extras.rs`。

## 5 关键语义

### 开行判定

`trains.date_from` ~ `date_to` 是车次的开行区间；`trains.rule_index` 指向 `train_rules`（周期天数
`period` 与位掩码 `mask`），无规则表或 `period <= 1` / `mask == 0` 时按区间内天天开行。
判定先看区间，再按 `(查询日 - 起日) % period` 取位；**周期相位相对每条车次自己的起始日**，
不是固定星期锚点（所以同一 `rule_index` 在不同车次上真实星期模式会平移）。累计分钟与
日期换算在 `lltdb::date`，完整规则校验在 `crates/lltdb/src/date.rs` 测试中复刻。

### 同城与经由

- 同城组取并集后去重，标题取成员最多的镜像组；站名 / 城市名解析为候选集合的口径在
  `lltdb::extras::Db::same_city_selection`。
- 经由点的「是否车站」按站名是否在 `s.i`（即 `stations` 表）里判定；非车站多为线路所 / 信号所。
- 经由预算按累计里程，与停站表里程交叉核对；个别环线车次里程非单调属数据本身特征。

### 时间与跨天

停站时间用累计分钟（`(第几天 - 1) * 1440 + 钟点`）表达，首站发车、中间站到发、末站到达；
跨零点的停站发车比到达多一天。`stops.day` 记的是**到站**日，发车可能已进入下一天，
因此站到站查询统一用累计分钟与 `origin_ymd` 倒推始发日期，不直接比较 `HH:MM`。

## 6 验证与未解点

- 结构验证：`T*.dat` 逐条恰好消费完全部字节；`s.i` / `t.i` 编号无重复；`stops` 里程与
  `T*.dat` 末站里程交叉一致。
- 语义验证：跨天车次、隔日开行规则、镜像同城组、经由总里程、特殊站对覆盖价均与公开查询/界面一致。
- 未落库字段：`extra.dat` 的复兴号三色（S3）与市域列车（S5）按项目决定不建表；`sp.dat` 除 S2
  外只做结构化跳过；`sch.dat` / `ts.dat` 在本数据包为 0 字节占位。
- 安全结论：明文分发、无完整性校验；若需防篡改应做记录级 MAC 或分片 AEAD，并加文件头/版本号。
- 复现命令与字段解析以 `crates/lltdata` 的模块文档、单元测试及 `llt build` / `llt query` 为准。
