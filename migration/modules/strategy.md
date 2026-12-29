# strategy 模块迁移记录（选股/回测/收益统计）

## 覆盖 API（13 / 13）

所有 `strategy.router` 路由都要求 `pick:run` 权限（对齐 `app/main.py` 的
`app.include_router(strategy.router, dependencies=[Depends(auth.require_perm("pick:run"))])`）；
未登录 401「需要登录」、无权限 403「权限不足」。`/api/stock/{code}/kline` 为公开路由。

| 路由 | 说明 |
|---|---|
| `GET /api/strategies` | 9 个策略 id、label、modes，顺序与 `registry.STRATEGIES` 一致。 |
| `POST /api/pick` | body=`PickRequest`；`tasks.submit(run_pick(...))` 后台执行，立即返回 `{task_id, status:"running"}`；结果由 `GET /api/pick/task/{tid}` 轮询。 |
| `GET /api/pick/task/{tid}` | 任务轮询；未知任务 404「任务不存在或已过期」。 |
| `GET /api/pick-perf/summary` | 分策略 4 种买卖组合均值/胜率/成本后净收益、`overlap`、`dates`、`counts`、`pending`、`combo_labels`（`perf.rs`）。 |
| `GET /api/pick-perf/reconcile` | query `max_age` 默认 5、范围 `0..=365`，非法 422；同步执行 `pick_perf.reconcile_orphans(max_age)`，返回 `{ok, dates, detail, pending}`。 |
| `GET /api/pick-perf/rows` | `strategy_pick_perf` 分页明细（start/end/strategy/signal_date/include_avoid/page/page_size，字段摊平 r_* → ret_*）。 |
| `GET /api/pick-perf/signals` | 当日选股快照（读 `pick_perf_snapshot` + `strategy_pick_perf`，不重跑策略）；query `date`、`strategy` 必填，`buy_timing=auction`、`include_avoid=True`。 |
| `POST /api/pick-perf/run` | query `days=12`、`end=""`、`force=False`、`dates=""`；`days` 夹到 `1..=60`，`dates` 逗号分隔并在非空时忽略 `end/days`；后台任务执行 `pick_perf.run_recent(...)`，立即返回 `{task_id, status:"running"}`。 |
| `GET /api/pick-perf/task/{tid}` | 补算任务轮询。 |
| `POST /api/backtest` | body=`BacktestRequest`；后台任务执行 `backtest.run(...)` + `store.save_backtest_run(...)`，把 `run_id` 写入结果；立即返回 `{task_id, status:"running"}`。 |
| `GET /api/backtest/task/{tid}` | 回测任务轮询。 |
| `GET /api/backtest/runs?limit=20` | 最近回测记录（按 id 倒序）。 |
| `GET /api/stock/{code}/kline?start=&end=` | 公开只读本地日线；旧版管理员令牌可触发缺数补抓（已有实现）。 |

## 实现文件

