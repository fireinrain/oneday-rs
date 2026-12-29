/**
 * 自选预警（纯前端）：规则与触发记录都存在本机浏览器，判定在页面上跑。
 *
 * 为什么不做服务端定时任务：用户明确要求预警在前端实现——后端的 15s 扫描线程
 * 会把「一个浏览器里的个人提醒」变成「全站共用的后台任务」，还要额外维护两张表、
 * 扫全站自选、算交易日历。前端方案用现成的 `/api/watchlist/quote`（服务端 5s
 * 缓存）与 `/api/stock/{code}/kline`（日线，用来算 MA / N 日高低）就够，
 * 关掉页面就不判定（这一点必须在 UI 上说清楚，别让人以为关浏览器还在盯盘）。
 *
 * 这里刻意**不**引用任何 Pinia/组件状态：App.vue 只调用一次 `startAlertEngine()`，
 * 自选页与预警中心都直接读写本模块导出的 ref，避免两套状态打架。
 *
 * 盘口异动的语音播报也复用这里的本机 TTS 与音色设置（见 speakChange），
 * 但两类提醒必须能分清：各自独立开关、异动文案带「盘口异动」前缀、
 * 同一时刻只让一条占用扬声器（预警优先，异动不打断预警）。
 */
import { computed, ref, watch } from 'vue'
import { api } from '../api'
import { limitPct } from '../utils/limitUp'
import type { WatchlistQuote } from '../api'
import { isAdmin } from '../auth'
import { phase } from '../composables/useMarketClock'

export type RuleType =
  | 'price_up'
  | 'price_down'
  | 'pct_up'
  | 'pct_down'
  | 'ma_cross'
  | 'speed_up'
  | 'speed_down'
  | 'amount_up'
  | 'turnover_up'
  | 'limit_up'
  | 'limit_down'
  | 'break_high'
  | 'break_low'

export type RepeatMode = 'rearm' | 'cooldown' | 'once'

export interface AlertRule {
  id: number
  code: string
  name: string
  rule_type: RuleType
  threshold: number | null
  period: number | null
  direction: 'up' | 'down' | 'both' | null
  /** 1 启用 / 0 停用（沿用后端的 0/1 口径，UI 里按布尔用） */
  enabled: number
  repeat_mode: RepeatMode
  cooldown_sec: number
  last_fired_at: string | null
  last_fired_price: number | null
  /** 上次判定是否在触发区。回落重置（rearm）靠它判断「刚进区」 */
  last_state: number | null
  created_at: string
}

export interface AlertEvent {
  id: number
  code: string
  name: string
  rule_type: RuleType | null
  message: string
  price: number | null
  pct: number | null
  fired_at: string
  /** 0 未读 / 1 已读 */
  ack: number
  /** 来源：自选预警不填（保持旧记录兼容），市场趋势报警填 fund / index */
  source?: 'fund' | 'index'
}

export interface AlertSettings {
  sound: boolean
  notify: boolean
  toast: boolean
  /** 预警中心是否显示已读记录（默认显示，否则面板像坏的） */
  showRead: boolean
  /** 语音播报（浏览器本机 TTS，念「股票名 + 触发条件」）；默认开 */
  voice: boolean
  /** 盘口异动语音播报（盘面动态页的异动推送），默认关：异动 5s 一刷，默认开会吵 */
  changeVoice: boolean
  /** 资金走势报警（资金趋势页的实时资金曲线趋势），默认开：只在明显下坡时响一次 */
  fundTrendAlert: boolean
  /** 指数分时报警（每日复盘的大盘实时分时走势），默认开 */
  indexTrendAlert: boolean
  /** 语音语言，如 zh-CN；空 = 自动挑中文音色 */
  voiceLang: string
  /** 具体音色的 voiceURI；空 = 该语言下第一个 */
  voiceURI: string
}

export type RuleInput = {
  code: string
  name?: string
  rule_type: RuleType
  threshold?: number | null
  period?: number | null
  direction?: 'up' | 'down' | 'both' | null
  repeat_mode?: RepeatMode
  cooldown_sec?: number
  enabled?: number
}

const RULES_KEY = 'ffs-alert-rules-v1'
const EVENTS_KEY = 'ffs-alert-events-v1'
const SETTINGS_KEY = 'ffs-alert-settings-v1'
const GROUP_MODE_KEY = 'ffs-alert-group-mode-v1'

/** 触发记录最多留这么多条 / 这么多天（同花顺的预警记录也是滚动保留） */
const MAX_EVENTS = 300
const KEEP_DAYS = 30
/** 涨速口径：5 分钟，样本保留 10 分钟 */
const SPEED_WINDOW_SEC = 300
const SAMPLE_KEEP_SEC = 600
/** 自动判定间隔。服务端 quote 缓存 5s，正好对齐，避免空转打接口 */
const TICK_MS = 5000
/** 多标签页「主判定者」租约：只有租约持有者自动判定，避免同一条件在 N 个标签页里重复提醒 */
const LEADER_KEY = 'ffs-alert-leader-v1'
const LEADER_TTL_MS = 15000
const TAB_ID = `${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`

// ---------------------------------------------------------------- 北京时间

/**
 * 返回一个「本地 getter 读出来就是北京时间」的 Date。
 *
 * 容器/服务器那一侧有 TZ 校验，但浏览器在用户机器上，时区五花八门；
 * 用 offset 平移而不是 `toLocaleString` 解析，省掉格式化开销与兼容问题。
 */
export function cnNow(): Date {
  const d = new Date()
  return new Date(d.getTime() + d.getTimezoneOffset() * 60000 + 8 * 3600000)
}

