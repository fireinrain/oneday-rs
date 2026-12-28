<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type ChangeItem, type TelegraphItem, type YesterdayZtItem, type ZtPerfPoint } from '../api'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import EChart from '../components/EChart.vue'
import { usePoll } from '../composables/usePoll'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import {
  previewChange,
  saveSettings,
  settings as alertSettings,
  speakChange,
  speechSupported,
} from '../alerts/localAlerts'

const CHANGE_TYPES: Record<string, string> = {
  '8201': '火箭发射', '8202': '快速反弹', '8203': '加速下跌', '8204': '高台跳水',
  '8193': '大笔买入', '8194': '大笔卖出', '8205': '封涨停板', '8206': '封跌停板',
  '8207': '打开跌停板', '8208': '打开涨停板', '64': '有大买盘', '128': '有大卖盘',
  '8209': '竞价上涨', '8210': '竞价下跌', '8211': '高开5日线', '8212': '低开5日线',
  '8213': '向上缺口', '8214': '向下缺口', '8215': '60日新高', '8216': '60日新低',
  '8217': '60日大幅上涨', '8218': '60日大幅下跌',
}
const TG_TABS = [
  { key: 'important', label: '重要' },
  { key: 'all', label: '全部' },
  { key: 'company', label: '公告' },
]

// ---- 盘口异动 localStorage 缓存 ----
// 按类型分开存，收盘后仍可回看 9:25~15:00 的完整历史；次日 9:00（北京时间）自动清空。
const CH_CACHE_KEY = 'ffs-live-changes-v1'
const CH_CACHE_MAX = 1000 // 单类型上限，避免 localStorage 膨胀

interface ChCacheStore {
  session: string // YYYYMMDD，北京时间 <09:00 归属前一会话
  savedAt: number // 写入时间戳，24h TTL 兜底
  types: Record<string, { items: ChangeItem[]; updatedAt: number }>
}

function bjDate(): Date {
  const now = new Date()
  const utc = now.getTime() + now.getTimezoneOffset() * 60000
  return new Date(utc + 8 * 3600000)
}

function chSession(): string {
  const bj = bjDate()
  if (bj.getHours() < 9) bj.setDate(bj.getDate() - 1) // 9:00 前不切新会话
  const y = bj.getFullYear()
  const m = String(bj.getMonth() + 1).padStart(2, '0')
  const d = String(bj.getDate()).padStart(2, '0')
  return `${y}${m}${d}`
}

function readChCache(): ChCacheStore {
  const empty: ChCacheStore = { session: chSession(), savedAt: Date.now(), types: {} }
  try {
    const raw = localStorage.getItem(CH_CACHE_KEY)
    if (!raw) return empty
    const parsed = JSON.parse(raw) as Partial<ChCacheStore>
    const expired = typeof parsed.savedAt === 'number' && Date.now() - parsed.savedAt > 24 * 3600 * 1000
    if (expired || parsed.session !== empty.session || !parsed.types || typeof parsed.types !== 'object') {
      localStorage.removeItem(CH_CACHE_KEY)
      return empty
    }
    return {
      session: parsed.session,
      savedAt: typeof parsed.savedAt === 'number' ? parsed.savedAt : Date.now(),
      types: parsed.types as ChCacheStore['types'],
    }
  } catch {
    localStorage.removeItem(CH_CACHE_KEY)
    return empty
  }
}

function writeChCache(store: ChCacheStore): void {
  try {
    localStorage.setItem(CH_CACHE_KEY, JSON.stringify({ ...store, savedAt: Date.now() }))
  } catch {
    // localStorage 满了就静默失败，不影响实时展示
  }
}

function loadChType(type: string): ChangeItem[] {
  const store = readChCache()
  const items = store.types[type]?.items
  return Array.isArray(items) ? items : []
}

function saveChType(type: string, items: ChangeItem[]): void {
  const store = readChCache()
  // 只存后端字段，剔除 UI 临时态（flash）
  const clean = items.slice(0, CH_CACHE_MAX).map(({ code, name, time, pct, times }) => ({
    code, name, time, pct, times,
  }))
  store.types[type] = { items: clean, updatedAt: Date.now() }
  writeChCache(store)
}

const status = ref<'open' | 'lunch' | 'closed'>('closed')
const updatedAt = ref('')

// ---- 财联社电报 ----
const tgTab = ref('important')
const tgItems = ref<TelegraphItem[]>([])
const tgCursor = ref<string | null>(null)
const tgHasMore = ref(false)
const tgErr = ref('')
const tgLoading = ref(false)
const tgSeen = new Set<string>()
let tgFresh = true