| 文件 | 对齐源 | 内容 |
|---|---|---|
| `src/modules/strategy/factors.rs` | `app/strategy/factors.py` | `py_round`（银行家舍入）、`py_sum_f64`（Python 3.12+ Neumaier 求和）、`pack_meta`/`py_json_dumps`（`json.dumps` 默认分隔符 + `ensure_ascii=False`）、板块白名单、`limit_pct`（300/301/688/689=20%，其余 10%，ST 不降档）、`seal_time_seconds`、`classify_cycle`、参数 `float/int/bool` 转换。 |
| `src/modules/strategy/execution.rs` | `app/strategy/execution.py` | 成本常量（佣金 0.025%、印花税 0.05%、过户费 0.001%、滑点 0.1%；买入 0.126%、卖出 0.176%）、`is_one_word`、`is_sealed_limit_up`（容差 0.02 元）、`is_gap_through_stop`、`buy_fill_price`、`sell_fill_price`、`net_pnl_pct`。 |
| `src/modules/strategy/negative_list.rs` | `app/strategy/negative_list.py` | `negative_check`：ST/流动性<5000 万/一字独食/连板>=6 透支否决；炸板未回封与高换手警示。 |
| `src/modules/strategy/registry.rs` | `app/strategy/registry.py` | 9 个策略注册表与名称/别名分发（`closing_5pct`、`龙空龙`、`涨停缩量回调`、`趋势共振`、`玄学黄道阴阳五行`、`资金放量共振`、`MA20突破`、`涨停炸板次日低吸` 等），未知策略 `unknown strategy: {name}`。 |
| `src/modules/strategy/strategies/*.rs` | `app/strategy/{stock_skill,closing_5pct,long_kong_long,limit_up_pullback,trend_resonance,xuanxue_wuxing,money_flow,ma_break,zhaban_dip_buy}.py` | 9 个策略逐行对齐；默认参数、模式名、评分、meta_json 键顺序与 NA 语义均保持一致。 |
| `src/modules/strategy/repo.rs` | `app/data/store.py` 相关函数 | `get_klines_many`/`get_kline_series_many`（400 一批）、`stock_name_map`（900 一批）、`ensure_signal_klines`、`ensure_code_klines`、`upsert_pick_perf`、`upsert_pick_perf_snapshots`、`get_pick_perf_snapshots`、`list_pick_perf_by_date`、`pending_pick_perf_dates_before`、`pending_pick_perf_reason_counts`、`save_backtest_run`、`OrderedParams`（保留 params JSON 键顺序）。 |
| `src/modules/strategy/picker.rs` | `app/picker.py` | `AVOID_KEY="回避"`、`row_map`、`parse_meta`、`signals_for_date`（上下文窗口 `(上一交易日, d]`、按 date 过滤、去重截断）、`dedup_signals`、`empty_reason_of`、`build_picks`、`run_pick`。 |
| `src/modules/strategy/backtest.rs` | `app/backtest/engine.py` | 信号生成→回避过滤→补 K 线→T+1 竞价确认/低吸窗口/封死涨停→盘中止损/次日卖出→成交明细与指标；`compute_metrics` 含成本后 `net` 段。 |
| `src/modules/strategy/pick_perf.rs` | `app/pick_perf.py` | T+1 买入/T+2 卖出四组合收益、`trade_calendar` 权威推算 `next_dates`（回退池 + 14 天间隔保护）、快照留痕、复用存量行、停牌 `skipped/suspended`、pending 原因、孤儿 pending 兜底、滚动 `run_recent`、`pick_perf_daily`。 |
| `src/modules/strategy/mod.rs` | `app/routers/strategy.py` | 13 条路由、请求 DTO（Pydantic 默认值/类型校验）、任务提交、权限检查、调度导出。 |
| `src/modules/strategy/perf.rs` | `app/data/store.py` 收益汇总 | `/api/pick-perf/summary` 实现（本轮只把 `py_round` 改为共享 `factors::py_round`，并把 `include_avoid` 改为严格 bool 解析）。 |
| `src/modules/strategy/signals.rs` | `app/routers/strategy.py::pick_perf_signals` + `app/picker.py::build_picks` | `/api/pick-perf/signals` 实现；本轮 oracle 对拍无差异，仅把 `include_avoid` 改为严格 bool 解析。 |

## 关键行为与口径

1. **浮点与舍入**
   - `round()` 全部走 `factors::py_round`（`format!("{x:.d$}").parse::<f64>()`，就近取偶），包括收益、均线、评分、meta_json。
   - Python 3.14 的 `sum()` 对浮点走 Neumaier 补偿求和，已用 `factors::py_sum_f64` 复刻；
     `trend_resonance` / `limit_up_pullback` / `ma_break` / `money_flow` / `zhaban_dip_buy` / `backtest`
     的浮点求和均使用它（否则 MA 在 `.xx5` 边界会差 0.01）。
   - `trend_resonance` 的 `trend_bonus`（`min(15, score)` 返回 int 15）与 `money_flow` 的
     `d_board`（对 int 做 `round(...,1)`）保留 Python 的整型 JSON 输出（否则 `meta_json` 文本不同）。