export function fmtDate(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}`
}

export function fmtDateTime(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

/** 是否处于 A 股连续竞价时段（9:15–11:30 / 13:00–15:00，周一~周五） */
export function inAlertWindow(now = cnNow()): boolean {
  const wd = now.getDay()
  if (wd === 0 || wd === 6) return false
  const hm = now.getHours() * 100 + now.getMinutes()
  return (hm >= 915 && hm <= 1130) || (hm >= 1300 && hm <= 1500)
}

/** 用于面板展示的市场状态：open=盘中 / lunch=午休 / closed=收盘或周末 */
export function cnMarketStatus(now = cnNow()): 'open' | 'lunch' | 'closed' {
  const wd = now.getDay()
  if (wd === 0 || wd === 6) return 'closed'
  const hm = now.getHours() * 100 + now.getMinutes()
  if ((hm >= 915 && hm <= 1130) || (hm >= 1300 && hm <= 1500)) return 'open'
  if (hm > 1130 && hm < 1300) return 'lunch'
  return 'closed'
}

// ---------------------------------------------------------------- 持久化

function readJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key)
    if (!raw) return fallback
    return JSON.parse(raw) as T
  } catch {
    return fallback
  }
}

function writeJson(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    // 隐私模式/配额满：降级为「本次会话有效」，不弹错打扰看盘
  }
}

// ---------------------------------------------------------------- 多标签页主判定者

interface LeaderLease {
  id: string
  ts: number
}

function readLeader(): LeaderLease | null {
  const v = readJson<LeaderLease | null>(LEADER_KEY, null)
  return v && typeof v.id === 'string' && typeof v.ts === 'number' ? v : null
}

/**
 * 这一轮该不该由本标签页判定。
 *
 * 规则/记录是 localStorage 共享的，但每个标签页各跑各的 6s 定时器：两个标签页
 * 同时醒着就会各判一次 —— 表现是「同一条预警弹两遍」，还会把 quote 请求翻倍。
 * 用一个带 15s 租约的「主判定者」标记把自动判定收敛到一个标签页；主标签页关掉后
 * 租约过期，其余标签页 15s 内自动接管。**手动「立即检测」不受此限制**。
 */
function holdsLease(): boolean {
  const now = Date.now()
  const cur = readLeader()
  if (cur && cur.id !== TAB_ID && now - cur.ts < LEADER_TTL_MS) return false
  writeJson(LEADER_KEY, { id: TAB_ID, ts: now } satisfies LeaderLease)
  return true
}

function loadRules(): AlertRule[] {
  const arr = readJson<AlertRule[]>(RULES_KEY, [])
  return Array.isArray(arr) ? arr.filter((r) => r && r.code && r.rule_type) : []
}

function pruneEvents(list: AlertEvent[]): AlertEvent[] {
  const cutoff = fmtDateTime(new Date(cnNow().getTime() - KEEP_DAYS * 86400000)).slice(0, 10)
  const kept = list
    .filter((e) => e && e.fired_at && e.fired_at.slice(0, 10) >= cutoff)
    .sort((a, b) => (a.fired_at < b.fired_at ? 1 : -1))
    .slice(0, MAX_EVENTS)
  return kept
}

function loadEvents(): AlertEvent[] {
  const arr = readJson<AlertEvent[]>(EVENTS_KEY, [])
  if (!Array.isArray(arr)) return []
  const kept = pruneEvents(arr)
  // 过期/超额记录顺手写回，避免 localStorage 里越攒越多
  if (kept.length !== arr.length) writeJson(EVENTS_KEY, kept)
  return kept
}

function loadSettings(): AlertSettings {
  const s = readJson<Partial<AlertSettings>>(SETTINGS_KEY, {})
  return {
    sound: s.sound !== false,
    notify: s.notify !== false,
    toast: s.toast !== false,
    showRead: s.showRead !== false,
    voice: s.voice !== false,
    // 旧配置里没有这个字段，按「关」处理：不能给老用户突然加一路播报
    changeVoice: s.changeVoice === true,
    // 这两路是新功能且只在「趋势明显走弱」时响（自带冷却），默认开才有意义
    fundTrendAlert: s.fundTrendAlert !== false,
    indexTrendAlert: s.indexTrendAlert !== false,
    voiceLang: typeof s.voiceLang === 'string' ? s.voiceLang : '',
    voiceURI: typeof s.voiceURI === 'string' ? s.voiceURI : '',
  }
}

export const rules = ref<AlertRule[]>(loadRules())
export const events = ref<AlertEvent[]>(loadEvents())
export const settings = ref<AlertSettings>(loadSettings())
/** 页内弹窗队列（AlertCenter 渲染，8s 自动消失） */
export const toasts = ref<AlertEvent[]>([])
/**
 * 页内常驻提示条（资金/指数曲线报警在对应卡片里显示的那一条）。
 * 与 toasts 分开：toast 会自己消失，这一条要等曲线回正才撤，且只在触发它的页面可见。
 */
export const trendNotes = ref<Record<string, string>>({})
export const marketStatus = computed(() => phase.value)
export const scanning = ref(false)
export const lastScanAt = ref<number | null>(null)
export const scanNote = ref('')

export const unreadCount = computed(() => events.value.filter((e) => !e.ack).length)
export const enabledRuleCount = computed(() => rules.value.filter((r) => r.enabled).length)
export const ruleCodeCount = computed(
  () => new Set(rules.value.filter((r) => r.enabled).map((r) => r.code)).size,
)

function persistRules(): void {
  writeJson(RULES_KEY, rules.value)
}

function persistEvents(): void {
  events.value = pruneEvents(events.value)
  writeJson(EVENTS_KEY, events.value)
}

export function saveSettings(patch: Partial<AlertSettings>): void {
  settings.value = { ...settings.value, ...patch }
  writeJson(SETTINGS_KEY, settings.value)
}

// ---------------------------------------------------------------- 规则 CRUD

function nextId(list: Array<{ id: number }>): number {
  return list.reduce((m, x) => Math.max(m, Number(x.id) || 0), 0) + 1
}

/**
 * 每只票的「组合方式」：any=任一条件满足就提醒（默认），and=所有条件同时满足才提醒。
 * 与同花顺一致——单票挂多个条件时，默认是「任一」，想抓共振就切「全部」。
 */
function loadGroupMode(): Record<string, 'any' | 'and'> {
  const m = readJson<Record<string, 'any' | 'and'>>(GROUP_MODE_KEY, {})
  return m && typeof m === 'object' ? m : {}
}

export const groupMode = ref<Record<string, 'any' | 'and'>>(loadGroupMode())

export function setGroupMode(code: string, mode: 'any' | 'and'): void {
  groupMode.value = { ...groupMode.value, [code]: mode }
  writeJson(GROUP_MODE_KEY, groupMode.value)
}

export function rulesForCode(code: string): AlertRule[] {
  return rules.value.filter((r) => r.code === code)
}

/** 同一条条件不允许重复添加（阈值/周期/方向都一样时视为同一条） */
export function isDuplicate(input: RuleInput, exist = rulesForCode(input.code)): boolean {
  return exist.some(
    (r) =>
      r.rule_type === input.rule_type &&
      (r.threshold ?? null) === (input.threshold ?? null) &&
      (r.period ?? null) === (input.period ?? null) &&
      (r.direction ?? null) === (input.direction ?? null),
  )
}

export function addRule(input: RuleInput): AlertRule | null {
  if (isDuplicate(input)) return null
  const rule: AlertRule = {
    id: nextId(rules.value),
    code: input.code,
    name: input.name || input.code,
    rule_type: input.rule_type,
    threshold: input.threshold ?? null,
    period: input.period ?? null,
    direction: input.direction ?? null,
    enabled: input.enabled ?? 1,
    repeat_mode: input.repeat_mode ?? 'rearm',
    cooldown_sec: input.cooldown_sec ?? 300,
    last_fired_at: null,
    last_fired_price: null,
    last_state: null,
    created_at: fmtDateTime(cnNow()),
  }
  rules.value = [...rules.value, rule]
  persistRules()
  return rule
}

export function updateRule(id: number, patch: Partial<AlertRule>): void {
  rules.value = rules.value.map((r) => (r.id === id ? { ...r, ...patch } : r))
  persistRules()
}

export function deleteRule(id: number): void {
  const rule = rules.value.find((r) => r.id === id)
  rules.value = rules.value.filter((r) => r.id !== id)
  persistRules()
  // 删完最后一条就把组合方式复位，免得下次加条件时莫名是「全部满足」
  if (rule && !rulesForCode(rule.code).length) {
    const m = { ...groupMode.value }
    delete m[rule.code]
    groupMode.value = m
    writeJson(GROUP_MODE_KEY, m)
  }
}

export function batchRules(ids: number[], action: 'enable' | 'disable' | 'delete'): number {
  const set = new Set(ids)
  if (action === 'delete') {
    const n = rules.value.filter((r) => set.has(r.id)).length
    rules.value = rules.value.filter((r) => !set.has(r.id))
    persistRules()
    return n
  }
  const en = action === 'enable' ? 1 : 0
  rules.value = rules.value.map((r) => (set.has(r.id) ? { ...r, enabled: en } : r))
  persistRules()
  return set.size
}

export function clearRulesForCode(code: string): void {
  rules.value = rules.value.filter((r) => r.code !== code)
  persistRules()
  const m = { ...groupMode.value }
  delete m[code]
  groupMode.value = m
  writeJson(GROUP_MODE_KEY, m)
}

// ---------------------------------------------------------------- 事件 CRUD

export function ackAll(): void {
  events.value = events.value.map((e) => ({ ...e, ack: 1 }))
  writeJson(EVENTS_KEY, events.value)
}

export function ackEvent(id: number): void {
  events.value = events.value.map((e) => (e.id === id ? { ...e, ack: 1 } : e))
  writeJson(EVENTS_KEY, events.value)
}

export function clearEvents(): void {
  events.value = []
  writeJson(EVENTS_KEY, events.value)
}

export function eventsForCode(code: string, limit = 5): AlertEvent[] {
  return events.value.filter((e) => e.code === code).slice(0, limit)
}

export function lastEventForCode(code: string): AlertEvent | null {
  return events.value.find((e) => e.code === code) || null
}

export function todayEventCount(code: string): number {
  const today = fmtDate(cnNow())
  return events.value.filter(
    (e) => e.code === code && e.fired_at.slice(0, 10).replace(/-/g, '') === today,
  ).length
}

// ---------------------------------------------------------------- 展示文案

export function ruleLabel(r: Pick<AlertRule, 'rule_type' | 'threshold' | 'period' | 'direction'>): string {
  const th = r.threshold
  const p = r.period
  switch (r.rule_type) {
    case 'pct_up':
      return `涨幅 ≥ ${th}%`
    case 'pct_down':
      return `跌幅 ≥ ${th}%`
    case 'price_up':
      return `现价 ≥ ${th} 元`
    case 'price_down':
      return `现价 ≤ ${th} 元`
    case 'ma_cross': {
      const d = r.direction === 'up' ? '上穿' : r.direction === 'down' ? '下穿' : '双向穿越'
      return `${d} MA${p ?? 5}`
    }
    case 'speed_up':
      return `5 分钟涨速 ≥ ${th}%`
    case 'speed_down':
      return `5 分钟跌速 ≥ ${th}%`
    case 'amount_up':
      return `成交额 ≥ ${th} 亿`
    case 'turnover_up':
      return `换手率 ≥ ${th}%`
    case 'limit_up':
      return '涨停'
    case 'limit_down':
      return '跌停'
    case 'break_high':
      return `突破 ${p ?? 20} 日新高`
    case 'break_low':
      return `跌破 ${p ?? 20} 日新低`
    default:
      return String(r.rule_type)
  }
}

export function repeatLabel(r: Pick<AlertRule, 'repeat_mode' | 'cooldown_sec'>): string {
  if (r.repeat_mode === 'once') return '每天一次'
  if (r.repeat_mode === 'cooldown') return `冷却 ${Math.round((r.cooldown_sec || 300) / 60)} 分钟`
  return '回落重置'
}

// ---------------------------------------------------------------- 判定

interface Quote {
  name?: string
  price?: number | null
  pct?: number | null
  change?: number | null
  yc?: number | null
  high?: number | null
  low?: number | null
  time?: string
  amount?: number | null
  turnover?: number | null
}

interface KRow {
  date: string
  close: number
  high: number | null
  low: number | null
}


const samples = new Map<string, Array<{ t: number; p: number }>>()
const klineCache = new Map<string, { date: string; rows: KRow[] }>()

/** 5 分钟涨速（%）；样本不足返回 null（不猜） */
function speedPct(code: string, price: number): number | null {
  const now = Date.now() / 1000
  const arr = samples.get(code) || []
  arr.push({ t: now, p: price })
  const cutoff = now - SAMPLE_KEEP_SEC
  while (arr.length && arr[0].t < cutoff) arr.shift()
  samples.set(code, arr)
  const target = now - SPEED_WINDOW_SEC
  let best = arr[0]
  for (const s of arr) {
    if (Math.abs(s.t - target) < Math.abs(best.t - target)) best = s
  }
  if (!best || Math.abs(best.t - target) > 90 || best.p <= 0) return null
  return (price / best.p - 1) * 100
}

/** 日线只在当天拉一次（盘中不变）；算 MA / N 日高低都用「今天之前」的历史 */
async function klineOf(code: string): Promise<KRow[]> {
  const today = fmtDate(cnNow())
  const hit = klineCache.get(code)
  if (hit && hit.date === today) return hit.rows
  try {
    const r = await api.kline(code)
    type KlineRaw = { date?: string; close?: number | null; high?: number | null; low?: number | null }
    const raw: KlineRaw[] = (r as { kline?: KlineRaw[] } | null)?.kline || []
    const rows: KRow[] = raw
      .filter((x) => x && x.date && x.date < today && x.close != null)
      .map((x) => ({
        date: String(x.date),
        close: Number(x.close),
        high: x.high == null ? null : Number(x.high),
        low: x.low == null ? null : Number(x.low),
      }))
    klineCache.set(code, { date: today, rows })
    return rows
  } catch {
    klineCache.set(code, { date: today, rows: [] })
    return []
  }
}

function maLive(rows: KRow[], n: number, price: number): number | null {
  if (rows.length < n - 1) return null
  const tail = rows.slice(-(n - 1))
  const sum = tail.reduce((a, r) => a + r.close, 0) + price
  return sum / n
}

function recentHighLow(rows: KRow[], n: number): { high: number | null; low: number | null } {
  const tail = rows.slice(-n)
  const highs = tail.map((r) => r.high).filter((v): v is number => v != null)
  const lows = tail.map((r) => r.low).filter((v): v is number => v != null)
  return {
    high: highs.length ? Math.max(...highs) : null,
    low: lows.length ? Math.min(...lows) : null,
  }
}

const fmt2 = (v: number | null | undefined): string =>
  v == null ? '—' : Number(v).toFixed(2)

interface Evaluated {
  hit: boolean | null
  msg: string
}

async function evaluate(rule: AlertRule, q: Quote): Promise<Evaluated> {
  const price = q.price ?? null
  const pct = q.pct ?? null
  const th = rule.threshold

  switch (rule.rule_type) {
    case 'price_up':
      if (price == null || th == null) return { hit: null, msg: '' }
      return price >= th
        ? { hit: true, msg: `股价升至 ${fmt2(th)}` }
        : { hit: false, msg: '' }
    case 'price_down':
      if (price == null || th == null) return { hit: null, msg: '' }
      return price <= th
        ? { hit: true, msg: `股价跌破 ${fmt2(th)}` }
        : { hit: false, msg: '' }
    case 'pct_up':
      if (pct == null || th == null) return { hit: null, msg: '' }
      return pct >= th
        ? { hit: true, msg: `涨幅达 ${fmt2(th)}%（现 ${pct >= 0 ? '+' : ''}${pct.toFixed(2)}%）` }
        : { hit: false, msg: '' }
    case 'pct_down':
      if (pct == null || th == null) return { hit: null, msg: '' }
      return pct <= -Math.abs(th)
        ? { hit: true, msg: `跌幅达 ${fmt2(Math.abs(th))}%（现 ${pct.toFixed(2)}%）` }
        : { hit: false, msg: '' }
    case 'ma_cross': {
      if (price == null) return { hit: null, msg: '' }
      const n = Number(rule.period || 5)
      const ma = maLive(await klineOf(rule.code), n, price)
      if (!ma) return { hit: null, msg: '' }
      const above = price >= ma
      const dir = rule.direction || 'both'
      if (dir === 'up') {
        return above
          ? { hit: true, msg: `站上 MA${n}（${fmt2(ma)}）` }
          : { hit: false, msg: '' }
      }
      if (dir === 'down') {
        return !above
          ? { hit: true, msg: `跌破 MA${n}（${fmt2(ma)}）` }
          : { hit: false, msg: '' }
      }
      // 双向：穿线是瞬时事件，由 scan 里的 last_state 翻转判断
      return { hit: above, msg: `MA${n} 穿线（${fmt2(ma)}）` }
    }
    case 'break_high':
    case 'break_low': {
      if (price == null) return { hit: null, msg: '' }
      const n = Number(rule.period || 20)
      const { high, low } = recentHighLow(await klineOf(rule.code), n)
      if (rule.rule_type === 'break_high') {
        if (high == null) return { hit: null, msg: '' }
        return price > high
          ? { hit: true, msg: `突破 ${n} 日新高（${fmt2(high)}）` }
          : { hit: false, msg: '' }
      }
      if (low == null) return { hit: null, msg: '' }
      return price < low
        ? { hit: true, msg: `跌破 ${n} 日新低（${fmt2(low)}）` }
        : { hit: false, msg: '' }
    }
    case 'speed_up':
    case 'speed_down': {
      if (price == null || th == null) return { hit: null, msg: '' }
      const sp = speedPct(rule.code, price)
      if (sp == null) return { hit: null, msg: '' }
      if (rule.rule_type === 'speed_up') {
        return sp >= th
          ? { hit: true, msg: `5 分钟涨速 ${sp >= 0 ? '+' : ''}${sp.toFixed(2)}%` }
          : { hit: false, msg: '' }
      }
      return sp <= -Math.abs(th)
        ? { hit: true, msg: `5 分钟跌速 ${sp.toFixed(2)}%` }
        : { hit: false, msg: '' }
    }
    case 'amount_up': {
      const amount = q.amount ?? null
      if (amount == null || th == null) return { hit: null, msg: '' }
      return amount >= th * 1e8
        ? { hit: true, msg: `成交额达 ${(amount / 1e8).toFixed(2)} 亿` }
        : { hit: false, msg: '' }
    }
    case 'turnover_up': {
      const turnover = q.turnover ?? null
      if (turnover == null || th == null) return { hit: null, msg: '' }
      return turnover >= th
        ? { hit: true, msg: `换手率达 ${turnover.toFixed(2)}%` }
        : { hit: false, msg: '' }
    }
    case 'limit_up':
    case 'limit_down': {
      if (price == null || !q.yc) return { hit: null, msg: '' }
      const p = limitPct(rule.code, q.name)
      const up = Math.round(q.yc * (1 + p / 100) * 100) / 100
      const down = Math.round(q.yc * (1 - p / 100) * 100) / 100
      if (rule.rule_type === 'limit_up') {
        return price >= up - 0.001
          ? { hit: true, msg: `涨停（${fmt2(up)}）` }
          : { hit: false, msg: '' }
      }
      return price <= down + 0.001
        ? { hit: true, msg: `跌停（${fmt2(down)}）` }
        : { hit: false, msg: '' }
    }
    default:
      return { hit: null, msg: '' }
  }
}

function shouldFire(rule: AlertRule, hit: boolean, now: Date): boolean {
  if (!hit) return false
  const mode = rule.repeat_mode || 'rearm'
  if (mode === 'once') {
    if (!rule.last_fired_at) return true
    return rule.last_fired_at.slice(0, 10) !== fmtDateTime(now).slice(0, 10)
  }
  if (mode === 'cooldown') {
    if (!rule.last_fired_at) return true
    // `last_fired_at` 是「北京时间墙上时钟」字符串，`new Date(...)` 会按**本机时区**
    // 解析；用 `Date.now()` 直接相减在非东八区机器上会差好几个小时（冷却永远不满）。
    // `cnNow().getTime()` 恰好等于「把北京时间字符串按本地时区解析」的结果，两者同口径。
    const last = new Date(rule.last_fired_at.replace(' ', 'T')).getTime()
    if (!Number.isFinite(last)) return true
    return (cnNow().getTime() - last) / 1000 >= (rule.cooldown_sec || 300)
  }
  // rearm：从「不在触发区」到「在触发区」才提醒；首次满足也提醒一次（确认配置生效）
  return rule.last_state !== 1
}

// ---------------------------------------------------------------- 提示：声音/语音/通知/页内 toast

let audioCtx: AudioContext | null = null

/** 双音「叮」。`force` 供试听使用：显式点击时必须出声，否则按钮像坏的 */
function beep(force = false): boolean {
  if (!force && !settings.value.sound) return false
  try {
    const Ctx = window.AudioContext || (window as any).webkitAudioContext
    if (!Ctx) return false
    audioCtx = audioCtx || new Ctx()
    if (audioCtx.state === 'suspended') void audioCtx.resume()
    // 两声短促「叮」，比单音更像行情软件的提示音
    const t0 = audioCtx.currentTime
    for (const [i, freq] of [880, 1320].entries()) {
      const osc = audioCtx.createOscillator()
      const gain = audioCtx.createGain()
      osc.type = 'sine'
      osc.frequency.value = freq
      gain.gain.setValueAtTime(0.0001, t0 + i * 0.16)
      gain.gain.exponentialRampToValueAtTime(0.18, t0 + i * 0.16 + 0.02)
      gain.gain.exponentialRampToValueAtTime(0.0001, t0 + i * 0.16 + 0.14)
      osc.connect(gain).connect(audioCtx.destination)
      osc.start(t0 + i * 0.16)
      osc.stop(t0 + i * 0.16 + 0.16)
    }
    return true
  } catch {
    // 浏览器不允许自动播放时静默降级（用户点过页面后就会正常）
    return false
  }
}

function playBeep(): void {
  beep()
}

// ---------------------------------------------------------------- 语音播报（浏览器本机 TTS）

/**
 * 语音合成只在浏览器里跑：不引第三方 TTS，不产生网络请求与费用，
 * 中文股票名能不能念准取决于系统装的中文音色（Chrome 桌面端一般有）。
 * 没有 `speechSynthesis` 的环境（部分安卓 WebView）自动退回纯提示音。
 */
export interface VoiceOption {
  uri: string
  name: string
  lang: string
}

const speechOk =
  typeof window !== 'undefined' &&
  'speechSynthesis' in window &&
  typeof window.SpeechSynthesisUtterance === 'function'

export const speechSupported = speechOk
export const voices = ref<VoiceOption[]>([])

function readVoices(): VoiceOption[] {
  if (!speechOk) return []
  try {
    return (window.speechSynthesis.getVoices() || []).map((v) => ({
      uri: v.voiceURI,
      name: v.name,
      lang: (v.lang || '').replace('_', '-'),
    }))
  } catch {
    return []
  }
}

/** 中文变体排前面：A 股预警默认就该是普通话 */
const ZH_ORDER = ['zh-CN', 'zh-TW', 'zh-HK', 'zh-SG', 'zh']

function langRank(lang: string): number {
  const i = ZH_ORDER.indexOf(lang)
  if (i >= 0) return i
  return lang.toLowerCase().startsWith('zh') ? 10 : 100
}

const LANG_LABEL: Record<string, string> = {
  'zh-CN': '普通话',
  'zh-TW': '台湾国语',
  'zh-HK': '粤语',
  'zh-SG': '新加坡华语',
  'zh': '中文',
  'en-US': 'English (US)',
  'en-GB': 'English (UK)',
  'ja-JP': '日本語',
  'ko-KR': '한국어',
}

export function langLabel(lang: string): string {
  if (!lang) return '自动'
  // 先查手工表（「普通话」比 Intl 给的「中文（中国）」更像行情软件的说法），
  // 其余语言交给 Intl.DisplayNames 本地化，免得下拉框里全是 ar-SA 这种裸代码。
  const n = LANG_LABEL[lang] || intlLangName(lang)
  return n ? `${n} · ${lang}` : lang
}

let displayNames: { of(code: string): string | undefined } | null | undefined

function intlLangName(lang: string): string {
  try {
    if (displayNames === undefined) {
      const Ctor = (Intl as unknown as { DisplayNames?: new (l: string[], o: object) => { of(c: string): string | undefined } })
        .DisplayNames
      displayNames = Ctor ? new Ctor(['zh-CN'], { type: 'language' }) : null
    }
    return displayNames?.of(lang) || ''
  } catch {
    displayNames = null
    return ''
  }
}

export const voiceLangs = computed(() =>
  [...new Set(voices.value.map((v) => v.lang).filter(Boolean))].sort(
    (a, b) => langRank(a) - langRank(b) || a.localeCompare(b),
  ),
)

export function loadVoices(): void {
  voices.value = readVoices()
}

/**
 * 绑定一次 `voiceschanged`。Chrome 首次 `getVoices()` 常返回空数组，
 * 音色列表是异步就绪的，只有在事件里重读才拿得到。
 */
let voiceBound = false

export function initVoices(): void {
  if (!speechOk || voiceBound) return
  voiceBound = true
  loadVoices()
  try {
    window.speechSynthesis.addEventListener('voiceschanged', loadVoices)
  } catch {
    // 老浏览器只支持 onvoiceschanged 赋值，忽略即可
  }
}

function pickVoice(): VoiceOption | null {
  const list = voices.value
  if (!list.length) return null
  const uri = settings.value.voiceURI
  if (uri) {
    const hit = list.find((v) => v.uri === uri)
    if (hit) return hit
  }
  const lang = settings.value.voiceLang
  if (lang) {
    const hit = list.find((v) => v.lang === lang)
    if (hit) return hit
  }
  // 「自动」= 中文优先，且普通话(zh-CN)要排在台湾国语/粤语前面：
  // 浏览器返回顺序不可靠（实测 macOS 先给 Mei-Jia/zh-TW），不排序会默认念成台湾腔。
  const zh = list.filter((v) => langRank(v.lang) < 100).sort((a, b) => langRank(a.lang) - langRank(b.lang))
  return zh[0] || list[0]
}

/**
 * 把界面文案转成「能念出来的人话」：
 * `涨幅达 5.00%（现 +5.23%）` → `涨幅达 5 个点，现 5.23 个点`
 * `站上 MA5（12.34）` → `站上 5 日均线，12.34`
 *
 * 数字不做中文大写转换：TTS 本来就会把 `5` 读成「五」，
 * 而 `5 个点` 在「5.5 个点」这类小数上也比手写「五点五个点」稳。
 */
export function speechText(msg: string): string {
  return String(msg || '')
    .replace(/MA\s*(\d+)/gi, '$1 日均线')
    .replace(/日均线\s+/g, '日均线')
    .replace(/(\d)\.00\s*%/g, '$1 个点')
    .replace(/(\d+(?:\.\d+)?)\s*%/g, '$1 个点')
    .replace(/\s\+\s/g, '，') // 「A + B」是 and 组合的条件分隔符，不是正号
    .replace(/[≥>]=?/g, '超过 ')
    .replace(/[≤<]=?/g, '低于 ')
    .replace(/\+/g, '')
    .replace(/[（(]/g, '，')
    .replace(/[）)]/g, '')
    .replace(/\s+/g, ' ')
    .replace(/，\s*/g, '，')
    .trim()
}

export interface SpeakResult {
  ok: boolean
  /** 实际用到的音色名，供试听提示语展示 */
  voice: string | null
}

/**
 * 浏览器只有一个 `speechSynthesis`，自选预警与盘口异动共用这一条通道。
 * 用来源标记分时，而不是让两处各调一次 `synth.cancel()` 互相打断。
 * 规则（speakChange 里执行）：
 * - 预警 / 试听在播 → 异动不插队，过期信息不补播；
 * - 异动在播 → 新异动可打断旧异动（以最新为准）。
 */
type SpeakKind = 'alert' | 'change' | 'trend' | 'preview'

let speakKind: SpeakKind | null = null
/** 估算播完时刻：Chrome 的 speak 不保证触发 end，不能靠事件清理状态 */
let speakingUntil = 0
/** 异动最小播报间隔：一轮可能同时冒出好几条，连着念既听不清也吵 */
const CHANGE_MIN_GAP_MS = 2500
let lastChangeSpeakAt = 0

/** 中文 TTS 约 4~5 字/秒；给足余量，避免误判「已播完」让异动插队 */
function speakHoldMs(s: string): number {
  return Math.min(10000, 700 + s.length * 180)
}

function speak(text: string, kind: SpeakKind): SpeakResult {
  const s = text.trim()
  if (!s || !speechOk) return { ok: false, voice: null }
  try {
    // 音色列表异步就绪：Chrome 首次 getVoices() 常返回空，点开面板立刻试听会拿到空列表
    if (!voices.value.length) loadVoices()
    const synth = window.speechSynthesis
    // 语音是「即时提醒」：上一条还没念完就取消。落后于行情的播报没有价值，
    // 顺带绕开 Chrome「speak 后不触发 end、队列永久阻塞」的老问题。
    // 谁能打断谁由 speakChange 的优先级规则决定，这里只管执行取消。
    if (synth.speaking || synth.pending) synth.cancel()
    const u = new window.SpeechSynthesisUtterance(s)
    const v = pickVoice()
    if (v) {
      const native = (synth.getVoices() || []).find((x) => x.voiceURI === v.uri)
      if (native) u.voice = native
      u.lang = v.lang || 'zh-CN'
    } else {
      u.lang = settings.value.voiceLang || 'zh-CN'
    }
    u.rate = 1.05
    u.pitch = 1
    synth.speak(u)
    const now = Date.now()
    speakKind = kind
    speakingUntil = now + speakHoldMs(s)
    return { ok: true, voice: v ? v.name : null }
  } catch {
    return { ok: false, voice: null }
  }
}

/** 真实预警的播报文案：股票名 + 触发条件，名字必须念出来（不看屏也知道是哪只） */
function speakAlert(ev: AlertEvent): void {
  if (!settings.value.voice) return
  speak(`${ev.name || ev.code}，${speechText(ev.message)}`, 'alert')
}

export interface PreviewResult {
  sample: { name: string; message: string }
  beep: boolean
  speech: boolean
  voice: string | null
  /** 没播出来的原因，供面板显示 */
  reason: string
}

/** 没有规则/记录时的试听样例，固定一只谁都知道的票，方便判断音色 */
const PREVIEW_SAMPLE = { name: '贵州茅台', message: '涨幅达 5.00%（现 +5.23%）' }

/**
 * 试听。**不受 sound/voice 开关限制**：这是用户显式点击的试听按钮，
 * 开关都关着时点一下毫无反应，只会让人以为功能坏了。真实预警仍按开关走。
 */
export function previewAlert(sample?: { name?: string; message?: string }): PreviewResult {
  const s = {
    name: (sample?.name || '').trim() || PREVIEW_SAMPLE.name,
    message: (sample?.message || '').trim() || PREVIEW_SAMPLE.message,
  }
  const beeped = beep(true)
  const r = speak(`${s.name}，${speechText(s.message)}`, 'preview')
  return {
    sample: s,
    beep: beeped,
    speech: r.ok,
    voice: r.voice,
    reason: r.ok ? '' : speechOk ? '语音合成调用失败' : '当前浏览器不支持语音合成（Web Speech）',
  }
}

/**
 * 盘口异动播报：与自选预警共用本机 TTS 与音色，但用固定前缀「盘口异动」区分来源，
 * 并且是独立开关（默认关）。夜深人静也别让 5s 一刷的异动把预警条件盖掉。
 */
export function speakChange(name: string, message: string): boolean {
  if (!settings.value.changeVoice || !speechOk) return false
  const now = Date.now()
  if (now >= speakingUntil) speakKind = null
  // 预警 / 试听是用户明确要听的：正在播就不插队。异动过期不补播。
  if (speakKind === 'alert' || speakKind === 'preview') return false
  if (now - lastChangeSpeakAt < CHANGE_MIN_GAP_MS) return false
  const r = speak(`盘口异动，${name}，${speechText(message)}`, 'change')
  if (r.ok) lastChangeSpeakAt = now
  return r.ok
}

/** 异动试听：不受 changeVoice 开关限制，文案与真实播报完全一致（显式点击才播） */
export function previewChange(): PreviewResult {
  // 与 Live.vue 真实播报同格式：类型，涨幅，今日第 N 次（N = 该股当日同类型第几次）
  const sample = { name: '贵州茅台', message: '火箭发射，+3.50%，今日第 2 次' }
  const r = speak(`盘口异动，${sample.name}，${speechText(sample.message)}`, 'preview')
  return {
    sample,
    beep: false, // 异动试听只播报，不叠提示音
    speech: r.ok,
    voice: r.voice,
    reason: r.ok ? '' : speechOk ? '语音合成调用失败' : '当前浏览器不支持语音合成（Web Speech）',
  }
}

// ---------------------------------------------------------------- 市场趋势报警（资金 / 指数曲线下坡）

/**
 * 两路「曲线走弱」报警：资金趋势页的主力/大单净流入曲线、每日复盘的大盘指数分时。
 *
 * 与自选预警的差别：不挂在某个条件规则上，而是页面每轮拿到新数据时判一次
 * 「最新一段是否在明显下坡」。所以这里负责三件事：
 * 1. 冷却与「重新下坡才再响」的滞回（rearm），避免一路阴跌时每隔一轮就喊；
 * 2. 写进同一份 events/toasts，预警中心能看见（source 标记区分来源）；
 * 3. 走同一套提示音 + 本机 TTS + 桌面通知，但文案前缀必须分得清：
 *    资金叫「资金走势」，指数叫「指数分时」，用户闭着眼也能听出是哪一路。
 *
 * **必须点名**：只有用户正盯着（或至少标签页可见）的那页才报警。
 * 直接调 api 的后台判定会拿全站行情乱喊，这里采用「页面驱动的推送式判定」。
 */
export type TrendKind = 'fund' | 'index'

interface TrendState {
  /** 上一次是否处于「明显下坡」；滞回：先走平再下坡才算新的一次 */
  down: boolean
  firedAt: number
  /** 每只曲线各自的格子上次变化值，用于文字里说「又少走了多少」 */
  lastVal: number | null
  lastTxt: string
}

const TREND_KEY = 'ffs-trend-alert-v1'
const TREND_COOLDOWN_MS = 180000
const TREND_HYSTERESIS_MS = 90000

function trendStates(): Record<string, TrendState> {
  return readJson<Record<string, TrendState>>(TREND_KEY, {}) || {}
}

function saveTrendStates(m: Record<string, TrendState>): void {
  writeJson(TREND_KEY, m)
}

function setTrendNote(key: string, text: string): void {
  trendNotes.value = { ...trendNotes.value, [key]: text }
}

function clearTrendNote(key: string): void {
  if (!(key in trendNotes.value)) return
  const m = { ...trendNotes.value }
  delete m[key]
  trendNotes.value = m
}

/** 页面切走/卸载时把自己写下的提示条撤掉，避免下次回来还挂着昨天那条 */
export function clearTrendNotes(keys: string[]): void {
  const m = { ...trendNotes.value }
  let dirty = false
  for (const k of keys) {
    if (k in m) {
      delete m[k]
      dirty = true
    }
  }
  if (dirty) trendNotes.value = m
}

/** 读某一类（fund / index）当前的提示条；文案已做过空白清洗，空串 = 没有报警 */
export function trendNoteOf(kind: TrendKind): string {
  const prefix = kind === 'fund' ? 'fund:' : 'index:'
  return Object.entries(trendNotes.value)
    .filter(([k, v]) => k.startsWith(prefix) && String(v || '').trim())
    .map(([, v]) => v)
    .join('；')
}

export interface TrendPing {
  /** 曲线唯一键，如 `fund:main`、`index:000001` */
  key: string
  /** 展示名：资金曲线叫「主力净流入」，指数叫「上证指数」 */
  name: string
  /** 曲线值是否在下坡 */
  falling: boolean
  /** 强度 0~1（斜率越陡越大），用于文案措辞 */
  strength: number
  /** 最近一点的值，供记录里展示（资金单位亿元，指数单位%） */
  value: number | null
  /** 用户能看懂的趋势描述，例如「近 5 分钟回落 -1.2 亿」 */
  detail: string
}

/**
 * 一轮推送。返回本轮真正响了的条数。
 *
 * `kind` 只影响文案与设置开关；`pings` 是该页所有曲线的判定结果。
 */
export function marketTrendAlert(kind: TrendKind, pings: TrendPing[]): number {
  const on = kind === 'fund' ? settings.value.fundTrendAlert : settings.value.indexTrendAlert
  if (!on || !pings.length) return 0
  const now = cnNow().getTime()
  const m = trendStates()
  let fired = 0

  for (const p of pings) {
    const st: TrendState = m[p.key] || { down: false, firedAt: 0, lastVal: null, lastTxt: '' }
    if (!p.falling) {
      // 曲线回正/走平：允许下一次下坡重新报警
      st.down = false
      st.lastVal = p.value
      m[p.key] = st
      clearTrendNote(p.key)
      continue
    }
    const cooldownOk = now - st.firedAt >= TREND_COOLDOWN_MS
    const rearmOk = !st.down || now - st.firedAt >= TREND_HYSTERESIS_MS
    st.down = true
    st.lastVal = p.value
    if (!cooldownOk || !rearmOk) {
      m[p.key] = st
      continue
    }
    st.firedAt = now
    st.lastTxt = p.detail
    m[p.key] = st
    emitTrend(kind, p)
    fired += 1
  }

  saveTrendStates(m)
  return fired
}

const TREND_SOURCE: Record<TrendKind, { label: string; prefix: string; tip: string }> = {
  fund: {
    label: '资金走势',
    prefix: '资金走势',
    tip: '主力资金正在流出，注意风险',
  },
  index: {
    label: '指数分时',
    prefix: '指数分时',
    tip: '指数分时走弱，注意风险',
  },
}

function emitTrend(kind: TrendKind, p: TrendPing): void {
  const meta = TREND_SOURCE[kind]
  const ev: AlertEvent = {
    id: nextId(events.value),
    code: p.key,
    name: p.name,
    rule_type: null,
    source: kind,
    message: `${meta.prefix}报警 · ${p.detail}，${meta.tip}`,
    price: null,
    pct: kind === 'index' ? p.value : null,
    fired_at: fmtDateTime(cnNow()),
    ack: 0,
  }
  events.value = [ev, ...events.value]
  persistEvents()
  playBeep()
  if (settings.value.voice) speak(`${p.name}，${speechText(ev.message)}`, 'trend')
  desktopNotify(ev)
  pushToast(ev)
}

/** 资金走势试听：显式点击不受开关限制 */
export function previewFundTrend(): PreviewResult {
  const sample = { name: '主力净流入', message: '近 5 分钟回落 -3.2 亿，主力资金正在流出，注意风险' }
  const beeped = beep(true)
  const r = speak(`${sample.name}，${speechText(sample.message)}`, 'preview')
  return {
    sample,
    beep: beeped,
    speech: r.ok,
    voice: r.voice,
    reason: r.ok ? '' : speechOk ? '语音合成调用失败' : '当前浏览器不支持语音合成（Web Speech）',
  }
}

/** 指数分时试听 */
export function previewIndexTrend(): PreviewResult {
  const sample = { name: '上证指数', message: '近 5 分钟回落 -0.42%，指数分时走弱，注意风险' }
  const beeped = beep(true)
  const r = speak(`${sample.name}，${speechText(sample.message)}`, 'preview')
  return {
    sample,
    beep: beeped,
    speech: r.ok,
    voice: r.voice,
    reason: r.ok ? '' : speechOk ? '语音合成调用失败' : '当前浏览器不支持语音合成（Web Speech）',
  }
}

function desktopNotify(ev: AlertEvent): void {
  if (!settings.value.notify) return
  if (!('Notification' in window) || Notification.permission !== 'granted') return
  try {
    const n = new Notification(`${ev.name} ${ev.code} · ${ev.message}`, {
      body: `现价 ${fmt2(ev.price)}${ev.pct == null ? '' : ` ${ev.pct >= 0 ? '+' : ''}${ev.pct.toFixed(2)}%`}`,
      tag: `ffs-alert-${ev.code}-${ev.id}`,
    })
    n.onclick = () => {
      window.focus()
      n.close()
    }
  } catch {
    // 部分浏览器（如移动端 Safari）不允许直接 new Notification
  }
}

export async function requestNotifyPermission(): Promise<boolean> {
  if (!('Notification' in window)) return false
  if (Notification.permission === 'granted') return true
  try {
    // 必须在用户点击的调用栈里，否则浏览器直接忽略
    const r = await Notification.requestPermission()
    return r === 'granted'
  } catch {
    return false
  }
}

export function notifyPermission(): string {
  if (!('Notification' in window)) return 'unsupported'
  return Notification.permission
}

function pushToast(ev: AlertEvent): void {
  if (!settings.value.toast) return
  toasts.value = [ev, ...toasts.value].slice(0, 4)
  setTimeout(() => {
    toasts.value = toasts.value.filter((t) => t.id !== ev.id)
  }, 8000)
}

export function dismissToast(id: number): void {
  toasts.value = toasts.value.filter((t) => t.id !== id)
}

function emit(rule: AlertRule, msg: string, q: Quote, now: Date): AlertEvent {
  const ev: AlertEvent = {
    id: nextId(events.value),
    code: rule.code,
    name: rule.name || q.name || rule.code,
    rule_type: rule.rule_type,
    message: msg,
    price: q.price ?? null,
    pct: q.pct ?? null,
    fired_at: fmtDateTime(now),
    ack: 0,
  }
  events.value = [ev, ...events.value]
  persistEvents()
  playBeep()
  speakAlert(ev)
  desktopNotify(ev)
  pushToast(ev)
  return ev
}

// ---------------------------------------------------------------- 扫描

let ticking = false

/**
 * 跑一轮判定。`force=true` 用于「立即检测」按钮：不受交易时段限制，
 * 也不因为行情不是当天的而跳过（方便休市时调规则）。
 */
export async function scan(force = false) {
  const enabled = rules.value.filter((r) => r.enabled)
  if (!enabled.length) {
    scanNote.value = '没有启用中的条件'
    return { rules: 0, checked: 0, fired: 0, skipped: 'no-rules' as const }
  }
  if (!isAdmin.value) {
    scanNote.value = '需要管理员登录'
    return { rules: enabled.length, checked: 0, fired: 0, skipped: 'guest' as const }
  }
  if (!force && phase.value !== 'open') {
    scanNote.value = phase.value === 'lunch' ? '午间休市' : '非交易时段'
    return { rules: enabled.length, checked: 0, fired: 0, skipped: 'window' as const }
  }
  if (!force && !holdsLease()) {
    scanNote.value = '其他标签页正在判定'
    return { rules: enabled.length, checked: 0, fired: 0, skipped: 'other-tab' as const }
  }
  if (ticking) return { rules: enabled.length, checked: 0, fired: 0, skipped: 'busy' as const }
  ticking = true
  scanning.value = true
  scanNote.value = ''
  let fired = 0
  let checked = 0
  try {
    const codes = [...new Set(enabled.map((r) => r.code))]
    const res = await api.watchlistQuote(codes)
    const quotes = (res.quotes || {}) as Record<string, Quote>

    // 休市日腾讯返回的是上一交易日的数据：`time` 不是今天就直接跳过，
    // 否则节假日一开盘（9:15）会给所有「涨幅 ≥ x%」的票补一遍提醒。
    const today = fmtDate(cnNow())
    const stamps = Object.values(quotes)
      .map((q) => String(q.time || '').slice(0, 8))
      .filter(Boolean)
    const fresh = stamps.length ? stamps.some((s) => s === today) : true
    if (!force && !fresh) {
      scanNote.value = '行情非当日（休市？）'
      return { rules: enabled.length, checked: 0, fired: 0, skipped: 'stale' as const }
    }

    const now = cnNow()
    const byCode = new Map<string, AlertRule[]>()
    for (const r of enabled) {
      const list = byCode.get(r.code) || []
      list.push(r)
      byCode.set(r.code, list)
    }

    for (const [code, list] of byCode) {
      const q = quotes[code]
      if (!q || q.price == null) continue
      checked += 1

      const evalMap = new Map<number, Evaluated>()
      for (const r of list) evalMap.set(r.id, await evaluate(r, q))

      // 全部满足（AND）：以 id 最小的那条规则承载「上次状态」与重复策略，
      // 事件描述里列出所有条件，避免一票同时弹出 N 条提醒。
      if (list.length > 1 && groupMode.value[code] === 'and') {
        const hits = list.map((r) => evalMap.get(r.id)?.hit)
        const allHit = hits.every((h) => h === true)
        const unknown = hits.some((h) => h == null)
        const anchor = list[0]
        for (const r of list.slice(1)) {
          const h = evalMap.get(r.id)?.hit
          if (h == null) continue
          const want = allHit ? 1 : 0
          if ((r.last_state ?? null) !== want) updateRule(r.id, { last_state: want })
        }
        if (unknown) continue
        const msg = list.map((r) => ruleLabel(r)).join(' + ')
        if (shouldFire(anchor, allHit, now)) {
          emit(anchor, `组合满足：${msg}`, q, now)
          updateRule(anchor.id, {
            last_fired_at: fmtDateTime(now),
            last_fired_price: q.price ?? null,
            last_state: 1,
          })
          fired += 1
        } else if ((anchor.last_state ?? null) !== (allHit ? 1 : 0)) {
          updateRule(anchor.id, { last_state: allHit ? 1 : 0 })
        }
        continue
      }

      for (const r of list) {
        const { hit, msg } = evalMap.get(r.id) || { hit: null, msg: '' }
        if (hit == null) continue

        // 双向穿线是瞬时事件：只看「这一侧 → 另一侧」那一次，首轮只记状态
        if (r.rule_type === 'ma_cross' && (r.direction || 'both') === 'both') {
          const side = hit ? 1 : 0
          if (r.last_state == null) {
            updateRule(r.id, { last_state: side })
            continue
          }
          if (side !== r.last_state) {
            emit(r, msg, q, now)
            updateRule(r.id, {
              last_fired_at: fmtDateTime(now),
              last_fired_price: q.price ?? null,
              last_state: side,
            })
            fired += 1
          }
          continue
        }

        if (shouldFire(r, hit, now)) {
          emit(r, msg, q, now)
          updateRule(r.id, {
            last_fired_at: fmtDateTime(now),
            last_fired_price: q.price ?? null,
            last_state: 1,
          })
          fired += 1
        } else if ((r.last_state ?? null) !== (hit ? 1 : 0)) {
          updateRule(r.id, { last_state: hit ? 1 : 0 })
        }
      }
    }

    lastScanAt.value = cnNow().getTime()
    if (!fired && !scanNote.value) scanNote.value = `已检查 ${checked} 只，无触发`
    return { rules: enabled.length, checked, fired, skipped: null }
  } catch (e: any) {
    scanNote.value = e?.message || '判定失败'
    return { rules: enabled.length, checked, fired, skipped: 'error' as const }
  } finally {
    ticking = false
    scanning.value = false
  }
}

let engineStarted = false
let timer: ReturnType<typeof setInterval> | null = null
let stopPhaseWatch: (() => void) | null = null

function startAlertTimer(): void {
  if (timer !== null) return
  timer = setInterval(() => {
    if (document.hidden || phase.value !== 'open') return
    void scan()
  }, TICK_MS)
}

function stopAlertTimer(): void {
  if (timer !== null) {
    clearInterval(timer)
    timer = null
  }
}

function onAlertVisibility(): void {
  if (document.hidden) {
    stopAlertTimer()
    return
  }
  if (phase.value === 'open') {
    startAlertTimer()
    void scan()
  }
}

/** App.vue 只调一次；重复调用无副作用 */
export function startAlertEngine(): void {
  if (engineStarted) return
  engineStarted = true
  // 音色列表是异步就绪的；提前绑定，等真的触发时不用再等 getVoices
  initVoices()
  // 跨标签页同步（同一浏览器两个窗口同时开着时，规则/记录别各写各的）
  window.addEventListener('storage', (e) => {
    if (e.key === RULES_KEY) rules.value = loadRules()
    else if (e.key === EVENTS_KEY) events.value = loadEvents()
    else if (e.key === SETTINGS_KEY) settings.value = loadSettings()
  })
  document.addEventListener('visibilitychange', onAlertVisibility)
  // 定时器由市场时钟 phase 驱动：仅 open 时段每 5s 扫描；午休/收盘停止，
  // 避免休市时空转；进入开盘时段自动恢复并立刻补一轮。
  stopPhaseWatch = watch(
    phase,
    (p) => {
      if (p === 'open') {
        startAlertTimer()
        if (!document.hidden) void scan()
      } else {
        stopAlertTimer()
        if (enabledRuleCount.value > 0) {
          scanNote.value = p === 'lunch' ? '午间休市' : '非交易时段'
        }
      }
    },
    { immediate: true },
  )
}

export function stopAlertEngine(): void {
  stopAlertTimer()
  if (stopPhaseWatch) {
    stopPhaseWatch()
    stopPhaseWatch = null
  }
  document.removeEventListener('visibilitychange', onAlertVisibility)
  engineStarted = false
}

export type { WatchlistQuote }