import axios from 'axios'

export const http = axios.create({ baseURL: '/', timeout: 300000 })

// 管理员令牌：随请求附带（游客无令牌）
http.interceptors.request.use((cfg) => {
  const token = localStorage.getItem('ffs-token')
  if (token) cfg.headers.Authorization = `Bearer ${token}`
  return cfg
})

// 统一解包响应信封 { code, message, data } → data
http.interceptors.response.use(
  (res) => {
    if (res.data && typeof res.data === 'object' && 'code' in res.data) {
      res.data = res.data.data
    }
    return res
  },
  (err) => {
    const detail = err?.response?.data?.message || err?.response?.data?.detail || err.message
    const error = new Error(detail || '网络请求失败') as Error & { response?: unknown }
    error.response = err?.response
    return Promise.reject(error)
  }
)

export interface Pagination {
  page: number
  page_size: number
  total: number
  pages: number
}

export interface EmotionPoint {
  date: string
  zt: number
  zb: number
  dt: number
  seal_rate: number
  break_rate: number
  max_height: number
  promotion: number | null
  amount: number | null
  amount_chg: number | null
}

export interface Overview {
  date: string
  zt_count: number
  zb_count: number
  dt_count: number
  max_height: number
  seal_rate: number
  break_rate: number
  promotion_rate: number | null
  amount: number | null
  amount_chg: number | null
  tiers: { height: string; count: number }[]
  industries: { name: string; count: number }[]
  limit_up: any[]
  break_pool: any[]
  limit_down: any[]
}

export interface Signal {
  date: string
  code: string
  name: string
  strategy: string
  mode: string
  price: number
  score: number
  meta_json: string
}

export interface Trade {
  date: string
  t1: string
  t2: string | null
  code: string
  name: string
  mode: string
  score: number
  gap: number | null
  entry: number
  exit: number
  /** 真实成交价（不复权）；收益 pnl 仍按复权价计算 */
  entry_raw?: number
  exit_raw?: number
  exit_reason: string
  pnl: number
  d1_high_pct: number
  d1_low_pct: number
}

export interface BacktestResult {
  run_id?: number
  strategy: string
  date_from: string
  date_to: string
  signal_count: number
  trade_count: number
  metrics: {
    n: number
    win_n: number
    loss_n: number
    win_rate: number
    avg_pnl: number
    total_pnl: number
    profit_factor: number
    max_drawdown: number
    final_equity: number
    avg_win: number
    avg_loss: number
    best: number
    worst: number
    cum_curve: { x: string; y: number }[]
  }
  trades: Trade[]
  skipped: any[]
}

export interface Pick {
  strategy: string
  strategy_label: string
  code: string
  name: string
  mode: string
  score: number
  industry: string | null
  consecutive: number | null
  break_count: number | null
  turnover: number | null
  amount: number | null
  seal_amt: number | null
  first_seal: string | null
  pct: number | null
  close: number | null
  ref_price: number | null
  ref_label: string
  next_date: string | null
  next_open: number | null
  gap: number | null
  tradeable: boolean
  confirm: string | null
}

export interface PickResult {
  date: string
  buy_timing: string
  cycle: string
  env: {
    date: string
    zt_count: number
    dt_count: number
    zb_count: number
    seal_rate: number
    max_height: number
    promotion_rate: number | null
    amount: number | null
    amount_chg: number | null
  }
  strategy: string
  count: number
  empty_reason: string
  picks: Pick[]
}

export interface PickSubmitResult {
  task_id: string
  status: 'running'
}

// ---- 问财选股（pywencai-fix）----
export type WencaiQueryType = 'stock' | 'zhishu' | 'fund'

export interface WencaiColumn {
  key: string
  title?: string
  unit?: string
  type?: string
  label?: string
}

export interface WencaiQueryRequest {
  question: string
  query_type?: WencaiQueryType
  page?: number
  per_page?: number
  sort_key?: string
  sort_order?: 'asc' | 'desc'
  refresh?: boolean
}

export interface WencaiQueryResult {
  question: string
  query_type: WencaiQueryType
  columns: WencaiColumn[]
  rows: Record<string, unknown>[]
  row_count: number
  page: number
  per_page: number
  page_count: number
  pages_fetched: number
  sort_key?: string
  sort_order?: string
  cached: boolean
  fetched_at: string
}

// ---- 问财收藏 / 策略订阅 ----
export interface WencaiFavorite {
  id: number
  question: string
  query_type: WencaiQueryType | string
  note?: string
  created_at: string
}

export interface WencaiSubscription {
  id: number
  name: string
  question: string
  query_type: WencaiQueryType | string
  enabled: boolean
  last_run_date?: string
  last_status?: string
  last_message?: string
  last_row_count: number
  created_at: string
  updated_at: string
}

export interface WencaiSubscriptionSaveResult {
  item: WencaiSubscription
  warning?: string
}

export interface WencaiRunStats {
  priced_count: number
  avg_return?: number
  win_rate?: number
  best_return?: number
  worst_return?: number
  latest_date?: string
}

export interface WencaiSubscriptionRun {
  id: number
  subscription_id: number
  trade_date: string
  question: string
  query_type: string
  status: 'success' | 'empty' | 'too_large' | 'failed' | string
  row_count: number
  picked_count: number
  attempts: number
  message?: string
  started_at?: string
  finished_at?: string
  stats: WencaiRunStats
}

export interface WencaiSubscriptionPick {
  code: string
  name: string
  pick_price?: number
  change_pct?: number
  latest_price?: number
  latest_date?: string
  return_pct?: number
}

export interface WencaiSubscriptionStats {
  runs: number
  pick_count: number
  priced_count: number
  avg_return?: number
  win_rate?: number
  best_return?: number
  worst_return?: number
}

export interface WencaiSubscriptionDetail {
  subscription: WencaiSubscription
  runs: WencaiSubscriptionRun[]
  stats: WencaiSubscriptionStats
}

export interface WencaiRunDetail {
  run: WencaiSubscriptionRun
  picks: WencaiSubscriptionPick[]
}

// 策略选股次日收益统计（T+1 口径：信号日 T → T+1 买 → T+2 卖，毛收益）
export type PerfCombo = 'r_oo' | 'r_oc' | 'r_co' | 'r_cc'

export const PERF_COMBO_LABELS: Record<PerfCombo, string> = {
  r_oo: '竞价买→竞价卖',
  r_oc: '竞价买→尾盘卖',
  r_co: '尾盘买→竞价卖',
  r_cc: '尾盘买→尾盘卖',
}

export interface PerfComboStat {
  n: number
  avg: number | null
  win_rate: number | null
  best: number | null
  worst: number | null
  /** 扣除佣金/印花税/过户费/滑点后的净收益（成交模型 A4）。
   * 净值为 null 表示存量行还没回填（该列是后加的），不代表净收益为 0。 */
  net?: number | null
}

export interface PerfStrategySummary {
  strategy: string
  total_rows: number
  /** 独立 (信号日, 票) 数。多策略会选中同一批票，只看 total_rows 会把
   *  重叠信号当成多份独立证据（实测 closing-5pct ∩ xuanxue-wuxing 重叠 73%）。 */
  unique_pairs?: number
  /** 覆盖的交易日数。 */
  days?: number
  /** 独立样本是否够统计（后端阈值 30 对）。false 时该行收益不可信。 */
  sample_ok?: boolean
  r_oo: PerfComboStat
  r_oc: PerfComboStat
  r_co: PerfComboStat
  r_cc: PerfComboStat
  combo_labels?: Record<string, string>
}

export interface PerfOverlapPair {
  s1: string
  s2: string
  /** 两个策略都选中的 (日期,票) 数 */
  both: number
  n1: number
  n2: number
  /** 重叠占 s1 的百分比 */
  pct: number
}

export interface PerfPendingBreakdown {
  done: number
  awaiting_date: number
  no_kline: number
  suspended: number
}

export interface PerfSummary {
  start: string
  end: string
  include_avoid: boolean
  strategies: PerfStrategySummary[]
  dates: string[]
  /** 区间级计数（不受明细分页影响，页头展示用） */
  counts: { rows: number; done: number; pending: number }
  /** 策略两两重叠。必须展示：重叠高时各策略样本不是独立证据
   *  （实测 closing-5pct ∩ xuanxue-wuxing 重叠 73%）。 */
  overlap: PerfOverlapPair[]
  /** 全库 pending 原因构成（不受当前区间过滤影响） */
  pending: PerfPendingBreakdown
}

export interface PerfRow {
  signal_date: string
  strategy: string
  code: string
  name: string
  mode: string
  score: number | null
  tradeable: number
  cycle: string | null
  buy_date: string | null
  sell_date: string | null
  open_1: number | null
  close_1: number | null
  open_2: number | null
  close_2: number | null
  r_oo: number | null
  r_oc: number | null
  r_co: number | null
  r_cc: number | null
  ret_auction_auction: number | null
  ret_auction_close: number | null
  ret_close_auction: number | null
  ret_close_close: number | null
  status: 'pending' | 'done'
}

export interface PerfRowsResult {
  items: PerfRow[]
  pagination: Pagination
}