// ---- 盘口异动 ----
const chType = ref('8201')
const chItems = ref<ChangeItem[]>([])
const chErr = ref('')
const chLoading = ref(false)
const chSeen = new Set<string>()
let chCacheSession = chSession()
/** 盘口异动搜索：只本地筛选已拉取的消息，不打接口 */
const chQuery = ref('')
/** 异动语音开关的提示语：开关状态共享 localAlerts.settings，这里只解释「两类播报怎么分」 */
const chVoiceNote = ref('')

// ---- 昨日涨停今日表现 ----
const yzDate = ref<string | null>(null)
const yzItems = ref<YesterdayZtItem[]>([])
const yzErr = ref('')
const yzLoading = ref(false)
const sortKey = ref<keyof YesterdayZtItem>('change_pct')
const sortDir = ref<'asc' | 'desc'>('desc')
const yzMode = ref<'today' | 'history'>('today')
const yzStats = ref<ZtPerfPoint[]>([])
const yzStatsLoading = ref(false)
const yzStatsErr = ref('')

const emModal = ref<{ code: string; name: string } | null>(null)
const klineModal = ref<{ code: string; name: string } | null>(null)

const statusLabel = computed(() => (status.value === 'open' ? '盘中' : status.value === 'lunch' ? '午休' : '已收盘'))
const statusClass = computed(() => status.value)

type ChSort = 'none' | 'desc' | 'asc'
const chSort = ref<ChSort>('none')
/** 次数排序：多→少 → 少→多 → 恢复时间序。同次数保持时间倒序（稳定排序） */
function toggleChSort() {
  chSort.value = chSort.value === 'none' ? 'desc' : chSort.value === 'desc' ? 'asc' : 'none'
}

/** 先按股票名/代码子串过滤，再按次数排序；空查询且未排序时直接复用原数组（零拷贝） */
const chRows = computed(() => {
  const q = chQuery.value.trim().toLowerCase()
  let rows = chItems.value
  if (q) rows = rows.filter((it) => it.name.toLowerCase().includes(q) || it.code.includes(q))
  if (chSort.value === 'none') return rows
  const dir = chSort.value === 'desc' ? -1 : 1
  return [...rows].sort((a, b) => (a.times - b.times) * dir)
})
/** 「新出」标在原始列表最新 3 条上，搜索/排序后不能按下标重算 */
const chNewKeys = computed(() => new Set(chItems.value.slice(0, 3).map((it) => `${it.time}_${it.code}`)))

async function refreshTelegraph(append = false) {
  tgLoading.value = true
  try {
    const r = await api.liveTelegraph(tgTab.value, append ? tgCursor.value ?? undefined : undefined)
    status.value = r.n as any
    const data = r.items || []
    const mapped = data.map((it) => {
      const isNew = !tgFresh && !tgSeen.has(it.id)
      if (!tgSeen.has(it.id)) tgSeen.add(it.id)
      return { ...it, flash: isNew }
    })
    tgItems.value = append ? [...tgItems.value, ...mapped] : mapped
    tgFresh = false
    tgCursor.value = r.cursor
    tgHasMore.value = !!r.has_more
    tgErr.value = ''
    updatedAt.value = new Date().toLocaleTimeString('zh-CN', { hour12: false })
    return true as const
  } catch (e: any) {
    tgErr.value = e?.message
    return false as const
  } finally {
    tgLoading.value = false
  }
}

async function refreshChanges() {
  chLoading.value = true
  try {
    // 跨过 9:00 会话边界时清空内存，避免把昨日历史写进新会话
    const sess = chSession()
    if (chCacheSession !== sess) {
      chCacheSession = sess
      chItems.value = []
      chSeen.clear()
    }
    const r = await api.liveChanges(chType.value, 1000)
    status.value = r.n as any
    const firstLoad = chItems.value.length === 0 && chSeen.size === 0
    const byKey = new Map<string, ChangeItem>()
    // 先铺底已有/缓存数据，再用本轮接口覆盖，保证 9:25~15:00 的历史不会被顶掉
    for (const it of chItems.value) byKey.set(`${it.time}_${it.code}`, { ...it, flash: false })
    const fresh: ChangeItem[] = []
    for (const it of r.items || []) {
      const key = `${it.time}_${it.code}`
      const isNew = !firstLoad && !chSeen.has(key)
      if (!chSeen.has(key)) chSeen.add(key)
      if (isNew) fresh.push(it)
      byKey.set(key, { ...it, flash: isNew })
    }
    const merged = [...byKey.values()]
      .sort((a, b) => b.time.localeCompare(a.time))
      .slice(0, CH_CACHE_MAX)
    chItems.value = merged
    saveChType(chType.value, merged)
    // 后端按时间倒序，fresh[0] 就是这一轮最新的一条。
    // 一轮只念一条：异动 5s 一刷，连着念既听不清也会把自选预警盖掉。
    // 首屏、切类型后的首刷（firstLoad）不播——那不是「新推送」，是历史列表。
    // 播报调度（开关/优先级/文案前缀）统一在 localAlerts.speakChange 里。
    if (fresh.length && status.value === 'open' && !document.hidden) {
      const it = fresh[0]
      const label = CHANGE_TYPES[chType.value] || r.type_name || '盘口异动'
      speakChange(it.name, `${label}，${fmtPct(it.pct, true)}，今日第 ${it.times} 次`)
    }
    chErr.value = ''
    updatedAt.value = new Date().toLocaleTimeString('zh-CN', { hour12: false })
    return true as const
  } catch (e: any) {
    chErr.value = e?.message
    return false as const
  } finally {
    chLoading.value = false
  }
}