2. **`pack_meta` / 持久化 JSON**
   - `pack_meta` 保持传入键顺序、丢弃 None，并使用 Python `json.dumps` 默认分隔符 `", "` / `": "`；
   - `backtest_runs.params_json` 用 `OrderedParams` 保留请求中 `params` 原始键顺序，格式与
     `json.dumps({"params": ..., "buy_rule": ..., "hold_days": ...}, ensure_ascii=False, default=str)` 完全一致；
   - `backtest_runs.metrics_json` 与 Python `json.dumps(metrics, ...)` 逐字节一致。
3. **回测指标源实现特性（已保留）**
   - `compute_metrics` 源代码中 `for day, pnls in by_day.items()` 覆盖了外层 `pnls`，
     因此 `avg_pnl`（分母仍为总笔数 n）、`best`、`worst` 实际取**最后一个交易日**的 pnl 列表。
     Rust 实现按源保持该行为（oracle 对拍确认）。
4. **选股收益统计（pick_perf）**
   - 组合为 T+1 买入（open/close）→ T+2 卖出（open/close），`r_oo/r_oc/r_co/r_cc` 为毛收益
     `round((b/a-1)*100, 3)`；`n_*` 为成本后净收益（`net_pnl_pct`）；
   - T+1 封死涨停（用信号日收盘做基准价、`limit_pct`、容差 0.02）→ `untradable=1` 且 `n_*=NULL`；
   - 缺失 K 线保持 `status=pending`、`pending_reason=no_kline`；sell_date 未到 → `awaiting_date`；
     日期推不出 → `calendar_gap`；买卖日均无日线但前后有日线 → `status=skipped`、`pending_reason=suspended`；
   - 已有快照且非 force 时按 `(日期, 策略)` 复用存量行，不重跑策略；
   - `run_date` 返回 `{date, buy_date, sell_date, rows, filled, reused}`；
   - 滚动窗口默认 `ROLLING_DAYS=12`、`TOP_N=60`、`MAX_ROWS=1000`、`MAX_GAP_DAYS=14`。
5. **请求 DTO / 校验**
   - `PickRequest`：`strategy="stock-skill"`、`date` 必填、`buy_timing="auction"`、`params={}`、
     `include_avoid=True`、`top_n=60`；
   - `BacktestRequest`：`strategy="stock-skill"`、`start`/`end` 必填、`params={}`、
     `buy_rule="confirm"`、`hold_days=1`；
   - Pydantic v2 的 bool 宽松输入（true/false/1/0/yes/no/on/off 及 0/1）、int 宽松输入
     （整数/整值浮点/数字字符串/bool）按 Pydantic 实测行为实现；`params=null` 422；
   - `/api/pick-perf/reconcile` `max_age` 非整数 → 422（Query 解析），越界 → 422
     「query: max_age 须在 0~365」；
   - `/api/pick-perf/run` `force` 非法 bool → 422，`days` 非整数 → 422。
6. **任务语义**
   - 使用 `crate::tasks::TaskManager`（`state.tasks.submit`），与 Python `app/tasks.py` 一致：
     立即返回 16 位 hex task_id，状态 `running/done/error`，结果/错误/时间戳
     `started/finished` 经 `GET .../task/{tid}` 轮询；错误文本截断 500 字符；
     `/api/pick` 对非交易日返回错误「交易日 {date} 无数据，请先在『数据』页抓取」。

## 调度 / 集成导出

已在 `src/scheduler.rs::run_daily` 接线（与 Python `scheduler._job` 一致，分别记录失败项）：

1. `pick_perf::run_recent(state, &today, ROLLING_DAYS=12, None, false, None).await` → 成功后
   `db::set_fetch_meta(&state.db, &today, "pick_perf")`，失败 `failed.push("选股收益统计")`；
2. `pick_perf::reconcile_orphans(state, "", 5).await` → 失败 `failed.push("孤儿pending兜底")`。

`pick_perf_daily(state, &today)` 仍保留为合并入口（内部顺序：`run_recent` → 写 meta → `reconcile_orphans`），
返回 `{"run": ..., "reconcile": ...}`。