export interface PerfRunResult {
  ok: boolean
  from: string
  to: string
  days: number
  rows: number
  filled: number
  signals_ran: number
  detail: { date: string; rows?: number; filled?: number; reused?: boolean; skipped?: string }[]
}


export interface TaskStatus {
  status: 'queued' | 'running' | 'done' | 'error'
  error?: string | null
}

export interface TaskResult<T> extends TaskStatus {
  result?: T | null
}

/** 涨停跟踪刷新结果。`catch_up` 是补入池的体检输出：
 *  `missing` 非空说明此前有交易日的涨停数据没被纳入跟踪（容器错过 15:25 等）。 */
export interface TrackCatchUp {
  scanned: number
  /** 补回：原本没入池、这次真入到了票的交易日 = 部署漏跑被修复。
   *  只回前 20 个 + 总数（宽区间扫描会有几百个） */
  filled: string[]
  filled_total: number
  added: number
  /** 补不出：当天有涨停数据但无合格标的（老数据缺 price/amount，或全被
   *  ST/退市/成交额/连板过滤光），重试多少次都是 0。与 filled **互斥** */
  empty: string[]
  empty_total: number
  /** 缺口总数 = filled_total + empty_total */
  missing?: string[]
  missing_total?: number
}
export interface TrackRefreshResult {
  updated?: number
  ready?: number
  catch_up?: TrackCatchUp
}
/** `/api/track/task/{id}` 两种来源的结果并集：
 *  refresh 返回 {updated, ready, catch_up}，catch-up 返回裸 {scanned, missing, added}。 */
export type TrackTaskResult = TrackRefreshResult & Partial<TrackCatchUp>

export interface PickTaskResult {
  status: 'queued' | 'running' | 'done' | 'error'
  result?: PickResult | null
  error?: string | null
  started?: number
  finished?: number | null
}

export interface GameTrainStats {
  style?: string
  total?: number
  correct?: number
  hit_rate?: number
  max_streak?: number
  last_streak?: number
  /** 模拟交易 */
  ret_pct?: number
  total_pnl?: number
  final_assets?: number
  max_drawdown?: number
  trade_count?: number
  win_trades?: number
  win_rate?: number
  bench_ret_pct?: number | null
  bench_pnl?: number | null
  excess_pct?: number | null
}

export interface GameSession {
  id: number
  mode: string
  style: string
  blind: number
  warm_start: number
  code: string
  name: string
  capital: number
  days: number
  day_index: number
  position: number
  cash: number
  cost_basis: number
  status: string
  start_date: string | null
  end_date: string | null
  final_assets: number | null
  final_ret_pct: number | null
  metrics_json: string | null
  created_at: string
  finished_at: string | null
}

export interface GameBar {
  day: number
  date: string
  open: number
  high: number
  low: number
  close: number
  volume: number
  amount: number | null
}

export interface GameStep {
  id: number
  day: number
  date: string
  close: number
  action: string
  position: number
  cash: number
  assets: number
  realized: number
  predict: string | null
  hit: number | null
}

export interface GameTrade {
  id: number
  buy_date: string
  sell_date: string
  buy_price: number
  sell_price: number
  shares: number
  pnl: number
  pnl_pct: number
}

export interface GameState {
  session: GameSession
  bars: GameBar[]
  bar_count: number
  visible: number
  steps: GameStep[]
  trades: GameTrade[]
  stats: GameTrainStats
  status: string
  current_close: number | null
  blind: boolean
  shown_code: string
  shown_name: string
}

export interface GameHistoryItem {
  id: number
  mode: string
  style: string
  blind: boolean
  code: string
  name: string
  days: number
  status: string
  start_date: string | null
  end_date: string | null
  final_assets: number | null
  final_ret_pct: number | null
  created_at: string
  metrics: GameTrainStats
}

export interface GameHistoryPage {
  items: GameHistoryItem[]
  pagination: Pagination
}

export interface PaginatedResponse<T> {
  items: T[]
  pagination: Pagination
}

export interface FetchJobState {
  job_id: string
  start: string
  end: string
  requested: number
  done: number
  fetched: number
  cached: number
  failed_count: number
  failed: { date?: string; code?: string; error: string }[]
  current: string
  finished: boolean
  cancelled: boolean
}

export interface BackupJobState {
  task_id: string
  status: 'running' | 'done' | 'failed'
  progress: number  // 0-100
  finished: boolean
  cancelled: boolean
  error?: string
  zip_size?: number
  raw_size?: number  // 压缩前体积（SQLite 快照 / 逻辑导出文件合计），用于展示压缩效果
  stamp?: string
  dialect?: string  // 备份时的数据库方言：sqlite / mysql / postgresql
  backup_type?: 'snapshot' | 'logical'  // SQLite 文件快照 / MySQL·PostgreSQL 逻辑导出
}

export interface BjPurgeJobState {
  task_id: string
  status: 'running' | 'done' | 'failed'
  finished: boolean
  dry_run: boolean
  deleted?: number
  tables?: Record<string, number>
  rebuilt_call_auction_days?: number
  rebuilt_kline_year?: boolean
  cache_cleared?: number
  error?: string | null
  created?: string
}

/** 下载进度。total 为 0 表示服务端/代理未给出 Content-Length（分块传输）。 */
export interface BackupDownloadProgress {
  loaded: number
  total: number
}

export interface FFRow {
  code: string
  name: string
  pct: number | null
  main_ratio: number | null
  net_sum: number | null
  super_net?: number | null
  big_net?: number | null
  days?: number
}

export interface FFBoard {
  date: string
  biz: string
  win: number
  rows: FFRow[]
}

export interface FFRT {
  time: string
  main: number | null
  small: number | null
  mid: number | null
  large: number | null
  super: number | null
}

export interface FFRealtime {
  date: string | null
  market_status: 'open' | 'lunch' | 'closed'
  rows: FFRT[]
}

export interface MarketSentimentPoint {
  date: string
  j: number
}

export interface MarketSentimentResp {
  points: MarketSentimentPoint[]
  as_of: string
  source?: string
  cached?: boolean
  stale?: boolean
  error?: string
}

export interface CcybWeightRow {
  rank: number
  code: string
  name: string
  industry: string
  weight: number | null
  weight_str: string
  asof: string
  price: number | null
  pct: number | null
  amount: number | null
  amount_yi: number | null
  total_mv: number | null
  float_mv: number | null
}

export interface CcybWeightResp {
  rows: CcybWeightRow[]
  asof: string
  source: string
  market_status?: string
  cached?: boolean
  error?: string
}

export interface MarketAmountRow {
  rank: number
  code: string
  name: string
  price: number | null
  pct: number | null
  amount: number | null
  amount_yi: number | null
  total_mv: number | null
  industry: string
  rank_delta: number | null
  is_new: boolean
  rank_chg_label?: string
}

export interface MarketAmountResp {
  rows: MarketAmountRow[]
  top_ratio: number | null
  total_amount_yi: number | null
  date?: string
  prev_date?: string | null
  /** eastmoney / sina / snapshot：三个源时效差别很大，前端要标注 */
  source?: string
  market_status?: string
  cached?: boolean
  error?: string
}

/** 榜单历史：amount=全市场成交额榜，cyb=创业板权重榜 */
export interface FfRankPoint {
  date: string
  code: string
  name: string
  rank: number | null
  price?: number | null
  pct?: number | null
  amount?: number | null
  total_mv?: number | null
  weight?: number | null
  industry?: string
}

export interface FfRankHistoryResp {
  board: string
  code: string
  rows: FfRankPoint[]
  error?: string
}

export interface IndexMinutePoint {
  t: string
  p: number | null
  pct: number | null
}

export interface IndexMinute {
  code: string
  name: string
  market: string
  price: number | null
  prev_close: number | null
  pct: number | null
  rows: IndexMinutePoint[]
}

export interface IndicesMinute {
  date: string
  market_status: 'open' | 'lunch' | 'closed'
  items: IndexMinute[]
}

export interface IndexKline {
  code: string
  kline: Array<{ code?: string; date: string; open: number; close: number; high: number; low: number; volume: number; amount?: number | null }>
}

export interface FFPoint {
  date: string
  pct: number | null
  main_net: number | null
  main_ratio: number | null
  super_net: number | null
  big_net: number | null
  net_5d: number | null
  net_10d: number | null
}

export interface FFHistory {
  code: string
  name: string
  rows: FFPoint[]
}

export interface TrackRow {
  id: number
  code: string
  name: string
  zt_date: string
  zt_close: number
  zt_open: number
  zt_low: number
  zt_volume: number | null
  zt_amount: number | null
  zt_turnover: number | null
  zt_consecutive: number | null
  zt_first_seal: string | null
  zt_break_count: number | null
  zt_industry: string | null
  support_close: number
  support_half: number
  support_open: number
  support_low: number
  status: string
  days_since_zt: number
  latest_date: string | null
  latest_close: number | null
  latest_raw?: number | null
  pull_pct: number | null
  vol_ratio: number | null
  avg_vol_ratio: number | null
  support_level: string | null
  entry_signal: string | null
  entry_score: number | null
  entry_price: number | null
  entry_stop: number | null
  entry_raw?: number | null
  entry_stop_raw?: number | null
  entry_confirm: string | null
  exit_date: string | null
  exit_reason: string | null
  meta_json: string | null
  created_at: string | null
  updated_at: string | null
  kelly: KellyResult | null
}

