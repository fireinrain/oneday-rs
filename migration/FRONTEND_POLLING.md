# 前端轮询与市场时钟设计

> 记录时间：2026-12-29（提交 `9fa92f3`）
> 适用代码：`web/vite-app/src/composables/useMarketClock.ts`、`usePoll.ts`、`App.vue`、各行情页面与 `alerts/localAlerts.ts`

## 背景

此前各页面各自根据接口返回的 `market_status` 或固定 `setInterval` 决定轮询，导致：

- A 股收盘后，自选/可转债/涨停页面的 5 秒报价、复盘指数 60 秒、资金分时 60 秒等仍在空转；
- 自选、复盘、资金、盘面动态对「当前市场阶段」各自维护状态，口径不一致；
- 页面隐藏后仍有部分请求或本地定时器在运行。

统一目标：**A 股实时类轮询在收盘后停止、午休降频、页面隐藏暂停；跨市场/日级低频/后台任务轮询保持独立。**

## 一、全站唯一市场时钟 `useMarketClock`

`web/vite-app/src/composables/useMarketClock.ts` 维护全站共享单例状态：

| 字段 | 类型 | 说明 |
|---|---|---|
| `phase` | `'open' \| 'lunch' \| 'closed'` | 当前 A 股市场阶段（北京时间） |
| `isTradingDay` | `boolean \| null` | `/api/trading-day` 返回的交易日状态；未获取为 `null` |
| `todayKey` | `string` | 北京时间 `YYYYMMDD`，用于跨日检测 |
| `refresh()` | `(force?: boolean) => Promise<void>` | 手动/定时刷新交易日状态 |

### 阶段规则（Asia/Shanghai）

- 非交易日或 `isTradingDay !== true`：**`closed`**
- 交易日 `09:15–11:30` 或 `13:00–15:00`：**`open`**
- 交易日 `11:30–13:00`：**`lunch`**
- 其余时段：**`closed`**

边界沿用原前端展示逻辑（含集合竞价 09:15 开始），与 `App.vue` 顶部「交易/午休/休市」标签一致。
集合竞价页 `Auction.vue` 仍保留独立的 `09:25–09:31` 可见时才轮询的窗口。

### 生命周期与刷新策略

- **启动/停止**：`App.vue` 监听登录态；登录后 `startMarketClock()`，退出登录或卸载时 `stopMarketClock()`。
- **本地 tick**：启动期间每 1 秒根据北京时间重算 phase；只做本地计算，不发请求。
- **交易日刷新**：不再每 5 分钟固定轮询 `/api/trading-day`；改为以下时机刷新（60 秒节流、单飞防并发、失败保留旧状态）：
  - 启动市场时钟时立即刷新一次；
  - 页面从隐藏恢复可见、窗口聚焦、网络恢复在线时；
  - 北京时间跨日时；
  - 失败后按 60 秒节流自动重试（隐藏/登出停止重试，成功即清除）；避免首次 `/api/trading-day` 瞬时失败后长期停在休市状态。
- 下次可见/聚焦/跨日也会立即补一次刷新（同样 60 秒节流）。
- **隐藏暂停**：`document.hidden` 时暂停 1 秒 tick；恢复可见后重启 tick 并补一次阶段计算/刷新。
- **登出重置**：`phase = 'closed'`、`isTradingDay = null`、清空定时器与事件监听，并终止在途刷新回调（generation 防串写）。

## 二、轮询工具 `usePoll` / `useMarketPoll`

文件：`web/vite-app/src/composables/usePoll.ts`

### `usePoll(fn, options)`

通用轮询，不知道市场状态：

- `interval` 支持 `number | null | (() => number | null)`；返回 `null` 表示暂停定时器；
- `mode: 'timeout' | 'interval'`（动态间隔必须用 `timeout`）；
- `immediate` 默认 `true`（首屏立刻拉一次）；`false` 则只排定时器；
- `inFlight` 防重入、请求慢时不叠加；
- 页面隐藏时清定时器/跳过 tick；恢复可见且当前间隔非空时立即 kick 一次；
- `stopOnError` 可选：失败是否停止轮询（默认 false，继续重试）；
- 组件卸载停止定时器/监听并丢弃回调结果。

### `useMarketPoll(fn, { open, lunch, closed, immediate?, stopOnError? })`

市场阶段感知轮询（统一使用 `timeout` 递归排期）：

- 按 `useMarketClock.phase` 选择 `open` / `lunch` / `closed` 间隔；
- `closed: null` 时：**首屏仍立即拉一次展示最后数据**（除非 `immediate: false`），之后不再轮询；
- 进入 `open` / `lunch` 时自动重排定时器并立即补拉一次（`lunch` 降频）；
- 页面隐藏暂停；恢复可见且当前阶段间隔非空时补拉一次；
- 新页面新增轮询时必须先判断：**A 股实时/盘中数据 → 用 `useMarketPoll`；任务/弹窗/跨市场/日级低频 → `usePoll` 或独立任务轮询。**

## 三、各页面轮询策略清单

### 1. 市场感知轮询（收盘停止，午休降频）