async function refreshYesterday() {
  yzLoading.value = true
  try {
    const r = await api.liveYesterdayZt()
    status.value = r.n as any
    if (yzMode.value === 'today') {
      yzDate.value = r.date
      yzItems.value = r.items || []
    }
    yzErr.value = ''
    updatedAt.value = new Date().toLocaleTimeString('zh-CN', { hour12: false })
    return true as const
  } catch (e: any) {
    yzErr.value = e?.message
    return false as const
  } finally {
    yzLoading.value = false
  }
}

async function loadYzStats() {
  yzStatsLoading.value = true
  yzStatsErr.value = ''
  try {
    const r = await api.liveYesterdayZtStats(60)
    yzStats.value = r.series || []
  } catch (e: any) {
    yzStatsErr.value = e?.message
  } finally {
    yzStatsLoading.value = false
  }
}

async function switchYzMode(mode: 'today' | 'history') {
  if (yzMode.value === mode) return
  yzMode.value = mode
  if (mode === 'history') {
    if (!yzStats.value.length) await loadYzStats()
  } else {
    await refreshYesterday()
  }
}

function pickSeriesPoint(idx: number) {
  const pt = yzStats.value[idx]
  if (!pt) return
  yzDate.value = pt.date
  yzLoading.value = true
  api
    .liveYesterdayZtDetail(pt.date)
    .then((r) => {
      yzItems.value = r.items || []
      yzErr.value = ''
    })
    .catch((e: any) => {
      yzErr.value = e?.message
    })
    .finally(() => {
      yzLoading.value = false
    })
}

async function refreshAll() {
  await Promise.allSettled([refreshTelegraph(), refreshChanges(), refreshYesterday()])
  maybePoll()
}

// ---- 轮询管理（盘中 15s/5s/60s，收盘/隐藏自动停） ----
// 三个周期不同的独立轮询，每个都交给 usePoll：页面隐藏自动停、
// 恢复可见各自立刻补一次。原先这里是手写的 timers[] + 手写 visibilitychange，
// 与其它页面的行为各写各的，容易出现「这个页面忘了停」。
// immediate:false —— refreshAll() 已经在 onMounted 里把这三个都拉过一次，
// 让 usePoll 再首拉会重复打一遍接口。这里只接管后续轮询。
const pTelegraph = usePoll(refreshTelegraph, { interval: 15000, mode: 'interval', immediate: false })
const pChanges = usePoll(refreshChanges, { interval: 5000, mode: 'interval', immediate: false })
const pYesterday = usePoll(refreshYesterday, { interval: 60000, mode: 'interval', immediate: false })

function stopPolling() {
  pTelegraph.stop()
  pChanges.stop()
  pYesterday.stop()
}

function startPolling() {
  pTelegraph.start()
  pChanges.start()
  pYesterday.start()
}

function maybePoll() {
  if (status.value === 'closed') stopPolling()
  else if (!pChanges.running.value) startPolling()
}

async function switchTab(key: string) {
  if (key === tgTab.value) return
  tgTab.value = key
  tgItems.value = []
  tgSeen.clear()
  tgFresh = true
  tgCursor.value = null
  tgHasMore.value = false
  await refreshTelegraph()
}

async function loadMoreTg() {
  if (!tgHasMore.value || tgLoading.value) return
  await refreshTelegraph(true)
}

function switchType(type: string) {
  chType.value = type
  chQuery.value = '' // 换类型后旧关键词大概率匹配不到，清空免得列表看着像坏了
  chCacheSession = chSession()
  const cached = loadChType(type)
  chItems.value = cached.map((it) => ({ ...it, flash: false }))
  chSeen.clear()
  for (const it of cached) chSeen.add(`${it.time}_${it.code}`)
  refreshChanges()
}