export interface TrackDailyRow {
  track_id: number
  date: string
  day_index: number
  open: number
  high: number
  low: number
  close: number
  volume: number
  amount: number | null
  turnover: number | null
  pull_pct: number
  vol_ratio: number
  above_support: string
  lower_shadow: number
  is_doji: number
  is_staple: number
  above_ma5: number
  above_ma10: number
  is_fib_window: number
}

export interface TrackSummary {
  total: number
  watching: number
  pulling_back: number
  ready: number
  entered: number
  /** 终态已硬删除（purge_track_dead），恒为 0，仅保留字段兼容 */
  exited: number
  /** 同上，恒为 0 */
  expired: number
  avg_pull_pct: number | null
  hit_rate: number | null
  avg_entry_score: number | null
  /** 统计窗口（交易日），默认 7 */
  window_days: number
}

export interface TrackPurgeResult {
  dry_run: boolean
  total: number
  daily: number
  by_rule: { terminal: number; overdue: number; bearish: number }
  deleted: number
}

export interface KellyResult {
  kelly_full: number
  kelly_half: number
  position_pct: number
  win_rate: number
  odds_ratio: number
  risk_pct: number | null
  reward_pct: number | null
  reason: string
}

export interface PortfolioPosition {
  code: string
  name: string
  kind: string
  shares: number
  frac_shares?: number
  effective_shares?: number
  avg_cost: number
  last_price: number
  last_date: string | null
  market_value: number
  pnl: number
  pnl_pct: number
  weight_pct: number
}

export interface PortfolioTrade {
  id: number
  code: string
  name: string | null
  side: string
  date: string
  price: number
  shares: number
  amount: number
  fee: number
  pnl: number | null
}

export interface PortfolioInfo {
  id: number
  name: string
  capital: number
  cash: number
  status: string
  created_at: string
  updated_at: string
  position_count?: number
  nav?: number
  position_value?: number
  total_pnl?: number
  ret_pct?: number
  max_drawdown?: number
  realized?: number
  unrealized?: number
  sell_count?: number
  win_sells?: number
  win_rate?: number | null
}

export interface PortfolioDetail {
  portfolio: PortfolioInfo
  positions: PortfolioPosition[]
  trades: PortfolioTrade[]
  nav_curve: { date: string; nav: number }[]
  capital: number
}

export interface PortfolioListItem extends PortfolioInfo {
  nav: number
  ret_pct: number
  total_pnl: number
  max_drawdown: number
}

export interface PortfolioList {
  items: PortfolioListItem[]
  pagination: Pagination
}

export interface StockSearchHit {
  code: string
  name: string
  kind: 'stock' | 'fund'
}

export interface StockSearchResult {
  items: StockSearchHit[]
}

export interface WatchlistQuote {
  name: string
  price: number
  pct: number
  change: number
  yc: number
  open?: number | null
  high: number
  low: number
  time: string
  // 下面几个只有 `/api/watchlist/quote` 会返回（服务端走 `fetch_quotes_full`）。
  // `/api/watchlist` 列表仍走 `fetch_quotes`，那几项会是 undefined，
  // 前端读取时必须当可空处理（预警的「放量 / 换手率」条件靠它们）。
  amount?: number | null
  turnover?: number | null
  float_mv?: number | null
  total_mv?: number | null
}

export interface WatchlistItem {
  id: number
  code: string
  name: string
  kind: string
  sort_order: number
  // 下面是历史遗留的「单票提醒」列：后端表里还在（`SELECT *` 会带出来），
  // 但前端预警已改成浏览器本地规则（见 `src/alerts/localAlerts.ts`），不再读写它们。
  alert_pct_up: number | null
  alert_pct_down: number | null
  alert_price: number | null
  alert_price_down: number | null
  alert_ma: number | null
  alert_ma_dir: 'up' | 'down' | 'both' | null
  add_price?: number | null
  /** 自选以来涨幅（复权总回报，后端按 adj_factor 换算） */
  since_pct?: number | null
  created_at: string
  updated_at: string
  quote?: WatchlistQuote
  pct_5?: number | null
  pct_10?: number | null
  pct_30?: number | null
  pct_60?: number | null
  ma5?: number | null
  ma10?: number | null
  ma20?: number | null
  ma60?: number | null
}

export interface WatchlistResult {
  items: WatchlistItem[]
  market_status: 'open' | 'lunch' | 'closed'
}

/** 批量导入自选 / JSON 模板导入的结果回执 */
export interface WatchlistImportResult {
  imported: number
  skipped: number
  groups_created: number
  groups_reused: number
  invalid: Array<{ code: string; reason: string }>
}

export interface WatchlistQuoteResult {
  quotes: Record<string, WatchlistQuote>
  market_status: 'open' | 'lunch' | 'closed'
}

export interface WatchlistGroupItem {
  group_id: number
  watchlist_id: number
  sort_order: number
  code: string
  name: string
  kind: string
  wl_sort_order: number
}

export interface WatchlistGroup {
  id: number
  name: string
  sort_order: number
  created_at: string
  updated_at: string
  items: WatchlistGroupItem[]
}

export interface WatchlistGroupsResult {
  groups: WatchlistGroup[]
}

// ── 曾涨停观察 ──────────────────────────────────────────────────────────────
// 「曾涨停」= 盘中触及涨停价但收盘回落未封死（东财炸板池口径），
// 数据源是本地 break_pool，由日更每日落库。每只票在 15 交易日观察窗内只出现一次，
// 归入最近一次曾涨停的档位，times 标注窗内累计触板次数。
export interface ZengZtItem {
  code: string
  name: string
  slot: number                 // 0=今日 … 7=7天前，8=更早(8-15日)
  slot_label: string
  zt_date: string              // YYYYMMDD，最近一次曾涨停日
  days_ago: number | null      // 距观察窗内最新交易日的交易日差
  times: number                // 15 日内曾涨停次数
  pct: number | null           // 曾涨停当日涨跌幅（收盘）
  price: number | null         // 曾涨停当日收盘价
  limit_price: number | null   // 当日涨停价
  amount: number | null
  turnover: number | null
  first_seal: string | null
  break_count: number | null
  amplitude: number | null
  industry: string | null
}

export interface ZengZtSlot {
  slot: number
  label: string
  count: number
}

export interface ZengZtResult {
  items: ZengZtItem[]
  slots: ZengZtSlot[]
  as_of: string | null         // 观察窗内最新交易日（档位的参照基准）
  trading_days: string[]
}

// ── 可转债观察 ──────────────────────────────────────────────────────────────────
// 「曾放量」= 当日成交额 ≥ 前 10 交易日中位数 ×3 且 ≥ 1 亿元。
// 数据源是本地 cb_volume_pool，由日更每日落库；每只转债在 15 交易日观察窗内
// 只出现一次，归入最近一次放量档位，times 标注窗内累计放量次数。
export interface CbVolumeItem {
  code: string                 // 转债代码
  name: string                 // 转债名称
  market: number | null        // 东财市场号：1=沪 0=深
  slot: number                 // 0=今日 … 7=7天前，8=更早(8-15日)
  slot_label: string
  vol_date: string             // YYYYMMDD，最近一次放量日
  days_ago: number | null
  times: number                // 15 日内放量次数
  price: number | null         // 放量日转债收盘价（快照）
  pct: number | null           // 放量日转债涨跌幅（快照）
  amount: number | null        // 放量日成交额（元）
  ratio: number | null         // 当日成交额 / 前 10 日中位数
  stock_code: string
  stock_name: string
  stock_market: number | null
}

export interface CbVolumeSlot {
  slot: number
  label: string
  count: number
}

export interface CbVolumeResult {
  items: CbVolumeItem[]
  slots: CbVolumeSlot[]
  as_of: string | null
  trading_days: string[]
}

// ── 美股观察 ────────────────────────────────────────────────────────────────────
export interface UsQuote {
  code: string                 // DJI / AAPL 等纯 ticker
  name: string
  price: number | null
  change: number | null
  pct: number | null
  high: number | null
  low: number | null
  amount: number | null        // 成交额（美元）
  market_cap: number | null    // 总市值（美元，腾讯「亿美元」×1e8）
  updated_at: string | null    // 美东时间，非北京时间
}

export interface UsMarketResult {
  indices: UsQuote[]
  stocks: UsQuote[]            // 按成交额降序，成交额 TOP300
  hot: UsQuote[]
  pool_size: number            // 静态候选池大小（标普500 成分股）
  breadth: { up: number; down: number; flat: number; avg_pct: number | null }
  source: 'tencent'
  updated_at: string | null
  error: string | null
  stale: boolean               // true=行情源抓空，显示 Redis 里的上次成功快照
}

// ── 加密观察 ────────────────────────────────────────────────────────────────────
export interface CryptoQuote {
  code: string                 // BTC / ETH / USDT
  name: string
  rank: number | null          // 市值排名
  price: number | null
  change: number | null        // 24h 涨跌额（源只给涨跌幅，反推）
  pct: number | null           // 24h 涨跌幅 %
  pct_1h: number | null
  pct_7d: number | null
  amount: number | null        // 24h 成交额（美元）
  market_cap: number | null    // 总市值（美元）
  updated_at: string | null    // 抓取时刻（北京时间）
}