| 页面 | 接口 | open | lunch | closed | 说明 |
|---|---|---:|---:|---:|---|
| Review（复盘） | `/api/indices/minute` | 10s | 30s | 停止 | 指数分时；首屏仍拉一次 |
| FundFlow（资金） | `/api/ff/realtime-flow` | 10s | 30s | 停止 | 分时资金流；首屏仍拉一次 |
| FundFlow（资金） | `/api/ff/market-amount-top` | 60s | 300s | 停止 | 成交额榜；`loadAll` 首屏先拉 |
| FundFlow（资金） | `/api/ff/cyb-weight-top` | 300s | 900s | 停止 | 创业板权重；`loadAll` 首屏先拉 |
| Watchlist（自选） | `/api/watchlist/quote` | 5s | 30s | 停止 | 自选实时报价 |
| CbVolume（可转债） | `/api/watchlist/quote` | 5s | 30s | 停止 | 可转债观察池报价 |
| ZengZhangTing（涨停） | `/api/watchlist/quote` | 5s | 30s | 停止 | 涨停观察池报价 |
| Live（盘面动态） | `/api/live/changes` | 5s | 30s | 停止 | 盘口异动 |
| Live（盘面动态） | `/api/live/telegraph` | 15s | 60s | 停止 | 实时电报 |
| Live（盘面动态） | `/api/live/yesterday-zt` | 300s | 300s | 300s | 昨涨停为日级数据，低频保留 |
| Alerts（预警引擎） | `/api/watchlist/quote`（仅触发预警时） | 5s | 只更新状态，不发请求 | 只更新状态，不发请求 | 本地 `setInterval` 由 phase 驱动；`force=true` 手动扫描不受限 |

说明：

- 页面展示用的 `market_status` 统一由 `phase`（或原有接口字段仅作兼容展示）决定；`Watchlist.vue` 已直接用共享 `phase`，`Live.vue` 状态标签同样绑定 `phase`。
- `localAlerts` 原 5 秒本地定时器在 `lunch`/`closed` 停止；非交易时段不会调用 `/api/watchlist/quote`。
- `CbVolume` / `ZengZhangTing` 的观察池接口 `loadPool` 属于低频日级数据，统一改为 300 秒普通轮询（不依赖 market phase），成功后补拉一次报价。

### 2. 保留的独立/低频轮询（不受 A 股收盘影响）

| 页面/模块 | 接口/任务 | 间隔 | 原因 |
|---|---|---:|---|
| FundFlow | `/api/sentiment/index` | 600s | 日序列，低频 |
| HotRank（全网热门，用户明确豁免） | `/api/hot-rank/snapshots`、`/evolution`、必要时 `/live` | 300s | 监控全网热门，保留 |
| CbVolume | `/api/cb-volume/pool` | 300s | 日级观察池（后端已有较短缓存） |
| ZengZhangTing | `/api/zengzt/pool` | 300s | 日级涨停观察池 |
| UsMarket | `/api/us-market/snapshot` | 15s | 美股跨市场 24h |
| CryptoMarket | `/api/crypto/snapshot` | 15s | 加密市场 24h |
| Auction（集合竞价页） | `/api/auction/snapshot` | 10s | 仅在交易日北京时间 09:25–09:31 且页面可见时运行 |
| App | 本地时钟 `clockTimer` | 1s | 纯本地时间展示，不发请求 |
| 任务/弹窗轮询（见下） | 任务状态接口 | 各自独立 | 后台任务生命周期与收盘无关，不受 market phase 影响 |

任务/弹窗轮询保持原样，不接入市场时钟：

- `DataManage.vue`：备份、抓取任务、日更回填、K 线回补、北交所清理任务轮询；
- `NationalTm.vue`：同步/修复任务轮询；
- `useTaskPoll.ts`：`/api/game/task/*`、`/api/track/task/*`、`/api/backtest/task/*`、`/api/pick/task/*`、`/api/pick-perf/task/*`；
- `AuctionValidationModal.vue`：历史验证后台任务就绪/过期状态轮询。

## 四、行为不变量与验收

1. **首屏不空白**：即使处于 `closed`，`useMarketPoll` 默认仍立即拉一次，展示最后已知数据；之后收盘不再轮询。
2. **开盘自动恢复**：进入 `open` 或 `lunch` 时 `useMarketPoll` 立即补拉并重排定时器；跨日由市场时钟刷新交易日。
3. **隐藏不浪费**：`document.hidden` 时所有 `usePoll` / `useMarketPoll` 定时器暂停；恢复可见时才补拉。
4. **单飞防叠加**：接口慢时 `inFlight` 阻止同一组件并发重复请求。
5. **不改任务轮询**：后台任务/弹窗轮询独立于市场时钟。
6. **API 契约不变**：后端接口、返回字段、状态码未修改；仅调整前端请求时机与频率。

验证：

- `cd web/vite-app && npm run build`（`vue-tsc -b && vite build`）通过；
- `cargo fmt --check && cargo check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked` 通过（`build.rs` 嵌入新 `dist` 正常，281 passed）；
- 残留 `usePoll` 仅保留低频/跨市场/任务类；`setInterval` 仅剩本地时钟、轮询器自身、预警引擎（phase 驱动）、任务轮询、Auction 窗口定时器。