function toggleChangeVoice(): void {
  const next = !alertSettings.value.changeVoice
  saveSettings({ changeVoice: next })
  chVoiceNote.value = next
    ? '已开启：盘中新异动会语音播报（以「盘口异动」开头），自选预警的播报不受影响'
    : '已关闭：盘口异动不再播报，自选预警照常'
  if (next) testChangeVoice() // 开了就念一句，省得用户以为开关没生效
}

function testChangeVoice(): void {
  const r = previewChange()
  if (!r.speech) {
    chVoiceNote.value = `试听失败：${r.reason}`
    return
  }
  const tail = alertSettings.value.changeVoice ? '' : '（开关关着，真实异动不会播）'
  chVoiceNote.value = `已试听：盘口异动，${r.sample.name}，${r.sample.message}${tail}`
}

function toggleSort(k: keyof YesterdayZtItem) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else {
    sortKey.value = k
    sortDir.value = 'desc'
  }
}

const yzRows = computed(() => {
  const k = sortKey.value
  const dir = sortDir.value === 'desc' ? -1 : 1
  return [...yzItems.value].sort((a, b) => {
    const va = a[k] as number | null | undefined
    const vb = b[k] as number | null | undefined
    const na = va == null
    const nb = vb == null
    if (na && nb) return 0
    if (na) return 1
    if (nb) return -1
    return va! < vb! ? -dir : va! > vb! ? dir : 0
  })
})

const stats = computed(() => {
  const items = yzItems.value
  const n = items.length
  if (!n) return { count: 0, red: null, promote: null, gap: null, amp: null }
  const c = (f: (it: YesterdayZtItem) => boolean) => items.filter(f).length
  const avg = (f: (it: YesterdayZtItem) => number | null) => {
    const v = items.map(f).filter((x): x is number => x != null)
    return v.length ? v.reduce((s, x) => s + x, 0) / v.length : null
  }
  return {
    count: n,
    red: (c((i) => (i.change_pct ?? 0) > 0) / n) * 100,
    promote: (c((i) => (i.change_pct ?? 0) >= 9.8) / n) * 100,
    gap: (c((i) => (i.open_ratio ?? 0) > 0) / n) * 100,
    amp: avg((i) => i.amplitude),
  }
})

const pctCls = (v: number | null | undefined) => (v == null ? '' : v > 0 ? 'up' : v < 0 ? 'down' : '')
const fmtPct = (v: number | null | undefined, plus = false) =>
  v == null ? '—' : `${plus && v > 0 ? '+' : ''}${Number(v.toFixed(2))}%`
const fmtAmt = (v: number | null | undefined) =>
  v == null ? '-' : v >= 1e8 ? (v / 1e8).toFixed(2) + '亿' : (v / 1e4).toFixed(0) + '万'
const fmtTime = (t: string) => (t && t.length >= 4 ? `${t.slice(0, 2)}:${t.slice(2, 4)}:${t.slice(4, 6)}` : t || '--:--')

const shortDate = (d: string) => (d && d.length === 8 ? `${d.slice(4, 6)}/${d.slice(6, 8)}` : d)

// ---- 自选切换 ----
// 走共享 composable：按 code 记状态，盘口异动里同代码的多条记录会同步（详见 composable 注释）。
const wl = useWatchlistToggle()