export interface CryptoGlobal {
  total_mcap: number | null
  total_volume: number | null
  btc_d: number | null         // BTC 市值占比 %
  eth_d: number | null
  mcap_change: number | null
  volume_change: number | null
  coins_count: number | null
  updated_at: string | null
}

export interface CryptoMarketResult {
  coins: CryptoQuote[]
  global: CryptoGlobal | null
  pool_size: number            // 固定 60（市值前 60）
  breadth: { up: number; down: number; flat: number; avg_pct: number | null }
  source: 'coinlore' | 'coinlore+gate' // 价格/24h 来自 Gate.io，榜单元数据来自 CoinLore
  updated_at: string | null
  error: string | null
  stale: boolean               // true=源抓空，显示 Redis 上次成功快照
}

// ── 集合竞价快照 ────────────────────────────────────────────────────────────────
// 竞价列表接口默认只返回表格消费的字段（后端 auction.TABLE_ITEM_FIELDS）：
// 可见列 + 单元格悬停说明 + 本地排序/筛选；详情/兼容全量字段传 detail=true。
export interface AuctionItem {
  code: string
  name: string
  price: number | null          // 竞价成交价（=今开）
  gap_pct: number | null        // 高开幅度 %
  vol: number | null            // 竞价成交量（手）
  amount: number | null         // 竞价成交额（元）
  turnover: number | null
  amount_mv_pct: number | null  // 竞价额 / 流通市值（%）
  vol_vs5: number | null        // 今日量 / 过去5日均量（自建口径）
  vol_vs5_n: number | null      // 自建均量实际样本数（缺快照时 < 5）
  vol_vs5_prior: number | null  // 同板中位量比先验
  vol_vs5_shrunk: number | null // 按样本量向先验收缩后的量/5均
  vol_vs5_low_conf: boolean     // 均量样本 < 3 天
  vol_chg_pct: number | null    // 量环比 %
  amount_chg_pct: number | null // 额环比 %
  gap_chg_pp: number | null     // 高开差（百分点）
  prev_gap_pct: number | null
  ret_3d: number | null
  ret_5d: number | null
  ret_10d: number | null
  ret_20d: number | null
  excess_ret_5d: number | null
  dist_20d_high: number | null
  industry: string | null       // 持久行业表里的行业名
  industry_gap_pct: number | null // 同行业（样本≥3）当日高开中位数
  board_gap_pct: number | null  // 同板块当日高开中位数
  gap_norm_pct: number | null   // 按板块涨跌停幅度归一化后的高开幅度
  volatility_20d: number | null // 本地 SortKey 保留键
  aqs_score: number | null      // AQS v2 固定 100 分制总分（0~100）
  aqs_pct: number | null        // 同日可排名样本内百分位 0~100
  aqs_decile: number | null     // 同日十分位 1~10（10 最强）
  aqs_rank: number | null       // 同日可排名样本内名次（1 最强）
  aqs_signal: number | null     // 竞价信号层已观测得分（满 60）
  aqs_history: number | null    // 历史趋势层已观测得分（满 40）
  aqs_risk: number              // 风险惩罚合计（最多扣 40）
  aqs_risk_overheat: number
  aqs_risk_limitup: number
  aqs_risk_volatility: number
  aqs_risk_weakness: number
  aqs_max: number               // 实际可观测的正向权重和
  aqs_coverage: number | null   // aqs_max / 100
  aqs_filled_weight: number | null
  aqs_missing_dims: string[]
  aqs_rankable: boolean         // 正向覆盖度≥80% 且风险覆盖度≥75%
  aqs_liquidity_ok: boolean     // 竞价额 >= 200 万
  aqs_tradable: boolean         // 非 ST + 量额达标 + 非涨停开
  aqs_overheat_consensus: boolean // 历史强势且当日仍大幅高开（一致过热）
  aqs_overheat_reasons: string[]
  aqs_candidate: boolean        // rankable + tradable + 未一致过热
  aqs_candidate_blockers: string[]
}

export interface AuctionMarketEnv {
  date: string
  cycle: string
  zt_count: number
  zb_count: number
  dt_count: number
  seal_rate: number
  break_rate: number
  max_height: number
  promotion_rate: number | null
  amount: number | null
  amount_chg: number | null
}

/** 采集质量：覆盖率不足时前端必须显式提示，不能当完整快照读 */
export interface AuctionQuality {
  fetched: number
  kept: number
  total: number
  coverage: number | null
  stale_date: number
  outside_window: number
  dead_batches: number
  free_float_mv?: number   // 本次成功换算自由流通市值的行数（AQS 第三维度可用性）
  fetch_sec: number
  ts_min: string | null
  ts_max: string | null
  attempt: number
}

export interface AuctionStats {
  count: number
  avg_gap: number | null
  gap_up: number
  gap_down: number
  total_amount: number
  total_vol: number
}

export interface AuctionResult {
  date: string
  prev_date: string | null
  avg5_dates: string[]
  captured_at: string | null
  ts_min: string | null
  ts_max: string | null
  quality: AuctionQuality | null
  items: AuctionItem[]
  total: number
  source: 'snapshot' | 'none'
  stats: AuctionStats
  market_env: AuctionMarketEnv | null
}

export interface AuctionValidationGroup {
  n: number
  avg_ret: number | null
  median_ret: number | null
  win_rate: number | null
  avg_mfe: number | null
  avg_mae: number | null
}

export interface AuctionValidationJob {
  task_id: string | null
  status: 'idle' | 'running' | 'done' | 'failed' | 'fresh' | 'cooldown'
  running: boolean
  phase: string
  done: number
  total: number
  progress: number
  max_dates: number | null
  reason: string | null
  started_at: string | null
  finished_at: string | null
  error: string | null
  computed_at: string | null
  started?: boolean
  message?: string
}

export interface AuctionValidationResult {
  method: {
    entry: string
    exit: string
    cost_roundtrip_pct: number
    assumptions: string[]
  }
  dates: string[]
  used_dates: string[]
  snapshots_total: number
  excluded: Record<string, number>
  /** 样本池说明：历史验证只处理最近 30 个自然日内有涨停的股票 */
  universe?: {
    rule: string
    lookback_days: number
    latest_limit_up_date: string | null
    window_start: string | null
    codes: number
  }
  days: number
  samples: number
  from: string | null
  to: string | null
  daily_ic: { date: string; n: number; ic: number }[]
  ic_mean: number | null
  ic_positive_rate: number | null
  groups: Record<string, AuctionValidationGroup>
  all: AuctionValidationGroup
  candidates: AuctionValidationGroup
  small_sample: boolean
  notes: string[]
  /** 是否已有持久化的后台预计算结果；false 时其余统计字段为空壳 */
  ready: boolean
  /** 持久化结果生成时间（ISO，东八区）；未生成时为 null */
  computed_at: string | null
  /** 快照/日 K 已比该结果更新（后台会自动重算） */
  stale: boolean
  /** 当前（或最近一次）后台验证任务进度 */
  job: AuctionValidationJob
}

/** 历史走势：按已有竞价快照日聚合，缺快照的日子不会出现（不是补 0） */
export interface AuctionHistoryPoint {
  date: string
  count: number
  avg_gap: number | null
  gap_up: number
  gap_down: number
  total_amount: number
  total_vol: number
}

export interface AuctionHistoryResult {
  items: AuctionHistoryPoint[]
  latest: string | null
}

export interface AuctionCaptureResult {
  date: string
  status: 'ok' | 'cached' | 'retry_later' | 'out_of_window' | 'unsupported' | 'empty' | 'degraded'
  count: number
  message?: string
  fetched?: number
  kept?: number
  total?: number
  coverage?: number | null
  stale_date?: number
  outside_window?: number
  dead_batches?: number
  fetch_sec?: number
  attempt?: number
  pruned?: number
}

export interface BackfillCoverageYear {
  year: number
  trading_days: number | null
  present: number
  covered: number
  total_codes: number
  done: boolean
}

export interface AdminBackfill {
  on: boolean
  force: boolean
  range: { from: number; to: number }
  running: { on: boolean; year: number | null; done: number; total: number; code: string; cancelled: boolean }
  pending: number[]
  pending_count: number
  coverage: BackfillCoverageYear[] | null
  refreshed_at?: string | null
}

export interface DatabaseSize {
  dialect: string
  source: 'exact' | 'unavailable'
  bytes: number | null
  file?: string
  error?: string
}

export interface DataStatus {
  pool_dates: string[]
  kline_dates: string[]
  kline_count: number
  kline_codes: number
  db_size: DatabaseSize
}

export interface HotRankRow {
  rank: number | null
  code: string
  name: string
  rate: string | null
  price: number | null
  pct: number | null
  rank_chg: number | null
  prev_rank: number | null
  rank_delta: number | null
}

export interface HotRankSource {
  source: string
  label: string
  rows: HotRankRow[]
  from_db?: boolean
}

export interface HotRankLive {
  ts: string
  prev_ts: string | null
  time: string
  sources: HotRankSource[]
}