## HTTP 对拍（2026-12-24）
子代理 oracle 对拍会话记录（同一 DB 副本）：
- `POST /api/pick`：36 组（9 策略 × auction/close × include_avoid true/false）`TOTAL_DIFFS 0`；
- `POST /api/backtest`：`stock-skill`、`zhaban-dip-buy`、`closing-5pct`（自定义 params、hold_days=2）diffs 0；
- `GET /api/pick-perf/signals`：6 组条件 0 差异（默认 / include_avoid=false&buy_timing=close / 未知策略 /
  ma-break 含回避与不含 / 0 信号快照）；
- `POST /api/pick-perf/run` 与 `GET /api/pick-perf/reconcile`：fresh/reuse/awaiting/nokline/force/reconcile 6 场景
  result_diffs=0、row_diffs=0；
- `GET /api/strategies`：与 `registry.STRATEGIES` 一致（9 个）。
- 主代理 HTTP 对拍：`/api/strategies`、`/api/backtest/runs`、`/api/pick-perf/rows`、`/api/pick-perf/summary`、
  `/api/pick-perf/signals`、`/api/stock/600519/kline` 与 Python TestClient 0 差异（携带管理员令牌）。
- 权限修复：`/api/strategies` 需 `pick:run`（对齐 `main.py` 注册 `strategy.router` 时的 router 级依赖）。

## 数据源差异 / 待确认

- **外部日线补抓（Q-002）**：Python 使用 akshare 腾讯历史行情 + fqkline 兜底 + 同花顺 thsdk 第三源；
  Rust 无 akshare，统一复用 `crate::store::ensure_kline_tx`（腾讯 fqkline，空/失败时依次用 Fuyao `prices/historical`、通达信 `rustdx-complete` 备用源兜底，
  `web.ifzq.gtimg.cn/appstock/app/fqkline/get`）。差异：
  - fqkline 只返回 date/open/close/high/low/volume，落库行 `turnover/amount` 为 NULL；
    Python 主源会带 turnover/amount。对需要成交额/换手的策略（zhaban 的 VWAP、trend_resonance 的
    `amount>=min_amount` 候选池等），**本地已有完整数据时两侧结果一致**；缺数且必须联网补抓时，
    可能因列缺失产生数据差异。
  - Rust 现网实测腾讯 fqkline 返回 WAF HTML（`error decoding response body`），补抓失败；
    代码按源语义只记录 warn 日志、不写假数据，缺少 T+1/T+2 的行保持 `pending/no_kline`，
    下轮重试。`ensure_code_klines` 并发 8、`ensure_signal_klines` 按覆盖度判定（末尾覆盖、
    信号日齐全、行数 >= 80%）避免重复抓取。
- **时区**：Rust `created_at/updated_at/backtest_runs.created_at` 统一用北京时间
  `crate::time::now_iso_secs()`；Python 源用 `datetime.now()` 本地时间。当前测试环境本地即 +08:00，
  实测时间格式一致。
- **422 文案（Q-004）**：Rust 返回统一信封 `{code:422,message:"body/query: ...",data:null}`，
  状态码一致，具体文案与 FastAPI/Pydantic 默认英文校验信息不完全逐字一致。
- **`/api/strategies` 权限**：本轮补上了 `pick:run` 检查（此前 Rust 实现缺失，Python 由 router
  级依赖保护）。
- **Python 浮点/JSON 细节**：已复刻 `round()`（银行家舍入）、`sum()`（Neumaier）、
  `json.dumps` 默认分隔符、int/float 在 `meta_json` 中的区别。
- **已有实现未变**：`/api/pick-perf/summary` 的口径（`tradeable=1 AND COALESCE(untradable,0)=0`、
  `counts` 只加 `tradeable=1`）与 `/api/pick-perf/rows` 的字段摊平保持原样；仅把
  `include_avoid` 从宽松解析改为严格 bool 校验（非法值 422）。

## 测试与验证（实际执行）

### 1. 编译检查

```text
$ cargo check
    Checking oneday-rs v1.0.0 (/Users/sunrise/CodeGround/RustRoverProjects/oneday-rs)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 7.44s
```

