// 全站共享的 A 股市场时钟：统一维护交易时段 phase 与交易日状态。
//
// 之前 App.vue 每 5 分钟轮询 /api/trading-day，各页面又各自用接口返回的
// market_status 决定轮询间隔；收盘后很多实时接口仍在 5s/60s 空转。
// 现在统一由这里维护唯一状态，页面/useMarketPoll 只读 phase：
// - 交易日 09:15-11:30 / 13:00-15:00 => open
// - 交易日 11:30-13:00 => lunch
// - 其余时间或非交易日 => closed
// - 只在登录、页面恢复可见/聚焦、跨日与时段边界变化时刷新交易日，不固定 5 分钟轮询。
import { ref } from 'vue'
import { http } from '../api'

export type MarketPhase = 'open' | 'lunch' | 'closed'

export const phase = ref<MarketPhase>('closed')
const isTradingDay = ref<boolean | null>(null)
const todayKey = ref('')

const REFRESH_MIN_MS = 60_000
const TICK_MS = 1000

const partsFmt = new Intl.DateTimeFormat('en-CA', {
  timeZone: 'Asia/Shanghai',
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
})

function cnNowParts(): { date: string; hm: number } {
  const parts = partsFmt.formatToParts(new Date())
  const pick = (t: Intl.DateTimeFormatPartTypes) => parts.find((p) => p.type === t)?.value ?? ''
  const date = `${pick('year')}${pick('month')}${pick('day')}`
  const hm = Number(`${pick('hour')}${pick('minute')}`)
  return { date, hm }
}

function phaseOf(day: boolean | null, hm: number): MarketPhase {
  if (day !== true) return 'closed'
  if ((hm >= 915 && hm < 1130) || (hm >= 1300 && hm < 1500)) return 'open'
  if (hm >= 1130 && hm < 1300) return 'lunch'
  return 'closed'
}

let started = false
let timer: ReturnType<typeof setInterval> | null = null
let listenersAttached = false
let generation = 0
let lastFetchAt = 0
let fetchInFlight = false
let retryTimer: ReturnType<typeof setTimeout> | null = null

function clearRetry() {
  if (retryTimer !== null) {
    clearTimeout(retryTimer)
    retryTimer = null
  }
}

function scheduleRetry() {
  clearRetry()
  if (!started || document.hidden) return
  retryTimer = setTimeout(() => {
    retryTimer = null
    if (!started || document.hidden) return
    void refreshTradingDay(true)
  }, REFRESH_MIN_MS)
}

function applyPhase() {
  const { date, hm } = cnNowParts()
  if (date !== todayKey.value) todayKey.value = date
  const next = phaseOf(isTradingDay.value, hm)
  if (next !== phase.value) phase.value = next
}

async function refreshTradingDay(force = false): Promise<void> {
  if (fetchInFlight) return
  if (!force && Date.now() - lastFetchAt < REFRESH_MIN_MS) return
  const gen = generation
  fetchInFlight = true
  try {
    const res = await http.get('/api/trading-day')
    if (gen !== generation) return
    const data = res.data
    if (typeof data?.is_trading_day === 'boolean') {
      isTradingDay.value = data.is_trading_day
    }
    lastFetchAt = Date.now()
    clearRetry()
  } catch {
    // 网络失败保留旧状态，并按 60s 节流重试（不可一直卡在 closed）。
    if (gen === generation) scheduleRetry()
  } finally {
    if (gen === generation) {
      fetchInFlight = false
      applyPhase()
    }
  }
}

function onTick() {
  const { date, hm } = cnNowParts()
  const dayChanged = date !== todayKey.value
  todayKey.value = date
  if (dayChanged && started) {
    lastFetchAt = 0
    void refreshTradingDay(true)
  }
  const next = phaseOf(isTradingDay.value, hm)
  if (next !== phase.value) phase.value = next
}

function startTimer() {
  if (timer !== null) return
  timer = setInterval(onTick, TICK_MS)
}

function stopTimer() {
  if (timer !== null) {
    clearInterval(timer)
    timer = null
  }
}

function onVisibility() {
  if (!started) return
  if (document.hidden) {
    stopTimer()
    clearRetry()
    return
  }
  startTimer()
  applyPhase()
  if (Date.now() - lastFetchAt >= REFRESH_MIN_MS) void refreshTradingDay(true)
}

function onFocus() {
  if (!started || document.hidden) return
  applyPhase()
  if (Date.now() - lastFetchAt >= REFRESH_MIN_MS) void refreshTradingDay(true)
}

function attachListeners() {
  if (listenersAttached) return
  listenersAttached = true
  document.addEventListener('visibilitychange', onVisibility)
  window.addEventListener('focus', onFocus)
  window.addEventListener('online', onFocus)
}

function detachListeners() {
  if (!listenersAttached) return
  listenersAttached = false
  document.removeEventListener('visibilitychange', onVisibility)
  window.removeEventListener('focus', onFocus)
  window.removeEventListener('online', onFocus)
}

export function startMarketClock(): void {
  if (started) return
  started = true
  generation += 1
  applyPhase()
  startTimer()
  attachListeners()
  void refreshTradingDay(true)
}

export function stopMarketClock(): void {
  if (!started && !listenersAttached && timer === null) return
  started = false
  generation += 1
  stopTimer()
  clearRetry()
  detachListeners()
  fetchInFlight = false
  lastFetchAt = 0
  isTradingDay.value = null
  todayKey.value = ''
  phase.value = 'closed'
}

export function useMarketClock() {
  return { phase, isTradingDay, todayKey, refresh: refreshTradingDay }
}