export interface HotRankSnapshots {
  times: string[]
}

export interface HotRankTrendPoint {
  ts: string
  time: string
  rank: number | null
  rate: string | null
  pct: number | null
}

export interface HotRankTrend {
  code: string
  source: string
  points: HotRankTrendPoint[]
  times: string[]
}

export interface HotRankStock {
  code: string
  name: string
  series: { ts: string; rank: number | null; rate: string | null }[]
}

export interface HotRankEvolution {
  source: string
  label: string
  times: string[]
  stocks: HotRankStock[]
}

export interface IntradayTrend {
  date: string | null
  pre_price: number | null
  points: {
    time: string
    open: number
    price: number
    high: number | null
    low: number | null
    volume: number
    amount: number | null
    avg: number | null
  }[]
}

export interface TelegraphItem {
  id: string
  title: string
  content: string
  time: string
}

export interface LiveTelegraph {
  category: string
  items: TelegraphItem[]
  cursor: string | null
  has_more: boolean
  n: string
}

export interface ChangeItem {
  code: string
  name: string
  time: string
  pct: number | null
  /** 同一只股票在同一异动类型下今日第几次出现（1 = 首次，9:00 重置），后端在截断前编号 */
  times: number
  flash?: boolean
}

export interface LiveChanges {
  type: string
  type_name: string
  items: ChangeItem[]
  /** 该类型今日消息总条数（仅统计口径说明，不是单只股票的次数） */
  total: number
  n: string
}

export interface YesterdayZtItem {
  code: string
  name: string
  price: number | null
  zt_price: number | null
  change_pct: number | null
  amount: number | null
  turnover_rate: number | null
  amplitude: number | null
  open_ratio: number | null
  yesterday_cont: number | null
  sector: string
  zt_days: number | null
  zt_count: number | null
}

export interface LiveYesterdayZt {
  date: string | null
  items: YesterdayZtItem[]
  n: string
}

export interface ZtPerfPoint {
  date: string
  n: number
  red_pct: number
  promote_pct: number
  gap_pct: number
  avg_amp: number
  avg_pct: number
  big_loss: number
}

export interface LiveZtStats {
  series: ZtPerfPoint[]
}

export interface ReportDayKind {
  kind: string
  label: string
  name: string
  title: string
}

export interface ReportDay {
  date: string
  year: number
  month: number
  day: number
  count: number
  kinds: ReportDayKind[]
}

export interface ReportMissingDay {
  date: string
  weekday: string
  /** 应该放报告的位置，例如 stock-report/2026/10/23/ */
  dir: string
}

export interface ReportIncompleteDay {
  date: string
  weekday: string
  dir: string
  missing_kinds: { kind: string; label: string }[]
}
export interface ReportCompleteness {
  start: string | null
  end: string | null
  expected_days: number
  covered_days: number
  missing_days: number
  incomplete_days: number
  complete_days: number
}
export interface ReportDays {
  days: ReportDay[]
  total_days: number
  total_reports: number
  latest: string | null
  source?: string
  /** 历史范围内本应有报告却没找到的交易日（新→旧），为空表示不缺 */
  missing?: ReportMissingDay[]
  /** 已有报告但缺少主报告类型的交易日 */
  incomplete?: ReportIncompleteDay[]
  /** 报告历史完整度统计（最早报告月份起至最近应报告日） */
  completeness?: ReportCompleteness
}

export interface ReportFile {
  name: string
  date: string
  title: string
  kind: string
  kind_label: string
  generated_at: string
  size: number
  mtime: string
}

export interface ReportContent extends ReportFile {
  chars: number
  lines: number
  content: string
}

export interface ReportSearchHit {
  date: string
  name: string
  title: string
  kind: string
  kind_label: string
  generated_at: string
  snippet: string
}

/** 登录态：角色 + 权限点，由后端 /api/auth/{login,me} 下发 */
export interface AuthPrincipal {
  role: 'guest' | 'super_admin' | 'admin' | 'viewer'
  email: string | null
  username: string | null
  display_name: string | null
  permissions: string[]
  is_super_admin: boolean
  token?: string
}

export interface UserItem {
  id: number
  username: string
  email: string
  display_name: string
  role: 'super_admin' | 'admin' | 'viewer'
  role_label: string
  status: 'active' | 'disabled'
  is_builtin: boolean
  last_login_at: string | null
  created_at: string | null
}

export interface RoleOption {
  key: 'super_admin' | 'admin' | 'viewer'
  label: string
  permissions: string[]
}