无 error、无 warning。

### 2. 单元测试

```text
$ cargo test strategy
running 59 tests
test result: ok. 59 passed; 0 failed; 0 ignored; 0 measured; 123 filtered out; finished in 0.00s

$ cargo test
test result: ok. 182 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.15s
```

覆盖：
- `factors`：周期分类边界、板块/涨跌停档位、封板时间、`up_count`、`pack_meta` 分隔符与 NA 省略、参数转换；
- `execution`：一字板/封板/买入卖出成交价/跳空止损/净收益常量；
- `negative_list`：ST、流动性、一字独食、连板透支、炸板警示；
- `registry`：9 个策略 id/label/modes 与分发；
- 9 个策略：`stock-skill` 形态选择、`closing-5pct` 板块白名单、`limit-up-pullback` mode 组合、
  `trend-resonance` SMA/EMA/回踩/缩量回调、`xuanxue-wuxing` 月相/节气/水逆/分类、
  `money-flow` 板数与行业聚簇、`ma-break` 缩量小阳/突破、`zhaban-dip-buy` 百分比格式/前日板数、
  `long-kong-long` 辅助函数；
- `picker`：去重排序、负 `top_n` 切片、空仓原因、meta 解析；
- `backtest`：空指标、收益/回撤/净收益指标、窗口计算；
- `pick_perf`：收益计算、停牌识别、快照留痕、行构建；
- `signals`：回避/退潮空仓原因、meta 容错；
- `repo`：K 线覆盖度三条件、OrderedParams 顺序与 params_json 格式；
- `mod`：Pick/BacktestRequest 默认值与 Pydantic 宽松/严格校验、查询 bool 校验。

### 3. 代码格式

```text
$ rustfmt --edition 2021 src/modules/strategy/*.rs --check && echo "rustfmt top-level check ok"
rustfmt top-level check ok
$ find src/modules/strategy -name '*.rs' | sort | xargs rustfmt --edition 2021 --check && echo "rustfmt all check ok"
rustfmt all check ok
```

### 4. Oracle 对拍（同一 SQLite DB 副本）

对拍库：`/private/var/folders/sv/5h619qgn09x5859xkxt0398r0000gn/T/opencode/oracle/work.db`
（由 `oneday-smoke/stock.db` 复制；为避免外部抓取影响确定性，对最后日期缺失的代码补了平盘日线；
Python 与 Rust 读取同一副本，Python 侧不写库）。对拍脚本放在临时目录
`/private/var/folders/sv/5h619qgn09x5859xkxt0398r0000gn/T/opencode/oracle/`（未提交仓库）。
浮点比较容忍 1e-6，其余字段（含 `meta_json`、`metrics_json`）逐字段比较。

#### (a) `/api/strategies` vs `registry.STRATEGIES`

```text
$ FFS_ORACLE_ACTION=registry ... python py_oracle.py   （生成 py_registry.json）
$ FFS_ORACLE_ACTION=registry ... cargo test --lib oracle_dump -- --ignored（生成 rust_registry.json）
$ python3 -c 'compare py_registry.json rust_registry.json'
equal: True keys: 9
```

#### (b) 9 个策略信号（score/mode/name/price/meta_json 全字段）

```text
$ python3 .../oracle/run_matrix.py strategies 20261008 20261014
[strategy] items=142 diffs=0     # stock-skill
[strategy] items=200 diffs=0     # closing-5pct
[strategy] items=6 diffs=0       # long-kong-long
[strategy] items=150 diffs=0     # limit-up-pullback
[strategy] items=150 diffs=0     # trend-resonance
[strategy] items=150 diffs=0     # xuanxue-wuxing
[strategy] items=25 diffs=0      # money-flow
[strategy] items=100 diffs=0     # ma-break
[strategy] items=111 diffs=0     # zhaban-dip-buy
TOTAL_DIFFS 0

$ python3 .../oracle/run_matrix.py strategies 20261215 20261218
TOTAL_DIFFS 0

$ python3 .../oracle/run_matrix.py strategies 20261124 20261130
TOTAL_DIFFS 0
```

