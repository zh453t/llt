# fixtures

`llt-timetable.sqlite` 是 `lltdb` / CLI `query` / `lltdata::local` 测试默认读取的
**迷你时刻表库**（约 110 KB，由 `scripts/data/make_fixture.py` 生成）。

它只带测试断言需要的固定样例：G1（北京南 06:30 → 上海虹桥 11:24）、35 趟
`G101…G135`、`G54` / `Z54` 重号、`Z322/Z323`（成都西显示 Z322、广元调向显示 Z323）、
`Z175`（南京跨零点）、`G999`（固定 `今天 12:00` 场景里的路线卡片）、北京 11 站 /
天津+滨海 12 站同城组、成都城市名节点与几条电报码。表结构、`meta` 版本 / 计数
与 `llt build` 产物一致。

- 干净检出 / CI 直接 `cargo test --workspace` 即可，不需要本机 `out/timetable/`。
- 想拿本机完整库验证同一批测试：`$env:LLT_TEST_DB = "out\timetable\llt-timetable.sqlite"`。
- 改样例时改 `scripts/data/make_fixture.py` 再跑 `py scripts/data/make_fixture.py`，
  不要手改 `.sqlite`；生成结果是确定的，二进制与 `.gitattributes` 的 `binary` 标记一起提交。
- 场景脚本 `scripts/debug/scenario.ps1` 在没有 out 库时也会退回这份库（见 `scripts/debug/README.md`）。