const chartOption = computed(() => {
  const s = yzStats.value
  const dates = s.map((p) => shortDate(p.date))
  const promote = s.map((p) => p.promote_pct)
  const redRest = s.map((p) => Math.max(0, +(p.red_pct - p.promote_pct).toFixed(1)))
  const bigLoss = s.map((p) => p.n ? +((p.big_loss / p.n) * 100).toFixed(1) : 0)
  const greenRest = s.map((p, i) =>
    Math.max(0, +(100 - p.red_pct - bigLoss[i]).toFixed(1)))
  const { accent, green, red, gold, muted, text } = {
    accent: '#58a6ff', green: '#3fb950', red: '#f85149', gold: '#d29922',
    muted: '#8b949e', text: '#e8eaed',
  }
  return {
    color: [accent, green, red, muted],
    tooltip: {
      trigger: 'axis',
      formatter(p: any[]) {
        const i = p[0]?.dataIndex ?? 0
        const row = s[i]
        const hd = p.map((q) => q.marker + q.seriesName + ' ' + q.value).join('<br>')
        return `<b>${row ? row.date : ''}</b>  ${row ? row.n + ' 只' : ''}<br>` + hd
      },
    },
    legend: { data: ['晋级', '红盘', '大面', '平绿'], textStyle: { color: muted }, top: 0 },
    grid: { left: 42, right: 46, top: 30, bottom: 56 },
    xAxis: {
      type: 'category', data: dates,
      axisLabel: { color: muted, fontSize: 11 },
      axisLine: { lineStyle: { color: muted } },
    },
    yAxis: [
      { type: 'value', max: 100, axisLabel: { color: muted, formatter: '{value}%' }, splitLine: { lineStyle: { color: '#21262d' } } },
      { type: 'value', max: 100, position: 'right', axisLabel: { color: gold, formatter: '{value}%' }, splitLine: { show: false } },
    ],
    series: [
      { name: '晋级', type: 'bar', stack: 't', data: promote, itemStyle: { color: accent } },
      { name: '红盘', type: 'bar', stack: 't', data: redRest, itemStyle: { color: red } },
      { name: '大面', type: 'bar', stack: 't', data: bigLoss, itemStyle: { color: green } },
      { name: '平绿', type: 'bar', stack: 't', data: greenRest, itemStyle: { color: muted } },
      {
        name: '晋级率', type: 'line', yAxisIndex: 1, data: promote,
        symbol: 'circle', symbolSize: 5, lineStyle: { color: gold, width: 2 }, itemStyle: { color: gold },
      },
    ],
  }
})

onMounted(async () => {
  // 先从 localStorage 恢复当日会话缓存，再拉接口合并，保证收盘后能看到 9:25~15:00 全历史
  chCacheSession = chSession()
  const cached = loadChType(chType.value)
  if (cached.length) {
    chItems.value = cached.map((it) => ({ ...it, flash: false }))
    chSeen.clear()
    for (const it of cached) chSeen.add(`${it.time}_${it.code}`)
  }
  await refreshAll() // 里面已含 maybePoll()，不要再调一次
})
</script>