另外修复过程中发现的 2 类差异均已修掉：
- `trend-resonance`：Python `sum()` 的 Neumaier 求和导致 MA 在 `.xx5` 边界差 0.01（`20.95` vs `20.96`）；
- `trend-resonance` `trend_bonus` / `money-flow` `d_board`：Python int 与 Rust float 的 `meta_json` 文本差（`15` vs `15.0`）。

#### (c) `/api/pick`（`picker.run_pick`）

```text
$ python3 .../oracle/run_matrix.py pick 20261008
[pick] items=- diffs=0   × 36 组（9 策略 × buy_timing=auction/close × include_avoid=true/false）
TOTAL_DIFFS 0
```

HTTP 端到端（服务连 `http.db`，管理员旧版令牌 `sha256("ffs::admin::admin@admin.com::admin123")`）：

```text
$ curl -s -w '\nHTTP %{http_code}\n' http://127.0.0.1:18090/api/strategies
{"code":401,"data":null,"message":"需要登录"}
HTTP 401

$ curl -s -X POST -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
    -d '{"date":"20261008","strategy":"stock-skill"}' http://127.0.0.1:18090/api/pick
{"code":0,"data":{"status":"running","task_id":"1fb3cc4064206d95"},"message":"ok"}

$ GET /api/pick/task/1fb3cc4064206d95
{"code":0,"data":{"error":null,"finished":...,"result":{...38 picks...},"started":...,"status":"done"},"message":"ok"}
对比 Python run_pick：pick_result_diffs 0 picks 38

$ POST /api/pick {"date":"20990101"} → 轮询
{"code":0,"data":{"error":"交易日 20990101 无数据，请先在『数据』页抓取","finished":...,"result":null,"started":...,"status":"error"},"message":"ok"}
```

任务结果与 Python `picker.run_pick("stock-skill","20261008","auction",{},True,60)` 全字段 0 差异。

#### (d) 回测（`backtest.run` + `POST /api/backtest`）

```text
$ python3 .../oracle/run_matrix.py backtest stock-skill 20261008 20261014
[backtest] items=- diffs=0
diffs 0

$ python3 .../oracle/run_matrix.py backtest zhaban-dip-buy 20261008 20261014
[backtest] items=- diffs=0
diffs 0

$ python3 .../oracle/run_matrix.py backtest closing-5pct 20261008 20261014 \
    '{"high_open_pct":1.5,"low_open_floor":-2.0}' confirm 2
[backtest] items=- diffs=0
diffs 0
```

HTTP `POST /api/backtest`（body `{"strategy":"stock-skill","start":"20261008","end":"20261014","params":{"low_open_floor":-2.0,"high_open_pct":1.5},"buy_rule":"confirm","hold_days":1}`）：

```text
status=done after 2s
{"code":0,"data":{"error":null,"finished":...,"result":{...,"run_id":19,...},"started":...,"status":"done"},"message":"ok"}

对比 Python：
run_id 19
backtest_result_diffs 0
params_json_py {"params": {"low_open_floor": -2.0, "high_open_pct": 1.5}, "buy_rule": "confirm", "hold_days": 1}
params_json_db {"params": {"low_open_floor": -2.0, "high_open_pct": 1.5}, "buy_rule": "confirm", "hold_days": 1}
params_eq True
metrics_eq True
created_at 2026-12-24T17:19:42
```

回测结果（除 `run_id`）、`backtest_runs.params_json`、`backtest_runs.metrics_json` 均 0 差异。

#### (e) `/api/pick-perf/run`、`/api/pick-perf/reconcile` 与落库行