export const api = {  health: () => http.get('/api/health').then((r) => r.data),
  login: (email: string, password: string) =>
    http
      .post('/api/auth/login', { email, password })
      .then((r) => r.data as AuthPrincipal),
  logout: () => http.post('/api/auth/logout').then((r) => r.data),
  authMe: () => http.get('/api/auth/me').then((r) => r.data as AuthPrincipal),
  users: (params: { page?: number; page_size?: number }) =>
    http.get('/api/users', { params }).then((r) => r.data as { items: UserItem[]; pagination: Pagination }),
  userRoleOptions: () =>
    http.get('/api/users/options/roles').then((r) => r.data as { roles: RoleOption[]; permissions: { key: string; label: string }[] }),
  userCreate: (body: { username: string; email: string; password: string; role: string; display_name?: string }) =>
    http.post('/api/users', body).then((r) => r.data as UserItem),
  userUpdate: (id: number, body: Record<string, unknown>) =>
    http.put(`/api/users/${id}`, body).then((r) => r.data as UserItem),
  userDelete: (id: number) => http.delete(`/api/users/${id}`).then((r) => r.data),
  userResetPassword: (id: number, password: string) =>
    http.put(`/api/users/${id}/password`, { password }).then((r) => r.data),
  dates: () => http.get('/api/review/dates').then((r) => r.data.dates as string[]),
  overview: (date?: string) =>
    http.get('/api/review/overview', { params: { date } }).then((r) => r.data as Overview),
  emotion: (start?: string, end?: string) =>
    http.get('/api/review/emotion', { params: { start, end } }).then(
      (r) => r.data.series as EmotionPoint[]
    ),
  ladder: (date?: string) =>
    http.get('/api/review/ladder', { params: { date } }).then((r) => r.data),
  sector: (params: { date?: string; start?: string; end?: string }) =>
    http.get('/api/review/sector', { params }).then((r) => r.data),
  strategies: () => http.get('/api/strategies').then((r) => r.data.strategies),
  wencaiQuery: (body: WencaiQueryRequest, signal?: AbortSignal) =>
    http.post('/api/wencai/query', body, { signal }).then((r) => r.data as WencaiQueryResult),
  wencaiFavorites: () => http.get('/api/wencai/favorites').then((r) => r.data.items as WencaiFavorite[]),
  wencaiAddFavorite: (body: { question: string; query_type?: WencaiQueryType | string }) =>
    http.post('/api/wencai/favorites', body).then((r) => r.data as WencaiFavorite),
  wencaiDeleteFavorite: (id: number) => http.delete(`/api/wencai/favorites/${id}`).then((r) => r.data),
  wencaiSubscriptions: () => http.get('/api/wencai/subscriptions').then((r) => r.data.items as WencaiSubscription[]),
  wencaiCreateSubscription: (body: { question: string; query_type?: WencaiQueryType | string; name?: string }) =>
    http.post('/api/wencai/subscriptions', body).then((r) => r.data as WencaiSubscriptionSaveResult),
  wencaiUpdateSubscription: (
    id: number,
    body: { name?: string; enabled?: boolean; question?: string; query_type?: string },
  ) => http.put(`/api/wencai/subscriptions/${id}`, body).then((r) => r.data as WencaiSubscriptionSaveResult),
  wencaiDeleteSubscription: (id: number) => http.delete(`/api/wencai/subscriptions/${id}`).then((r) => r.data),
  wencaiRunSubscription: (id: number) =>
    http.post(`/api/wencai/subscriptions/${id}/run`).then((r) => r.data as { run: WencaiSubscriptionRun }),
  wencaiSubscriptionDetail: (id: number) =>
    http.get(`/api/wencai/subscriptions/${id}`).then((r) => r.data as WencaiSubscriptionDetail),
  wencaiSubscriptionRun: (id: number, runId: number) =>
    http.get(`/api/wencai/subscriptions/${id}/runs/${runId}`).then((r) => r.data as WencaiRunDetail),
  pick: (body: any) => http.post('/api/pick', body).then((r) => r.data as PickSubmitResult),
  pickTask: (id: string) =>
    http.get(`/api/pick/task/${id}`).then((r) => r.data as PickTaskResult),
    backtest: (body: any) => http.post('/api/backtest', body).then((r) => r.data as PickSubmitResult),
  backtestTask: (id: string) =>
    http.get(`/api/backtest/task/${id}`).then((r) => r.data as TaskResult<BacktestResult>),
  backtestRuns: () => http.get('/api/backtest/runs').then((r) => r.data.runs),
  pickPerfSummary: (params: { start?: string; end?: string; include_avoid?: boolean }) =>
    http.get('/api/pick-perf/summary', { params }).then((r) => r.data as PerfSummary),
  pickPerfRows: (params: {
    start?: string; end?: string; strategy?: string; signal_date?: string
    include_avoid?: boolean; page?: number; page_size?: number
  }) => http.get('/api/pick-perf/rows', { params }).then((r) => r.data as PerfRowsResult),
  /** 读 15:25 自动跑批快照还原当日选股；source='none' 表示当天还没跑过 */
  pickPerfSignals: (params: {
    date: string; strategy: string; buy_timing?: 'auction' | 'close'; include_avoid?: boolean
  }) => http.get('/api/pick-perf/signals', { params }).then((r) => r.data as PickResult & {
    source: 'snapshot' | 'none'
    snapshot_at?: string
    ran_strategies: string[]
  }),
  pickPerfRun: (params: { days?: number; end?: string; force?: boolean; dates?: string } = {}) =>
    http.post('/api/pick-perf/run', null, { params }).then((r) => r.data as PickSubmitResult),
  pickPerfTask: (id: string) =>
    http.get(`/api/pick-perf/task/${id}`).then((r) => r.data as TaskResult<PerfRunResult>),
  kline: (code: string, start?: string, end?: string, adjust?: 'qfq' | 'hfq' | 'none') =>
    http.get(`/api/stock/${code}/kline`, { params: { start, end, adjust } }).then((r) => r.data),
  dataStatus: () => http.get('/api/data/status').then((r) => r.data as DataStatus),
  fetchJobStart: (start: string, end: string) =>
    http.post('/api/data/fetch', { start, end }).then((r) => r.data as { job_id: string | null; requested: number; finished: boolean }),
  fetchJobPoll: (jid: string) =>
    http.get(`/api/data/fetch/job/${jid}`).then((r) => r.data as FetchJobState),
  fetchJobCancel: (jid: string) =>
    http.post(`/api/data/fetch/job/${jid}/cancel`).then((r) => r.data),
  fetchToday: () => http.post('/api/data/today').then((r) => r.data),
  backupStart: () =>
    http.post('/api/data/backup').then(
      (r) => r.data as { task_id: string; status: string; dialect?: string; backup_type?: 'snapshot' | 'logical' },
    ),
  backupPoll: (tid: string) =>
    http.get(`/api/data/backup/${tid}`).then((r) => r.data as BackupJobState),
  backupCancel: (tid: string) =>
    http.post(`/api/data/backup/${tid}/cancel`).then((r) => r.data),
  /** 北交所存量清理：dry_run=true 只统计各表将删行数（供二次确认），false 才真正删除 */
  bjPurgeStart: (dryRun: boolean) =>
    http.post('/api/data/bj-purge', null, { params: { dry_run: dryRun } }).then(
      (r) => r.data as { task_id: string; status: string; dry_run?: boolean; message?: string },
    ),
  bjPurgePoll: (tid: string) =>
    http.get(`/api/data/bj-purge/${tid}`).then((r) => r.data as BjPurgeJobState),
  /** 下载已完成的备份 zip。timeout=0：1GB+ 文件经公网传输可能远超默认 300s；
      token 走 Authorization 头，所以不能用 window.open（那会丢 token 拿 401）。
      服务端在响应发完后立即删除产物，下载失败不能重试，需重新点备份。
      onProgress 走 XHR 的 onDownloadProgress 事件，用于前端算速度和剩余时间。 */
  backupDownload: (tid: string, onProgress?: (p: BackupDownloadProgress) => void) =>
    http
      .get(`/api/data/backup/${tid}/download`, {
        responseType: 'blob',
        timeout: 0,
        onDownloadProgress: (e) => {
          if (!onProgress) return
          onProgress({ loaded: e.loaded ?? 0, total: e.total ?? 0 })
        },
      })
      .then((r) => r.data as Blob),
  klineBackfill: (start: string, end: string) =>
    http.post('/api/data/kline/backfill', { start, end }).then((r) => r.data as { job_id: string | null; total: number; started: boolean }),
  ffDates: () => http.get('/api/ff/dates').then((r) => r.data.dates as string[]),
  ffBoard: (date: string, biz: string, win: number) =>
    http.get('/api/ff/board', { params: { date, biz, win } }).then((r) => r.data as FFBoard),
  ffHistory: (code: string, biz: string, days: number) =>
    http.get('/api/ff/history', { params: { code, biz, days } }).then((r) => r.data as FFHistory),
  ffFetch: () => http.post('/api/ff/fetch').then((r) => r.data),
  ffImport: (rows: any[]) => http.post('/api/ff/import', { rows }).then((r) => r.data),
  ffRealtime: () => http.get('/api/ff/realtime-flow').then((r) => r.data as FFRealtime),
  marketSentiment: () => http.get('/api/sentiment/index').then((r) => r.data as MarketSentimentResp),
  ffCybWeightTop: (limit = 12, asof = '') =>
    http.get('/api/ff/cyb-weight-top', { params: { limit, asof } }).then((r) => r.data as CcybWeightResp),
  ffMarketAmountTop: (limit = 20) =>
    http.get('/api/ff/market-amount-top', { params: { limit } }).then((r) => r.data as MarketAmountResp),
  ffRankHistory: (board: 'amount' | 'cyb', code: string, days = 60) =>
    http
      .get('/api/ff/rank-history', { params: { board, code, days } })
      .then((r) => r.data as FfRankHistoryResp),
  ffRankDays: (board: 'amount' | 'cyb') =>
    http.get('/api/ff/rank-days', { params: { board } }).then((r) => r.data.dates as string[]),
  ffRankByDate: (board: 'amount' | 'cyb', date: string) =>
    http
      .get('/api/ff/rank-history', { params: { board, date } })
      .then((r) => r.data as FfRankHistoryResp),
  indicesMinute: () => http.get('/api/indices/minute').then((r) => r.data as IndicesMinute),
  indicesKline: (code: string, days = 240) =>
    http.get('/api/indices/kline', { params: { code, days } }).then((r) => r.data as IndexKline),
  gameNew: (body: any) => http.post('/api/game/new', body).then((r) => r.data as PickSubmitResult),
  gameTask: (id: string) =>
    http.get(`/api/game/task/${id}`).then((r) => r.data as TaskResult<GameState>),
  gameAction: (id: number, body: any) =>
    http.post(`/api/game/${id}/action`, body).then((r) => r.data as GameState),
  gameDetail: (id: number) => http.get(`/api/game/${id}`).then((r) => r.data as GameState),
  gameHistory: (page = 1, pageSize = 10) =>
    http
      .get('/api/game/history', { params: { page, page_size: pageSize } })
      .then((r) => r.data as GameHistoryPage),
  gameDelete: (id: number) => http.delete(`/api/game/${id}`).then((r) => r.data),
  trackPool: (params?: { status?: string; min_days?: number; max_days?: number; industry?: string; sort_by?: string; sort_dir?: string; view?: 'todo' | 'all' }) =>
    http.get('/api/track/pool', { params }).then((r) => r.data.pool as TrackRow[]),
  trackDetail: (id: number) =>
    http.get(`/api/track/pool/${id}`).then((r) => r.data as { track: TrackRow; daily: TrackDailyRow[] }),
  trackRefresh: () => http.post('/api/track/refresh').then((r) => r.data as PickSubmitResult),
  trackTask: (id: string) =>
    http.get(`/api/track/task/${id}`).then((r) => r.data as TaskResult<TrackTaskResult>),
  trackAdd: (code: string, zt_date: string) =>
    http.post('/api/track/add', { code, zt_date }).then((r) => r.data),
  trackRemove: (id: number) => http.delete(`/api/track/pool/${id}`).then((r) => r.data),
  trackBatchDeactivate: (ids: number[]) => http.delete('/api/track/pool', { data: { ids } }).then((r) => r.data),
  trackConfirm: (id: number) => http.post(`/api/track/pool/${id}/confirm`).then((r) => r.data),
  trackReady: () => http.get('/api/track/ready').then((r) => r.data.pool as TrackRow[]),
  trackSummary: () => http.get('/api/track/summary').then((r) => r.data as TrackSummary),
  trackPoolFrom: (date: string) => http.post(`/api/track/pool-from/${date}`).then((r) => r.data),
  trackCatchUp: (params: { start?: string; end?: string; lookback?: number } = {}) =>
    http.post('/api/track/catch-up', null, { params }).then((r) => r.data as PickSubmitResult),
  /** 硬删除废票。**默认只预览**，真删必须传 dry_run=false */
  trackPurge: (params: { dry_run?: boolean; days?: number } = {}) =>
    http.post('/api/track/purge', null, { params }).then((r) => r.data as TrackPurgeResult),
  diarySave: (body: any) => http.post('/api/diary', body).then((r) => r.data),
  diaryGet: (date: string) => http.get(`/api/diary/entry/${date}`).then((r) => r.data),
  diaryList: (params?: any) => http.get('/api/diary/list', { params }).then((r) => r.data),
  diaryDelete: (date: string) => http.delete(`/api/diary/entry/${date}`).then((r) => r.data),
  diaryMoods: () => http.get('/api/diary/moods').then((r) => r.data),
  diaryAutoFill: (date: string) => http.post('/api/diary/auto-fill', { date }).then((r) => r.data),
  diaryExport: (fmt: string) => http.get('/api/diary/export', { params: { fmt }, responseType: 'blob' }).then((r) => r.data),
  // dataBackup 已废弃：改为异步任务模式（POST /backup → GET /backup/{id} 轮询 → GET /backup/{id}/download）
  // 旧同步接口在 Cloudflare 100s 超时下无法处理 1GB+ 数据库
  diaryImport: (rows: any[]) => http.post('/api/diary/import', { rows }).then((r) => r.data),
  diaryClear: () => http.delete('/api/diary').then((r) => r.data),
  diaryProfitSeries: () => http.get('/api/diary/profit-series').then((r) => r.data),
  reportsDays: () => http.get('/api/reports/days').then((r) => r.data as ReportDays),
  reportsDay: (date: string) =>
    http.get(`/api/reports/days/${date}`).then((r) => r.data as { date: string; reports: ReportFile[] }),
  reportContent: (date: string, name: string) =>
    http
      .get('/api/reports/content', { params: { date, name } })
      .then((r) => r.data as ReportContent),
  reportsSearch: (q: string) =>
    http
      .get('/api/reports/search', { params: { q } })
      .then(
        (r) =>
          r.data as {
            q: string
            items: ReportSearchHit[]
            total: number
            /** 命中日期全集（date → 该日命中份数），不受 items 的 limit 截断 */
            date_hits: Record<string, number>
          },
      ),
  portfolioNew: (body: any) => http.post('/api/portfolio/new', body).then((r) => r.data as PortfolioDetail),
  portfolioList: (page = 1, pageSize = 10) => http.get('/api/portfolio/list', { params: { page, page_size: pageSize } }).then((r) => r.data as PortfolioList),
  portfolioDetail: (id: number) => http.get(`/api/portfolio/${id}`).then((r) => r.data as PortfolioDetail),
  portfolioRename: (id: number, name: string) =>
    http.put(`/api/portfolio/${id}`, { name }).then((r) => r.data as { ok: boolean; id: number; name: string }),
  portfolioTrade: (id: number, body: any) =>
    http.post(`/api/portfolio/${id}/trade`, body).then((r) => r.data as PortfolioDetail),
  portfolioRefresh: (id: number) =>
    http.post(`/api/portfolio/${id}/refresh`).then((r) => r.data as PortfolioDetail),
  portfolioDelete: (id: number) => http.delete(`/api/portfolio/${id}`).then((r) => r.data),
  portfolioSearch: (q: string) =>
    http.get('/api/portfolio/search', { params: { q } }).then((r) => r.data as StockSearchResult),
  hotRankLive: () => http.get('/api/hot-rank/live').then((r) => r.data as HotRankLive),
  hotRankCapture: () => http.post('/api/hot-rank/capture').then((r) => r.data),
  hotRankSnapshots: () => http.get('/api/hot-rank/snapshots').then((r) => r.data as HotRankSnapshots),
  hotRankHistory: (ts: string) => http.get('/api/hot-rank/history', { params: { ts } }).then((r) => r.data as HotRankLive),
  hotRankTrend: (code: string, source: string, days = 12) =>
    http.get('/api/hot-rank/trend', { params: { code, source, days } }).then((r) => r.data as HotRankTrend),
  hotRankEvolution: (source: string, hours = 24) =>
    http.get('/api/hot-rank/evolution', { params: { source, hours } }).then((r) => r.data as HotRankEvolution),
  hotRankIntraday: (code: string) =>
    http.get('/api/hot-rank/intraday', { params: { code } }).then((r) => r.data as IntradayTrend),
  liveTelegraph: (category: string, before?: string) =>
    http.get('/api/live/telegraph', { params: { category, before } }).then((r) => r.data as LiveTelegraph),
  liveChanges: (type: string, limit = 500) =>
    http.get('/api/live/changes', { params: { type, limit } }).then((r) => r.data as LiveChanges),
  liveYesterdayZt: () =>
    http.get('/api/live/yesterday-zt').then((r) => r.data as LiveYesterdayZt),
  liveYesterdayZtStats: (days = 60) =>
    http.get('/api/live/yesterday-zt/stats', { params: { days } }).then((r) => r.data as LiveZtStats),
  liveYesterdayZtDetail: (date: string) =>
    http.get('/api/live/yesterday-zt/detail', { params: { date } }).then((r) => r.data as LiveYesterdayZt),
  watchlistGet: () => http.get('/api/watchlist').then((r) => r.data as WatchlistResult),
  watchlistAdd: (code: string, name = '') =>
    http.post('/api/watchlist', { code, name }).then((r) => r.data as { id: number; code: string }),
  watchlistImport: (
    groups: Array<{ name: string; stocks: Array<{ code: string; name: string }> }>,
    rows: Array<{ code: string; name: string }> = [],
    groupId?: number | null,
  ) =>
    http.post('/api/watchlist/import', { groups, rows, group_id: groupId ?? null })
      .then((r) => r.data as WatchlistImportResult),
  watchlistRemove: (wid: number) => http.delete(`/api/watchlist/${wid}`).then((r) => r.data),
  // 批量彻底删除自选（连同全部分组关联）；DELETE 带 body 走 axios 的 data 配置
  watchlistRemoveBatch: (ids: number[]) =>
    http.delete('/api/watchlist', { data: { ids } })
      .then((r) => r.data as { ids: number[]; removed: number }),
  watchlistQuote: (codes: string[]) =>
    // 类型原先写成 `as WatchlistQuote`（单票形状），实际返回 {quotes, market_status}。
    // 因为这个接口全站零引用，错的类型没人撞上；接上之前先改对。
    http
      .get('/api/watchlist/quote', { params: { codes: codes.join(',') } })
      .then((r) => r.data as WatchlistQuoteResult),
  watchlistGroupsGet: () => http.get('/api/watchlist/groups').then((r) => r.data as WatchlistGroupsResult),
  watchlistGroupCreate: (name: string) => http.post('/api/watchlist/groups', { name }).then((r) => r.data as { id: number }),
  watchlistGroupUpdate: (gid: number, body: { name?: string; sort_order?: number }) =>
    http.put(`/api/watchlist/groups/${gid}`, body).then((r) => r.data),
  watchlistGroupDelete: (gid: number) => http.delete(`/api/watchlist/groups/${gid}`).then((r) => r.data),
  watchlistGroupAddItem: (gid: number, watchlist_id: number) =>
    http.post(`/api/watchlist/groups/${gid}/items`, { watchlist_id }).then((r) => r.data),
  watchlistGroupRemoveItem: (gid: number, wid: number) =>
    http.delete(`/api/watchlist/groups/${gid}/items/${wid}`).then((r) => r.data),
  // 曾涨停观察池：15 交易日滚动，随日更自动更新；后端 5 分钟缓存，前端慢轮询即可
  zengztPool: () => http.get('/api/zengzt/pool').then((r) => r.data as ZengZtResult),
  // 可转债观察池：15 交易日滚动，随日更自动更新；后端 5 分钟缓存，前端慢轮询即可
  cbVolumePool: () => http.get('/api/cb-volume/pool').then((r) => r.data as CbVolumeResult),
  cbVolumeBackfill: (force = false, days = 45) =>
    http.post('/api/cb-volume/backfill', null, { params: { force, days } })
      .then((r) => r.data as { status: string; date: string; detected?: number; saved?: number }),
  // 美股观察：腾讯免费源当下快照，后端 15s 缓存；盘后为收盘定格值
  usMarketSnapshot: () => http.get('/api/us-market/snapshot').then((r) => r.data as UsMarketResult),
  // 加密观察：CoinLore 免费源市值前 60 币种，后端 15s 缓存
  cryptoSnapshot: () => http.get('/api/crypto/snapshot').then((r) => r.data as CryptoMarketResult),
  // 集合竞价快照：免费源只在 9:25~9:30 有效，历史无法补抓（后端 60s 缓存）
  // 默认 detail=false 只返回表格字段；detail=true 返回全量（调试/兼容）
  auctionSnapshot: (date = '', sort = 'gap_pct', limit = 300, order = 'desc', detail = false) =>
    http.get('/api/auction/snapshot', { params: { date, sort, limit, order, detail } })
      .then((r) => r.data as AuctionResult),
  auctionDates: () =>
    http.get('/api/auction/dates').then((r) => r.data as { dates: string[]; latest: string | null }),
  // 历史走势：读按日汇总表，一次取最近 N 天（后端 5min 缓存，采集后主动失效）
  auctionHistory: (limit = 120) =>
    http.get('/api/auction/history', { params: { limit } })
      .then((r) => r.data as AuctionHistoryResult),
  auctionValidation: (maxDates = 120) =>
    http.get('/api/auction/validation', { params: { max_dates: maxDates } })
      .then((r) => r.data as AuctionValidationResult),
  auctionValidationJob: () =>
    http.get('/api/auction/validation/job')
      .then((r) => r.data as AuctionValidationJob),
  auctionValidationRecompute: (maxDates = 120, force = true) =>
    http.post('/api/auction/validation/recompute', null, { params: { max_dates: maxDates, force } })
      .then((r) => r.data as AuctionValidationJob),
  auctionCapture: (date = '', force = false) =>
    http.post('/api/auction/capture', null, { params: { date, force } })
      .then((r) => r.data as AuctionCaptureResult),
  // coverage 默认不取：那是一次全表 GROUP BY，轮询带上它会把 CPU 打满。
  // 需要覆盖度时显式传 true（见 DataManage 的「加载覆盖度」按钮）。
  backfillStatus: (coverage = false) =>
    http.get('/api/admin/backfill', { params: { coverage } }).then((r) => r.data as AdminBackfill),
  backfillControl: (body: { action: 'start' | 'stop'; year_from?: number; year_to?: number; force?: boolean; auto?: boolean }) =>
    http.post('/api/admin/backfill', body).then((r) => r.data as { on: boolean; message: string; pending?: number[] }),
  backfillDeleteYear: (year: number) =>
    http.post('/api/admin/backfill/delete', { year }).then((r) => r.data as { deleted: number; message: string }),
  backfillRebuildCoverage: () =>
    http.post('/api/admin/backfill/rebuild-coverage').then((r) => r.data as { years: number; code_years: number; message: string }),
  // 手工补跑当日日更。日更实测要 20 分钟以上，故异步返回 task_id 轮询。
  // lightOnly=true 只补「秒级」那组（成交额/快照/板块资金/涨停跟踪入池/昨涨停表现），
  // 返回失败步骤名数组（空数组=全成）；false 则重跑全流程（force=True 绕过
  // 「已完成」标记，各步骤幂等），返回 "done"/"retry"/"skipped"。
  backfillDailyRun: (lightOnly = false) =>
    http.post('/api/admin/backfill/daily-run', null, { params: { light_only: lightOnly } })
      .then((r) => r.data as { task_id: string; status: string; mode: string }),
  backfillDailyTask: (tid: string) =>
    http.get(`/api/admin/backfill/daily-task/${tid}`).then((r) => r.data as TaskResult<string[] | string>),

  // ── 国家队持仓透视 ────────────────────────────────────────────────────────────
  ntOverview: (group: string, status: string, confidence: string = '', holder: string = '') =>
    http.get('/api/nt/overview', { params: { group, status, confidence, holder } }).then((r) => r.data as NtOverview),
  ntPositions: (group: string, status: string, search: string, page: number, pageSize: number, sortBy = 'profit_rate', sortDir = 'desc', confidence = '', holder: string = '') =>
    http.get('/api/nt/positions', { params: { group, status, search, page, page_size: pageSize, sort_by: sortBy, sort_dir: sortDir, confidence, holder } })
      .then((r) => r.data as NtPositionsResult),
  ntHolderPortfolio: (holder: string, status: string = '', confidence: string = '') =>
    http.get('/api/nt/holder-portfolio', { params: { holder, status, confidence } }).then((r) => r.data as NtHolderPortfolio),
  ntRank: (limit: number, sortBy: string) =>
    http.get('/api/nt/rank', { params: { limit, sort_by: sortBy } })
      .then((r) => r.data as { ranks: NtHolderRank[] }),
  ntDetail: (tsCode: string) =>
    http.get(`/api/nt/detail/${tsCode}`).then((r) => r.data as NtDetail),
  ntHistory: (tsCode: string, holder: string) =>
    http.get('/api/nt/history', { params: { ts_code: tsCode, holder } })
      .then((r) => r.data as { history: NtHistoryRow[] }),
  ntGroups: () =>
    http.get('/api/nt/groups').then((r) => r.data as { groups: NtGroup[] }),
  ntStatuses: () =>
    http.get('/api/nt/statuses').then((r) => r.data as { statuses: string[] }),
  ntLatestDate: () =>
    http.get('/api/nt/latest-date').then((r) => r.data as { date: string }),
  ntSync: () =>
    http.post('/api/nt/sync').then((r) => r.data as NtSyncJob),
  ntSyncIncremental: () =>
    http.post('/api/nt/sync-incremental').then((r) => r.data as NtSyncJob),
  ntSyncStatus: (jobId: string) =>
    http.get(`/api/nt/sync-status/${jobId}`).then((r) => r.data as NtSyncJob),
  ntHistoryTrace: (mode: string) =>
    http.post(`/api/nt/history-trace?mode=${mode}`).then((r) => r.data as NtSyncJob),
  ntRepair: () =>
    http.post('/api/nt/repair').then((r) => r.data as NtSyncJob),
  ntReanalyze: () =>
    http.post('/api/nt/reanalyze').then((r) => r.data as NtSyncJob),
  ntRepairStatus: () =>
    http.get('/api/nt/repair-status').then((r) => r.data as NtRepairStatus),
  ntReportMonitor: () =>
    http.get('/api/nt/report-monitor').then((r) => r.data as NtReportMonitor),
  ntConfidenceLevels: () =>
    http.get('/api/nt/confidence-levels').then((r) => r.data as { levels: NtConfidenceLevel[] }),
  ntHistoryCosts: (tsCode: string) =>
    http.get(`/api/nt/detail/${tsCode}/history-costs`).then((r) => r.data as NtHistoryCost[]),
}