<template>
  <div>
    <div class="flex between center wrap">
      <div>
        <h1 class="page-title">盘面动态</h1>
        <div class="page-sub">财联社电报 · 东财盘口异动 · 昨日涨停今日表现，盘中每 15s 自动刷新</div>
      </div>
      <div class="flex center" style="gap: 12px">
        <span class="muted" style="font-size: 12px">
          最后更新 <b>{{ updatedAt || '—' }}</b>
        </span>
        <span class="status-dot" :class="statusClass"></span>
        <span class="status-text" :class="statusClass">{{ statusLabel }}</span>
        <button class="ghost" @click="refreshAll">手动刷新</button>
      </div>
    </div>

    <div class="live-grid">
      <div class="panel">
        <div class="flex between center">
          <h3>财联社电报</h3>
          <div class="tabbar">
            <a
              v-for="t in TG_TABS"
              :key="t.key"
              :class="{ on: tgTab === t.key }"
              @click="switchTab(t.key)"
            >{{ t.label }}</a>
          </div>
        </div>
        <div class="scroll-block tg">
          <div v-if="tgErr.trim()" class="block-err">电报：{{ tgErr }}</div>
          <div
            v-for="it in tgItems"
            :key="it.id"
            class="tg-item"
            :class="{ flash: (it as any).flash }"
          >
            <div class="flex between">
              <span class="tg-time muted">{{ it.time }}</span>
              <span v-if="tgTab === 'important'" class="pill accent">重要</span>
            </div>
            <div class="tg-text" :class="{ 'has-title': it.title }">{{ it.title || it.content }}</div>
            <div v-if="it.title && it.title !== it.content" class="tg-text muted">{{ it.content }}</div>
          </div>
          <div v-if="!tgLoading && !tgErr && !tgItems.length" class="empty">暂无电报</div>
          <button v-if="tgHasMore" class="ghost load-more" :disabled="tgLoading" @click="loadMoreTg">
            {{ tgLoading ? '加载中…' : '加载更早电报' }}
          </button>
        </div>
      </div>

      <div class="panel">
        <div class="flex between center wrap" style="gap: 8px">
          <div class="flex center" style="gap: 10px">
            <h3>盘口异动</h3>
            <div class="ch-search">
              <input
                v-model="chQuery"
                placeholder="搜索股票名 / 代码"
                title="本地筛选当前异动消息，不重新请求"
              />
              <button v-if="chQuery" class="ch-search-clear" title="清空搜索" @click="chQuery = ''">×</button>
            </div>
          </div>
          <div class="flex center" style="gap: 6px">
            <button
              class="ghost ch-voice-btn"
              :class="{ on: alertSettings.changeVoice }"
              :disabled="!speechSupported"
              :title="speechSupported ? '独立开关：仅盘口异动新推送时播报，与自选预警分开' : '当前浏览器不支持语音合成'"
              @click="toggleChangeVoice"
            >
              {{ !speechSupported ? '🔇 不支持语音' : alertSettings.changeVoice ? '🔊 异动播报开' : '🔇 异动播报关' }}
            </button>
            <button
              v-if="speechSupported"
              class="ghost ch-voice-btn"
              title="试听异动播报（不受开关限制）"
              @click="testChangeVoice"
            >▶ 试听</button>
          </div>
        </div>
        <div v-if="chVoiceNote" class="muted ch-voice-note">{{ chVoiceNote }}</div>
        <div class="toolbar" style="margin: 0">
          <label class="field">
            <span>类型</span>
            <select v-model="chType" @change="switchType(chType)">
              <option v-for="(label, key) in CHANGE_TYPES" :key="key" :value="key">{{ label }}</option>
            </select>
          </label>
        </div>
        <div class="scroll-block">
          <div v-if="chErr.trim()" class="block-err">异动：{{ chErr }}</div>
          <div class="ch-item ch-head">
            <span class="muted">时间</span>
            <span class="muted">股票</span>
            <span></span>
            <span class="muted" style="text-align: right">涨幅</span>
            <button
              class="ch-sort-head"
              :class="{ on: chSort !== 'none' }"
              :title="chSort === 'none' ? '点击按次数从多到少' : chSort === 'desc' ? '当前从多到少，点击切换从少到多' : '当前从少到多，点击恢复时间序'"
              @click="toggleChSort"
            >次数<span class="ch-sort-arrow">{{ chSort === 'desc' ? '▼' : chSort === 'asc' ? '▲' : '↕' }}</span></button>
            <span></span>
          </div>
          <div
            v-for="it in chRows"
            :key="it.time + '_' + it.code"
            class="ch-item"
            :class="{ flash: (it as any).flash }"
          >
            <span class="muted" style="font-variant-numeric: tabular-nums">{{ fmtTime(it.time) }}</span>
            <a class="accent ch-name" style="cursor: pointer" @click="emModal = { code: it.code, name: it.name }">
              {{ it.name }}
            </a>
            <span class="ch-flag">
              <span v-if="chNewKeys.has(it.time + '_' + it.code)" class="pill gold" style="font-size: 11px">新出</span>
            </span>
            <span class="ch-pct" :class="pctCls(it.pct)">{{ fmtPct(it.pct, true) }}</span>
            <span class="ch-times" :title="`${it.name} 今日${CHANGE_TYPES[chType] || '盘口异动'}第 ${it.times} 次（9:00 重置）`">
              第 {{ it.times }} 次
            </span>
            <button
              class="ghost wl-mini"
              :class="{ on: wl.isAdded(it.code) }"
              :disabled="wl.isPending(it.code)"
              :title="wl.isAdded(it.code) ? '再点一次移出自选（同代码其它异动记录同步）' : '加入自选观察'"
              @click.stop="wl.toggle(it.code, it.name)"
            >{{ wl.labelFor(it.code) }}</button>
          </div>
          <div v-if="!chLoading && !chErr && !chRows.length" class="empty">
            {{ chQuery.trim() ? '没有匹配的异动消息' : '该类型今日无异动' }}
          </div>
        </div>
      </div>
    </div>

    <div class="panel">
      <div class="flex between center wrap">
        <h3>
          昨日涨停今日表现
          <span class="tag">{{ yzDate || '—' }} · 共 {{ yzItems.length }} 只</span>
        </h3>
        <div class="tabbar">
          <a :class="{ on: yzMode === 'today' }" @click="switchYzMode('today')">今日</a>
          <a :class="{ on: yzMode === 'history' }" @click="switchYzMode('history')">历史走势</a>
        </div>
      </div>
      <div v-if="yzMode === 'history'" class="hist">
        <EChart v-if="!yzStatsErr" :option="chartOption" height="260px" @click="(p) => p?.dataIndex != null && pickSeriesPoint(p.dataIndex)" />
        <div v-else-if="yzStatsLoading" class="empty">历史统计加载中…</div>
        <div v-else class="block-err">历史统计：{{ yzStatsErr }}</div>
        <div class="muted hist-tip">
          点击图中任意交易日期，下方表格联动查看当天明细。大面 = 当天跌 ≥5%。
        </div>
      </div>
      <div v-if="yzErr.trim()" class="block-err">昨涨停：{{ yzErr }}</div>
      <div v-else class="metric-row">
        <div class="metric">
          <div class="label">昨日涨停</div>
          <div class="value gold">{{ stats.count }}</div>
        </div>
        <div class="metric">
          <div class="label">红盘率</div>
          <div class="value" :class="(stats.red ?? 0) > 50 ? 'up' : 'down'">{{ (stats.red ?? 0).toFixed(1) }}%</div>
        </div>
        <div class="metric">
          <div class="label">晋级率</div>
          <div class="value accent">{{ (stats.promote ?? 0).toFixed(1) }}%</div>
        </div>
        <div class="metric">
          <div class="label">高开率</div>
          <div class="value" :class="(stats.gap ?? 0) > 50 ? 'up' : 'down'">{{ (stats.gap ?? 0).toFixed(1) }}%</div>
        </div>
        <div class="metric">
          <div class="label">平均振幅</div>
          <div class="value">{{ stats.amp == null ? '—' : stats.amp.toFixed(2) + '%' }}</div>
        </div>
      </div>

      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>代码</th>
              <th>名称</th>
              <th class="sortable" @click="toggleSort('yesterday_cont')">昨连板{{ sortKey === 'yesterday_cont' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th class="sortable" @click="toggleSort('change_pct')">今涨幅{{ sortKey === 'change_pct' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th class="sortable" @click="toggleSort('open_ratio')">高开比{{ sortKey === 'open_ratio' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th class="sortable" @click="toggleSort('amplitude')">振幅{{ sortKey === 'amplitude' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th class="sortable" @click="toggleSort('turnover_rate')">换手%{{ sortKey === 'turnover_rate' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th>成交额</th>
              <th class="sortable" @click="toggleSort('zt_days')">近期涨停{{ sortKey === 'zt_days' ? (sortDir === 'desc' ? '▼' : '▲') : '' }}</th>
              <th>行业</th>
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="it in yzRows"
              :key="it.code"
              style="cursor: pointer"
              @click="emModal = { code: it.code, name: it.name }"
            >
              <td>
              <a class="accent" style="cursor: pointer" @click.stop="klineModal = { code: it.code, name: it.name }">{{ it.code }}</a>
            </td>
            <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: it.code, name: it.name }">{{ it.name }}</a></td>
              <td><span class="pill" :class="(it.yesterday_cont ?? 1) >= 3 ? 'gold' : ''">{{ it.yesterday_cont ?? 1 }}板</span></td>
              <td>
                <span v-if="(it.change_pct ?? 0) >= 9.8" class="pill gold">晋级</span>
                <span class="up" :class="pctCls(it.change_pct)">{{ fmtPct(it.change_pct, true) }}</span>
              </td>
              <td :class="pctCls(it.open_ratio)">{{ fmtPct(it.open_ratio, true) }}</td>
              <td>{{ fmtPct(it.amplitude) }}</td>
              <td>{{ it.turnover_rate ?? '—' }}</td>
              <td>{{ fmtAmt(it.amount) }}</td>
              <td class="muted">{{ it.zt_count ?? '—' }}天{{ it.zt_days ?? '' }}次</td>
              <td class="muted">{{ it.sector || '-' }}</td>
              <td>
                <button
                  class="ghost wl-mini"
                  :class="{ on: wl.isAdded(it.code) }"
                  :disabled="wl.isPending(it.code)"
                  :title="wl.isAdded(it.code) ? '再点一次移出自选' : '加入自选观察'"
                  @click.stop="wl.toggle(it.code, it.name)"
                >{{ wl.labelFor(it.code) }}</button>
              </td>
            </tr>
            <tr v-if="!yzErr && !yzItems.length">
              <td colspan="11" class="empty" style="padding: 30px">暂无可交易日数据</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>

    <KlineModal v-if="klineModal" :code="klineModal.code" :name="klineModal.name" @close="klineModal = null" />
    <EmChartModal :show="!!emModal" :code="emModal?.code ?? ''" :name="emModal?.name" @close="emModal = null" />
  </div>
</template>

<style scoped>
/* 与竞价/曾涨停/每日复盘页的「加自选」按钮同款（ghost wl-mini），别在这里另起一套样式 */
.wl-mini {
  font-size: 11px;
  padding: 2px 8px;
  white-space: nowrap;
}
.wl-mini:disabled {
  opacity: 0.5;
  cursor: default;
}
/* 已在自选：按钮保持可点（再点即移除），只换配色提示当前状态 */
.wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.live-grid {
  display: grid;
  grid-template-columns: 1.4fr 1fr;
  gap: 16px;
  margin-bottom: 16px;
}
@media (max-width: 900px) {
  .live-grid { grid-template-columns: 1fr; }
}
.hist {
  margin-top: 6px;
  padding: 4px;
  border: 1px dashed var(--border, #30363d);
  border-radius: 8px;
}
.hist-tip {
  font-size: 12px;
  margin-top: 2px;
  padding: 0 4px;
}
.scroll-block {
  margin-top: 10px;
  max-height: 560px;
  overflow-y: auto;
}
.scroll-block.tg { max-height: 470px; }
.tabbar a {
  margin-left: 14px;
  font-size: 13px;
  color: var(--muted);
  cursor: pointer;
}
.tabbar a.on { color: var(--accent); font-weight: 600; }
/* 异动语音开关：与自选预警共用音色，但开关独立，别让人以为改这里会影响预警 */
.ch-voice-btn {
  padding: 4px 9px;
  font-size: 12px;
  border-radius: 6px;
  cursor: pointer;
}
.ch-voice-btn.on { border-color: var(--accent); color: var(--accent); }
.ch-voice-btn:disabled { opacity: 0.5; cursor: not-allowed; }
.ch-voice-note { font-size: 11px; padding: 6px 2px 0; line-height: 1.5; }
/* 标题右侧的本地搜索框：只筛当前已拉取的异动，不额外打接口 */
.ch-search { position: relative; display: flex; align-items: center; }
.ch-search input {
  width: 150px;
  background: var(--bg);
  color: var(--text);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 5px 24px 5px 9px;
  font-size: 12px;
  font-family: inherit;
  outline: none;
}
.ch-search input:focus { border-color: var(--accent); }
.ch-search-clear {
  position: absolute;
  right: 4px;
  top: 50%;
  transform: translateY(-50%);
  border: 0;
  background: transparent;
  color: var(--muted);
  font-size: 16px;
  line-height: 1;
  padding: 0 4px;
  cursor: pointer;
}
.ch-search-clear:hover { color: var(--text); }
@media (max-width: 560px) {
  .ch-search input { width: 120px; }
  .ch-item { grid-template-columns: 54px minmax(0, 1fr) 30px 50px 46px 58px; gap: 5px; }
}
.tg-item { padding: 8px 0; border-bottom: 1px dashed var(--border, #30363d); }
.flash { animation: flashbg 2.5s ease-out; }
@keyframes flashbg {
  0% { background: rgba(88, 166, 255, 0.28); }
  100% { background: transparent; }
}
.tg-time { font-variant-numeric: tabular-nums; }
.tg-text {
  margin-top: 3px;
  font-size: 13px;
  line-height: 1.55;
  display: -webkit-box;
  -webkit-line-clamp: 4;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.tg-text.has-title { font-weight: 600; color: var(--accent); }
/* 列头与数据行共用同一套栅格，点「次数」才能真正按列排序 */
.ch-item {
  display: grid;
  grid-template-columns: 68px minmax(0, 1fr) 40px 62px 52px 64px;
  align-items: center;
  gap: 8px;
  padding: 7px 0;
  font-size: 13px;
  border-bottom: 1px dashed var(--border, #30363d);
}
.ch-head {
  position: sticky;
  top: 0;
  z-index: 1;
  padding: 6px 0;
  background: var(--panel);
  font-size: 11px;
  border-bottom: 1px solid var(--border, #30363d);
}
.ch-name { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.ch-flag { display: flex; justify-content: center; }
.ch-pct {
  font-variant-numeric: tabular-nums;
  text-align: right;
}
/* 次数紧跟涨幅：今日该类型第几次，窄屏也不换行 */
.ch-times {
  text-align: right;
  font-size: 12px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}
.ch-sort-head {
  border: 0;
  background: transparent;
  color: var(--muted);
  font-family: inherit;
  font-size: 11px;
  text-align: right;
  padding: 0;
  cursor: pointer;
  white-space: nowrap;
}
.ch-sort-head:hover, .ch-sort-head.on { color: var(--accent); }
.ch-sort-arrow { margin-left: 2px; }
.load-more { width: 100%; margin-top: 10px; }
.block-err {
  margin: 10px 0;
  padding: 10px 12px;
  border: 1px solid #f85149;
  border-radius: 6px;
  color: #f85149;
  background: color-mix(in srgb, #f85149 8%, transparent);
  font-size: 13px;
}
.status-dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  display: inline-block;
}
.status-dot.open { background: #3fb950; box-shadow: 0 0 6px #3fb950; }
.status-dot.lunch { background: #d29922; }
.status-dot.closed { background: #8b949e; }
.status-text.open { color: #3fb950; }
.status-text.lunch { color: #d29922; }
</style>