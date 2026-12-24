# xuanxue 模块迁移记录（玄学五行）

## 已覆盖 API（9 / 9）
`GET /api/xuanxue/industries?wx=`（行业→五行总表）与 `GET /api/xuanxue/calendar?date=`（逐日玄学要素）、`GET /api/xuanxue/calendar/month?month=YYYYMM`（整月，含涨停数）、`GET /api/xuanxue/stock/{date}?wx=`（当日涨停池按行业→五行分组 + 量比/5 日涨幅）、
`GET /api/xuanxue/daily?date=` 与 `GET /api/xuanxue/daily/{date}`（五行盘局引擎）、`GET /api/xuanxue/backtest?days=&end=`（逐日回测）。

## 实现（`src/modules/xuanxue/mod.rs`）
- `INDUSTRY_WX` 115 项，与源 `xuanxue/industry_wx.py` 逐项一致；`industry_wx()` / `wx_industries()` 辅助函数。
- `wx` 参数校验 `^[金木水火土]$`（非法 422）；返回 `{total, indices}`。
- 差异：JSON 对象的键序由 serde_json（BTreeMap）决定，与 Python dict 插入序不同（对象语义上无影响）。

## 日历基础常量（`src/modules/xuanxue/calendar.rs`，本轮的下一步）
- 五行生克（SHENG/KE/WX）、天干五行、地支五行/阴阳、建除十二神（吉凶/仓位上限/建议）、
  纳音五行表（含源中的空值项 `泉水`）、旺相休囚死（`wx_state(月支五行)`）。
- 已实现（经 lunar_python oracle 对拍）：日柱六十甲子（2000-01-01=戊午基准）、旬空、日纳音（60 项纳音表）。
- 已实现节气与三柱：`jieqi_data.rs`（1900~2100 年 24 节气，由 lunar_python 生成）、`daily.rs`
  （年柱按立春精确时刻、月柱按节、建除按 lunar_python 的日期级月支口径、月令旺相休囚死、上/下节气、农历中文），
  已暴露 `GET /api/xuanxue/calendar?date=`。
- 已实现 Solar→Lunar：`lunar_year_data.rs`（1900~2100 年，由 lunar_python 生成的每年新年公历日、闰月、各月天数）+ `lunar.rs`
  （转换、年/月/日中文、闰月「闰X」）。与 oracle 对拍通过，并验证 2025 闰六月。
- 尚未实现：Solar→Lunar 转换、年柱/月柱（依赖节气）、农历中文、逐日 `daily()` 组装
  （需移植 lunar-python 的历法数据表与算法，Q-003）。

### oracle 值（lunar_python 1.4.8）
| 日期 | 日柱 | 旬空 | 日纳音 |
|---|---|---|---|
| 2000-01-01 | 戊午 | 子丑 | 天上火 |
| 2025-01-29 | 戊戌 | 辰巳 | 平地木 |
| 2026-09-24 | 辛丑 | 辰巳 | 壁上土 |
| 2026-12-24 | 壬申 | 戌亥 | 剑锋金 |
注意：源 `NAYIN_WX` 表的键是「泉水」，而库输出「泉中水」，所以该纳音日五行映射为空串缺失（与源行为一致，非迁移引入）。

## 预测与结算（`src/modules/xuanxue/predictor.rs`）
对齐 `app/xuanxue/predictor.py`：以 `date` 前一交易日 Y 为基日，涨停池 + 量比≥1.2 + 仅保留 `src=zt`，
技术过滤（60 日高点≥96% 且昨日未封板）、日历宜攻 ∩ 昨日盘面强五行（涨停池行业五行占比>20%）分档，
结算按基日收盘算开/低/高/收涨幅与命中率。使用 Python 银行家舍入 `round_ties_even` 对齐 `round()`。

## 测试
- `cargo test xuanxue`：1 个单元测试（映射总数/抽样值/水组数量）。
- `cargo test`：86 passed。
- 冒烟：总表 115 项；`wx=火` → 39 项；`wx=x` → 422。