// ── 国家队持仓透视类型 ─────────────────────────────────────────────────────────────
export interface NtOverview {
  total_holdings: number
  profit_count: number
  loss_count: number
  avg_profit_rate: number  // %
  position_yield: number   // %
  total_profit_yi: number  // 亿元
  total_position_yi: number  // 亿元
  update_time: string
}

export interface NtPositionRow {
  ts_code: string
  name: string
  holder_name: string
  period_end: string
  ann_date?: string       // 最新财报公告日 YYYYMMDD（来自股东公告）
  hold_amount: number     // 万股
  hold_weight?: number    // 持仓权重（该持仓市值/机构持仓总市值）
  est_cost: number        // 基准成本 元/股
  est_cost_opt?: number   // 乐观成本 元/股
  est_cost_con?: number   // 保守成本 元/股
  curr_price: number      // 元/股
  profit_rate: number     // 基准收益率（小数，相对基准成本）
  profit_rate_opt?: number // 乐观收益率
  profit_rate_con?: number // 保守收益率
  status: string          // 高利/盈利/被套/深套
  cost_source: string
  confidence: string      // A/B/C/D 置信等级
  first_buy_date: string
  change_analysis: string
  update_time: string
}

export interface NtPositionsResult {
  items: NtPositionRow[]
  pagination: Pagination
}