```text
$ python3 .../oracle/pick_perf_oracle.py all   （Python 与 Rust 各自对 work.db 的独立克隆运行）
[fresh20261215] result_diffs=0 row_diffs=0 perf_rows=153 snaps=9
[reuse20261009] result_diffs=0 row_diffs=0 perf_rows=198 snaps=9
[awaiting20261223] result_diffs=0 row_diffs=0 perf_rows=145 snaps=9   # work2 补齐未来日线后
[nokline20261222] result_diffs=0 row_diffs=0 perf_rows=126 snaps=9    # work3 删除 20261224 日线后
[reconcile20261009] result_diffs=0 row_diffs=0 perf_rows=198 snaps=9
[force20261009] result_diffs=0 row_diffs=0 perf_rows=199 snaps=9
TOTAL_DIFFS 0
```

- 比较字段：任务结果 JSON + `strategy_pick_perf` 表（按 signal_date/strategy/code，
  排除 `created_at/updated_at` 时间戳外全字段，含 `meta_json/r_*/n_*/untradable/pending_reason/status`）
  + `pick_perf_snapshot` 表全字段。
- `awaiting20261223` 在未补未来日线的 `work.db` 上出现差异，原因是双方都触发了外部日线补抓
  （Python 主源能取到当日，Rust fqkline 被 WAF 拒绝）；这是外部数据源差异（Q-002），
  在补齐日线的确定性副本上结果为 0 差异。
- HTTP `/api/pick-perf/run?dates=20261223`：

```text
{"code":0,"data":{"status":"running","task_id":"ff4fdaf07f529449"},"message":"ok"}
status=done after 27s
{"code":0,"data":{"error":null,"finished":...,"result":{"days":1,"detail":[{"buy_date":"20261224","date":"20261223","filled":145,"reused":false,"rows":145,"sell_date":"20261225"}],"filled":145,"from":"20261223","ok":true,"rows":145,"signals_ran":1,"to":"20261223"},"started":...,"status":"done"},"message":"ok"}
pick_perf_run_endpoint_diffs 0
```

- HTTP `/api/pick-perf/reconcile` 校验：

```text
$ GET /api/pick-perf/reconcile（未登录）
{"code":401,"data":null,"message":"需要登录"}  HTTP 401
$ GET /api/pick-perf/reconcile?max_age=366
{"code":422,"data":null,"message":"query: max_age 须在 0~365"}  HTTP 422
$ GET /api/pick-perf/reconcile?max_age=-1
{"code":422,"data":null,"message":"query: max_age 须在 0~365"}  HTTP 422
$ GET /api/pick-perf/reconcile?max_age=abc
{"code":422,"data":null,"message":"query: Failed to deserialize query string: max_age: invalid digit found in string"}  HTTP 422
$ GET /api/pick-perf/reconcile?max_age=5
{"code":0,"data":{"dates":["20261009","20261102","20261111","20261112","20261127"],"detail":[...],"ok":true,"pending":{"awaiting_date":262,"done":6545,"no_kline":10,"suspended":9}},"message":"ok"}  HTTP 200
```

#### (f) `/api/pick-perf/signals` vs Python `pick_perf_signals`

```text
$ python3 ...（Python 直接调用 app.routers.strategy.pick_perf_signals）
$ curl .../api/pick-perf/signals?...
default diffs 0          # date=20261008&strategy=stock-skill
close_noavoid diffs 0   # +include_avoid=false&buy_timing=close
none diffs 0            # strategy=nope → source=none, ran_strategies=9 个
avoid diffs 0           # date=20261008&strategy=ma-break（18 条，含回避）
noavoid diffs 0         # date=20261008&strategy=ma-break&include_avoid=false（8 条）
```

此外验证：`include_avoid=bad` 在 `/api/pick-perf/signals`、`/api/pick-perf/summary`、
`/api/pick-perf/rows` 均返回 422；合法请求 `signals` 仍与 Python 0 差异。


## 2026-12-28 最新 Python `bd971dc0` 对齐
- 回测跨除权日 `exit_raw`：T+2 优先 `k2.raw_open`，否则用 `k1.factor/k2.factor` 换算，最后回退 `entry_raw`；`prev_close/gap` 仅用 T 日 hfq close；`sealed_base` 仅 `raw_close or s.price`。
- `trend_resonance` 第三候选源过滤非 A 股/BJ；`execution.rs` 参考价 fallback 对齐真值语义。