## oracle 对拍（20261204）
`daily_signal` 的 Rust 与 Python 输出逐字段一致：`day_ganzhi=壬子, day_wx=水, month_ling_wx=水,
wx_count={火18,水3,木8,土3,金4}, zt_total=36, attack=[木,水], avoid=[火,土], attack_pct=0.306,
strong_wx=[火,木], jianchu=除, cap=0.9, holiday_soon=false, holiday_days=0, day_nayin=桑柘木`。

## 扩展 oracle 对拍（日历全字段）
对 14 个日期（2000-01-01、2015/2020/2024/2025/2026 多个日期，含立春边界 2025-02-03、年末 2026-12-24）
逐一比较 `GET /api/xuanxue/calendar` 与 Python `app.xuanxue.calendar.daily` 的**全部字段**：
**0 处不一致**。

## oracle 对拍（predict / settle）
同一 DB 副本上比较 Rust HTTP 与 Python `predictor.predictions()` / `predictor.settle()`，
4 个日期（20261204、20261103、20260924、20260615）× 2 端点全字段（含 `all`/`groups`/`dropped`/`top` 与
结算逐行开高低收涨幅、hits/hit_rate）：**0 差异**。
- 20261204：base=20261203，total=61，settle hits=19, hit_rate=0.311
- 20261103：base=20261102，total=58，settle hits=38, hit_rate=0.655
- 20260924：base=20260923，total=40，settle hits=19, hit_rate=0.475

## HTTP 全字段对拍（2026-12-24，9 个 GET 端点）
同一 DB 副本上比较 Python FastAPI TestClient 与 Rust axum HTTP 输出（携带管理员令牌，含缓存 key 校验）：
`/api/xuanxue/daily`、`/daily/{date}`、`/industries`（含 `wx=金`）、`/calendar?date=`、`/calendar/month?month=202612`、
`/stock/{date}`、`/backtest?days=60`、`/predict?date=`、`/settle?date=` 全字段 **0 差异**。
本轮对拍发现并修复：
1. `wx_ratio`（土 0.062 vs 0.063）与 `attack_pct`（0.237 vs 0.238）舍入差异：统一改为 `common::py_round`（Python 银行家舍入），
   并修复 `xuanxue/mod.rs` 中 `vol_ratio`/`chg5` 的 `(x*100).round()/100` 写法。
2. `calendar/month` 的 `zt_count`：Q-012 用户确认「同步修复两端」后，Python 与 Rust 均改为真实涨停家数累加；对拍 `month=202612` 0 差异（20261201=65、20261202=85、20261203=88、20261204=37、20261205=0，合计 720，14 个非零日）。
3. 非法 `month`（`2026-12`）：源实现未捕获 `ValueError` → 500；已按行为 oracle 对齐为同样的 500「服务器内部错误」（见 NEEDS_CONFIRMATION Q-011）。

## 差异 / 待确认
- 农历引擎已以 vendored lunar_python 1.4.8 为 oracle 纯 Rust 重写，逐日全字段比对 0 差异（Q-003 已闭环）。
- JSON 对象键序由 serde_json（BTreeMap）决定，与 Python dict 插入序不同（无对象语义影响）。
- `calendar/month?month=2026-12`：已按源对齐为 500（Q-011）；`zt_count` 已两端同步修复为真实家数（Q-012 闭环）；`/api/docs` 与 `/api/openapi.json` 已实现（Q-013 闭环）。
- 校验文案：`date`/`month`/`wx`/`days` 等非法入参已按 FastAPI/Pydantic 文案对齐（validation 场景 47 步 0 差异）；`/api/xuanxue/predict?date=abc`、`settle?date=abc` 已复刻源 500 文案。
- 舍入：全模块使用 Python 银行家舍入（`common::py_round`）。
- HTTP 场景对拍：47 个校验场景 + 全部 GET 对拍 0 差异。