export interface NtHolderRank {
  holder_name: string
  holding_count: number
  win_count: number
  loss_count: number
  avg_profit_pct: number
  total_val: number       // 元
  total_profit: number    // 元
}

export interface NtDetail {
  positions: NtPositionRow[]
  fundamentals: NtFundamental
  klines: NtKlineRow[]
  error?: string
}

export interface NtFundamental {
  ts_code: string
  curr_price: number | null
  total_mv: number | null
  pe_ttm: number | null
  pe_dyn: number | null
  pb: number | null
  roe: number | null
  revenue_growth: number | null
  net_profit_growth: number | null
  gross_margin: number | null
  net_margin: number | null
  div_rate: number | null
  update_date: string | null
}

export interface NtKlineRow {
  trade_date: string
  open: number
  high: number
  low: number
  close: number
  volume: number
  amount: number
  // 前复权展示价 + 原始价/除权参考价（涨停标注与涨跌幅用真实价口径）
  raw_open?: number | null
  raw_high?: number | null
  raw_low?: number | null
  raw_close?: number | null
  ref_close?: number | null
  pct?: number | null
}

export interface NtHistoryRow {
  ts_code: string
  holder_name: string
  period_end: string
  hold_amount: number
  est_cost: number
  curr_price: number
  profit_rate: number
  status: string
  change_analysis: string
}

export interface NtGroup {
  name: string
  count: number
  patterns: string[]
}

export interface NtSyncJob {
  status: 'running' | 'done' | 'error' | 'not_found'
  job_id?: string
  started_at?: string
  finished_at?: string
  result?: Record<string, unknown>
  error?: string
}

export interface NtHistoryCost {
  ts_code: string
  holder_name: string
  hist_cost: number
  /** 折算到最新交易日的前复权口径成本 */
  hist_cost_latest?: number
  total_invest: number
  total_shares: number
  first_buy_date: string
  basis_date?: string | null
  calc_date: string
}

export interface NtRepairStatus {
  total_holdings: number
  with_history_cost: number
  need_repair: number
  repair_rate: number
}

export interface NtReportMonitor {
  today: string
  latest_end_date: string
  latest_ann_date: string
  is_report_day: boolean
  stocks_today: { ts_code: string; name: string; type: string }[]
  stock_count_today: number
  error?: string
}

export interface NtConfidenceLevel {
  level: 'A' | 'B' | 'C' | 'D'
  count: number
}

export interface NtPortfolioItem {
  ts_code: string
  name: string
  holder_name: string
  hold_amount: number
  est_cost: number
  curr_price: number
  profit_rate: number
  status: string
  position_value: number
  position_value_yi: number
  profit_yi: number
  proportion: number
  proportion_pct: number
}

export interface NtHolderPortfolio {
  holder: string
  total_holdings: number
  total_position_yi: number
  total_cost_yi: number
  total_profit_yi: number
  position_yield: number
  items: NtPortfolioItem[]
  error?: string
}
