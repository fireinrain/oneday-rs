<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import {
  api,
  type FFRow,
  type FFHistory,
  type FFRealtime,
  type CcybWeightRow,
  type MarketAmountRow,
  type FfRankPoint,
  type MarketSentimentResp,
  type MarketSentimentPoint,
} from '../api'
import EChart from '../components/EChart.vue'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import { isAdmin } from '../auth'
import { usePalette } from '../theme'
import { usePoll } from '../composables/usePoll'
import { useLatest } from '../composables/useLatest'
import { marketTrendAlert, trendNoteOf, clearTrendNotes, type TrendPing } from '../alerts/localAlerts'
import { curveSlope, slopeFalling, slopeStrength } from '../alerts/slope'

const c = usePalette()

const dates = ref<string[]>([])
const date = ref('')
const biz = ref<'industry' | 'concept'>('industry')
const win = ref(1)
const rows = ref<FFRow[]>([])
// 各自的并发守卫：一个看板一次历史，互不影响
const boardReq = useLatest()
const histReq = useLatest()
const history = ref<FFHistory | null>(null)
const loading = ref(false)
const fetching = ref(false)
const err = ref('')
const selCode = ref('')
const selName = ref('')
const histDays = ref(120)

const cybRows = ref<CcybWeightRow[]>([])
const cybAsof = ref('09-30')
const cybErr = ref('')
const cybLoading = ref(false)
const marketRows = ref<MarketAmountRow[]>([])
const marketTopRatio = ref<number | null>(null)
const marketErr = ref('')
// 榜单可能来自东财 / 新浪 / 本地快照，时效性差别很大，必须在界面上说明
const marketSource = ref('')
const marketLoading = ref(false)

// 与热榜/自选一致：点名称弹东财行情（EmChartModal），点代码弹本项目自绘日K（KlineModal）。
const showKline = ref<{ code: string; name: string } | null>(null)
const emModal = ref<{ code: string; name: string } | null>(null)

function openEmChart(code: string, name = '') {
  emModal.value = { code, name }
}

function openSelfKline(code: string, name: string) {
  showKline.value = { code, name }
}

// ---------------------------------------------------------------- 榜单历史趋势
// 双击行 → 看这只票「什么时候进榜、在榜上待了多久、名次怎么变」。
// 数据来自落库的 ff_amount_top / ff_cyb_weight，不是用今天的成分重算的。
const histRank = ref<{ board: 'amount' | 'cyb'; code: string; name: string } | null>(null)
const histRankRows = ref<FfRankPoint[]>([])
const histRankLoading = ref(false)
const histRankErr = ref('')
const histRankReq = useLatest()

async function openRankHistory(board: 'amount' | 'cyb', code: string, name: string) {
  histRank.value = { board, code, name }
  histRankRows.value = []
  histRankErr.value = ''
  histRankLoading.value = true
  const ticket = histRankReq.begin()
  try {
    const r = await api.ffRankHistory(board, code, 120)
    if (!histRankReq.isCurrent(ticket)) return
    histRankRows.value = r.rows || []
    if (r.error) histRankErr.value = r.error
  } catch (e: any) {
    if (!histRankReq.isCurrent(ticket)) return
    histRankErr.value = e?.message
  } finally {
    if (histRankReq.isCurrent(ticket)) histRankLoading.value = false
  }
}

const histRankOption = computed(() => {
  const pts = histRankRows.value
  const isCyb = histRank.value?.board === 'cyb'
  const xs = pts.map((p) => p.date.slice(4, 6) + '-' + p.date.slice(6, 8))
  const ranks = pts.map((p) => p.rank)
  const values = pts.map((p) => {
    if (isCyb) return p.weight ?? null
    return p.amount == null ? null : +(p.amount / 1e8).toFixed(2)
  })
  return {
    backgroundColor: 'transparent',
    animation: false,
    tooltip: {
      trigger: 'axis',
      formatter: (ps: any[]) => {
        const i = ps[0]?.dataIndex ?? 0
        const p = pts[i]
        if (!p) return ''
        const v = isCyb
          ? p.weight == null ? '—' : p.weight.toFixed(2) + '%'
          : p.amount == null ? '—' : (p.amount / 1e8).toFixed(2) + '亿'
        return `<b>${p.date}</b><br/>名次：${p.rank ?? '—'}<br/>${isCyb ? '权重' : '成交额'}：${v}`
      },
    },
    grid: { left: 48, right: 56, top: 24, bottom: 28 },
    xAxis: {
      type: 'category',
      data: xs,
      axisLine: { lineStyle: { color: c.axis } },
      axisLabel: { color: c.text, fontSize: 10 },
    },
    yAxis: [
      {
        type: 'value',
        name: '名次',
        inverse: true, // 名次越小越好 → 1 在顶部
        minInterval: 1,
        axisLabel: { color: c.text, fontSize: 10 },
        splitLine: { lineStyle: { color: c.split } },
      },
      {
        type: 'value',
        name: isCyb ? '权重%' : '成交额(亿)',
        axisLabel: { color: c.text, fontSize: 10 },
        splitLine: { show: false },
      },
    ],
    series: [
      {
        type: 'line',
        name: '名次',
        data: ranks,
        yAxisIndex: 0,
        smooth: true,
        symbolSize: 5,
        lineStyle: { width: 2 },
        itemStyle: { color: c.accent },
      },
      {
        type: 'bar',
        name: isCyb ? '权重' : '成交额',
        data: values,
        yAxisIndex: 1,
        itemStyle: { color: c.up, opacity: 0.35 },
      },
    ],
  }
})

const WINS = [1, 5, 10, 20, 30, 60, 120]

const winLabel = (w: number) => (w === 1 ? '当日' : `${w}日累计`)

// ---------------------------------------------------------------- 整榜历史
// 与上面的「单票历史曲线」是两种问题：那个回答「这只票怎么变」，
// 这个回答「那天榜上都有谁」。数据同源（ff_amount_top / ff_cyb_weight），
// 所以只能看到日更落库过的交易日，且只有当天真的进榜的票。
const rankHist = ref<{ board: 'amount' | 'cyb' } | null>(null)
const rankHistDays = ref<string[]>([])
const rankHistDate = ref('')
const rankHistRows = ref<FfRankPoint[]>([])
const rankHistLoading = ref(false)
const rankHistErr = ref('')
const rankHistReq = useLatest()

const fmtDay = (d: string) => (d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}` : d)

async function openRankHist(board: 'amount' | 'cyb') {
  rankHist.value = { board }
  rankHistDays.value = []
  rankHistRows.value = []
  rankHistErr.value = ''
  try {
    rankHistDays.value = await api.ffRankDays(board)
  } catch (e: any) {
    rankHistErr.value = e?.message
    return
  }
  if (!rankHistDays.value.length) return
  // 接口按日期升序返回，默认看最近一天
  await loadRankHist(rankHistDays.value[rankHistDays.value.length - 1])
}

async function loadRankHist(date: string) {
  if (!rankHist.value || !date) return
  rankHistDate.value = date
  const ticket = rankHistReq.begin()
  rankHistLoading.value = true
  rankHistErr.value = ''
  try {
    const r = await api.ffRankByDate(rankHist.value.board, date)
    if (!rankHistReq.isCurrent(ticket)) return
    rankHistRows.value = r.rows || []
    if (r.error) rankHistErr.value = r.error
  } catch (e: any) {
    if (!rankHistReq.isCurrent(ticket)) return
    rankHistRows.value = []
    rankHistErr.value = e?.message
  } finally {
    if (rankHistReq.isCurrent(ticket)) rankHistLoading.value = false
  }
}

async function loadCyb() {
  cybLoading.value = true
  cybErr.value = ''
  try {
    const res = await api.ffCybWeightTop(12)
    cybRows.value = res.rows || []
    cybAsof.value = res.asof || '09-30'
    if (res.error) cybErr.value = res.error
  } catch (e: any) {
    cybErr.value = e?.message
  } finally {
    cybLoading.value = false
  }
}

async function loadMarketAmount() {
  marketLoading.value = true
  marketErr.value = ''
  try {
    const res = await api.ffMarketAmountTop(20)
    marketRows.value = res.rows || []
    marketTopRatio.value = res.top_ratio ?? null
    marketSource.value = res.source || ''
    if (res.error) marketErr.value = res.error
  } catch (e: any) {
    marketErr.value = e?.message
  } finally {
    marketLoading.value = false
  }
}

const marketSourceLabel = computed(
  () => ({ eastmoney: '东财', sina: '新浪', snapshot: '本地快照' } as Record<string, string>)[marketSource.value] || '',
)

async function loadAll() {
  loading.value = true
  err.value = ''
  try {
    dates.value = await api.ffDates()
    if (dates.value.length) date.value = dates.value[dates.value.length - 1]
    if (date.value) await loadBoard()
    else rows.value = []
    if (selCode.value) await loadHistory()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    loading.value = false
  }
  void loadCyb()
  void loadMarketAmount()
}

async function loadBoard() {
  if (!date.value) return
  // 换日期/板块/窗口时快速连点会有并发请求，先发后到会覆盖新结果。
  const ticket = boardReq.begin()
  loading.value = true
  try {
    const b = await api.ffBoard(date.value, biz.value, win.value)
    if (!boardReq.isCurrent(ticket)) return
    rows.value = b.rows
    if (selCode.value) {
      const hit = b.rows.find((r) => r.code === selCode.value)
      if (hit) selName.value = hit.name
    }
  } catch (e: any) {
    if (!boardReq.isCurrent(ticket)) return
    rows.value = []
    err.value = e?.message
  } finally {
    if (boardReq.isCurrent(ticket)) loading.value = false
  }
}

async function fetchNow() {
  fetching.value = true
  try {
    await api.ffFetch()
    await loadAll()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    fetching.value = false
  }
}

async function selectRow(r: FFRow) {
  if (selCode.value === r.code) {
    selCode.value = ''
    history.value = null
    return
  }
  selCode.value = r.code
  selName.value = r.name
  history.value = null
  await loadHistory()
}

async function loadHistory() {
  if (!selCode.value) return
  const ticket = histReq.begin()
  try {
    const h = await api.ffHistory(selCode.value, biz.value, histDays.value)
    if (!histReq.isCurrent(ticket)) return
    history.value = h
  } catch {
    if (histReq.isCurrent(ticket)) history.value = null
  }
}

watch([biz, win], () => loadBoard())
watch(histDays, () => loadHistory())

onMounted(() => {
  loadAll()
  // 盘中每分钟刷新一次成交额排行，权重变动较少用较慢频率
  usePoll(loadMarketAmount, { interval: 60000, mode: 'timeout' })
  usePoll(loadCyb, { interval: 300000, mode: 'timeout' })
})

const rt = ref<FFRealtime | null>(null)
const rtErr = ref('')

const rtStatus = computed(() => rt.value?.market_status ?? 'closed')
const rtStatusLabel = computed(() => (rtStatus.value === 'open' ? '交易中' : rtStatus.value === 'lunch' ? '午休' : '已收盘'))
const rtTime = computed(() => {
  const rows = rt.value?.rows || []
  return rows.length ? rows[rows.length - 1].time.replace('-', '/') : ''
})

function rtInterval() {
  if (rtStatus.value === 'open') return 10000
  if (rtStatus.value === 'lunch') return 30000
  return 60000
}

async function loadRealtime() {
  try {
    rt.value = await api.ffRealtime()
    rtErr.value = ''
    checkFundTrend()
  } catch (e: any) {
    rtErr.value = e?.message
  }
}

// ---------------------------------------------------------------- 资金走势报警
// 主力 / 大单净流入曲线「最新一段」明显下坡 → 文字 + 语音提醒「主力出逃，注意风险」。
// 斜率算法见 alerts/slope.ts：尾部 6 点加权线性回归 + 残差噪声校验，
// 避免 1 分钟级别的抖动把报警刷成噪声。休市/停更数据（曲线不动）直接跳过。
const FUND_TREND_LINES = [
  { field: 'main' as const, key: 'fund:main', name: '主力净流入' },
  { field: 'large' as const, key: 'fund:large', name: '大单净流入' },
]

const fundTrendNote = computed(() => trendNoteOf('fund'))

onBeforeUnmount(() => clearTrendNotes(FUND_TREND_LINES.map((l) => l.key)))

function checkFundTrend() {
  if (rtStatus.value !== 'open') return
  const rows = rt.value?.rows || []
  if (rows.length < 4) return
  const times = rows.map((r) => r.time.slice(11, 16))
  const pings: TrendPing[] = []
  for (const line of FUND_TREND_LINES) {
    const vals = rows.map((r) => r[line.field])
    const s = curveSlope(vals, times, { window: 5 })
    const falling = slopeFalling(s)
    if (falling) {
      const strength = slopeStrength(s.norm)
      const delta = s.delta / 1e8
      pings.push({
        key: line.key,
        name: line.name,
        falling: true,
        strength,
        value: s.last == null ? null : +(s.last / 1e8).toFixed(2),
        detail: `近 ${s.n} 分钟${delta >= 0 ? '增加' : '回落'} ${delta.toFixed(2)} 亿`,
      })
    } else {
      pings.push({ key: line.key, name: line.name, falling: false, strength: 0, value: null, detail: '' })
    }
  }
  marketTrendAlert('fund', pings)
}

// 动态间隔（盘中快、收盘慢）必须用递归 setTimeout，setInterval 改不了周期；
// usePoll 顺带把「页面隐藏停轮询」也做了。
usePoll(loadRealtime, { interval: rtInterval, mode: 'timeout' })

// ---------------------------------------------------------------- 市场情绪指数
// 数据源：AShareHub 公开页内嵌的 sent_idx（J 值日序列），后端抓取并缓存 10 分钟。
// 风格照搬源站：J≥80 红(亢奋)、≤20 绿(恐慌)、其余黄；100/0 两条虚线为极端阈值。
const SENT_PERIODS = [
  { key: '7D', n: 7 },
  { key: '1M', n: 22 },
  { key: '3M', n: 66 },
  { key: '6M', n: 128 },
  { key: '1Y', n: 250 },
] as const
type SentPeriod = (typeof SENT_PERIODS)[number]['key']

const sent = ref<MarketSentimentResp | null>(null)
const sentErr = ref('')
const sentPeriod = ref<SentPeriod>('6M')

async function loadSentiment() {
  try {
    sent.value = await api.marketSentiment()
    sentErr.value = sent.value.error || ''
  } catch (e: any) {
    sentErr.value = e?.message || '市场情绪指数加载失败'
  }
}

// 日序列一天才更新一次，慢轮询即可（页面恢复可见会立刻补一次）
usePoll(loadSentiment, { interval: 600000, mode: 'timeout' })

const sentPoints = computed<MarketSentimentPoint[]>(() => {
  const all = sent.value?.points || []
  const n = SENT_PERIODS.find((p) => p.key === sentPeriod.value)?.n ?? all.length
  return all.slice(-n)
})
const sentLast = computed<number | null>(() => {
  const pts = sentPoints.value
  return pts.length ? pts[pts.length - 1].j : null
})
const sentValText = computed(() => (sentLast.value == null ? '—' : sentLast.value.toFixed(1)))
const sentZoneColor = (j: number) => (j >= 80 ? c.up : j <= 20 ? c.down : c.gold)
const sentValColor = computed(() => (sentLast.value == null ? c.text : sentZoneColor(sentLast.value)))
// 源站只在 J≥100 / ≤0 时打「亢奋 / 恐慌」标签，平时留空
const sentTagText = computed(() => {
  const j = sentLast.value
  return j == null ? '' : j >= 100 ? '亢奋' : j <= 0 ? '恐慌' : ''
})
const sentTagColor = computed(() => (sentLast.value != null && sentLast.value <= 0 ? c.down : c.up))

const sentOption = computed(() => ({
  backgroundColor: 'transparent',
  grid: { left: 8, right: 16, top: 18, bottom: 22, containLabel: true },
  tooltip: {
    trigger: 'axis',
    backgroundColor: c.tooltipBg,
    borderColor: c.line,
    textStyle: { color: c.text },
    formatter: (ps: any[]) => {
      const p = ps?.[0]
      if (!p) return ''
      return `${p.axisValue}<br/>J: <b>${Number(p.data).toFixed(1)}</b>`
    },
  },
  visualMap: {
    show: false,
    type: 'continuous',
    min: 0,
    max: 100,
    dimension: 1,
    inRange: { color: [c.down, c.gold, c.up] },
  },
  xAxis: {
    type: 'category',
    data: sentPoints.value.map((p) => p.date),
    boundaryGap: false,
    axisLine: { lineStyle: { color: c.line } },
    axisTick: { show: false },
    axisLabel: { color: c.text, fontSize: 11, hideOverlap: true },
  },
  yAxis: {
    type: 'value',
    scale: true,
    splitLine: { lineStyle: { color: c.split, type: 'dashed' } },
    axisLabel: { color: c.text, fontSize: 11 },
  },
  series: [{
    type: 'line',
    data: sentPoints.value.map((p) => p.j),
    smooth: true,
    showSymbol: false,
    lineStyle: { width: 2 },
    markLine: {
      symbol: 'none',
      silent: true,
      data: [
        { yAxis: 100, lineStyle: { color: c.up, type: 'dashed', opacity: 0.5 }, label: { color: c.up, fontSize: 10, formatter: '100 亢奋' } },
        { yAxis: 0, lineStyle: { color: c.down, type: 'dashed', opacity: 0.5 }, label: { color: c.down, fontSize: 10, formatter: '0 恐慌' } },
      ],
    },
  }],
}))

const rtOption = computed(() => {
  const rows = rt.value?.rows || []
  const xs = rows.map((r) => r.time.slice(11, 16))
  const yi = (v: number | null) => (v == null ? null : +(v / 1e8).toFixed(2))
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
      formatter: (ps: any[]) => {
        const row = rows[ps[0]?.dataIndex]
        if (!row) return ''
        const item = (color: string, name: string, v: number | null) =>
          `<span style="display:inline-block;margin-right:6px;border-radius:50%;width:10px;height:10px;background:${color}"></span>${name}: <b>${v == null ? '—' : (+(v / 1e8)).toFixed(2) + ' 亿'}</b>`
        const lines = [`<div style="margin-bottom:6px;font-weight:600">${row.time}</div>`]
        lines.push(item(c.up, '主力净流入', row.main))
        lines.push(item(c.accent, '超大单净流入', row.super))
        lines.push(item(c.gold, '大单净流入', row.large))
        lines.push(item(c.purple, '中单净流入', row.mid))
        lines.push(item(c.down, '小单净流入', row.small))
        return lines.join('<br/>')
      },
    },
    legend: { data: ['主力净流入', '超大单净流入', '大单净流入', '中单净流入', '小单净流入'], textStyle: { color: c.text }, top: 0 },
    grid: { left: 8, right: 58, top: 42, bottom: 24, containLabel: true },
    xAxis: {
      type: 'category',
      data: xs,
      boundaryGap: false,
      axisLine: { lineStyle: { color: c.line } },
      axisTick: { show: false },
      axisLabel: { color: c.text, interval: (i: number) => i % 30 === 0 },
    },
    yAxis: {
      type: 'value',
      splitLine: { lineStyle: { color: c.split } },
      // 系列数据已换算为「亿」，纵轴直接按亿显示，避免再次除以 1e8 变成 0亿/-0亿
      axisLabel: {
        color: c.text,
        formatter: (v: number) => {
          const n = Math.abs(v) < 0.05 ? 0 : v
          return `${Math.abs(n) >= 100 ? n.toFixed(0) : n.toFixed(1)}亿`
        },
      },
    },
    series: [
      {
        name: '主力净流入',
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: rows.map((r) => yi(r.main)),
        lineStyle: { color: c.up, width: 2 },
        areaStyle: { color: c.up, opacity: 0.12 },
        markLine: { symbol: 'none', silent: true, data: [{ yAxis: 0 }], lineStyle: { color: c.split, type: 'dashed' } },
      },
      {
        name: '超大单净流入',
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: rows.map((r) => yi(r.super)),
        lineStyle: { color: c.accent, width: 1.5, type: 'dashed' },
      },
      {
        name: '大单净流入',
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: rows.map((r) => yi(r.large)),
        lineStyle: { color: c.gold, width: 1.4 },
      },
      {
        name: '中单净流入',
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: rows.map((r) => yi(r.mid)),
        lineStyle: { color: c.purple, width: 1.2 },
      },
      {
        name: '小单净流入',
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: rows.map((r) => yi(r.small)),
        lineStyle: { color: c.down, width: 1.2, type: 'dotted' },
      },
    ],
  }
})

const fmtY = (v: number | null | undefined) => {
  if (v == null || Number.isNaN(v)) return '—'
  const yi = v / 1e8
  if (Math.abs(yi) >= 10000) return (yi / 1e4).toFixed(2) + '万亿'
  return yi.toFixed(1) + '亿'
}
const fmtYShort = (v: number | null | undefined) => {
  if (v == null || Number.isNaN(v)) return '—'
  const yi = v / 1e8
  if (Math.abs(yi) >= 10000) return (yi / 1e4).toFixed(2) + '万亿'
  return yi.toFixed(1) + '亿'
}

const inflowRows = computed(() => rows.value.filter((r) => (r.net_sum ?? 0) >= 0))
const outflowRows = computed(() => rows.value.filter((r) => (r.net_sum ?? 0) < 0))

const stats = computed(() => {
  const rs = [...rows.value].filter((r) => r.net_sum != null)
  if (!rs.length) return null
  const topIn = rs.reduce((a, b) => ((b.net_sum ?? -Infinity) > (a.net_sum ?? -Infinity) ? b : a))
  const topOut = rs.reduce((a, b) => ((b.net_sum ?? Infinity) < (a.net_sum ?? Infinity) ? b : a))
  return { inN: inflowRows.value.length, outN: outflowRows.value.length, topIn, topOut }
})

type SortKey = 'name' | 'pct' | 'net_sum' | 'main_ratio'
const sortKey = ref<SortKey>('net_sum')
const sortDir = ref<'asc' | 'desc'>('desc')
function toggleSort(k: SortKey) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else {
    sortKey.value = k
    sortDir.value = k === 'name' ? 'asc' : 'desc'
  }
}
const sortedRows = computed(() => {
  const rs = [...rows.value]
  const k = sortKey.value
  const dir = sortDir.value === 'desc' ? -1 : 1
  rs.sort((a, b) => {
    const va = a[k]
    const vb = b[k]
    const na = va == null
    const nb = vb == null
    if (na && nb) return 0
    if (na) return 1
    if (nb) return -1
    if (k === 'name') return String(va).localeCompare(String(vb))
    return ((va as number) - (vb as number)) * dir
  })
  return rs
})

const topBarOption = computed(() => {
  const pool = [...rows.value].filter((r) => r.net_sum != null)
  const top = [...pool].sort((a, b) => (b.net_sum ?? 0) - (a.net_sum ?? 0)).slice(0, 10)
  const bottom = [...pool].sort((a, b) => (a.net_sum ?? 0) - (b.net_sum ?? 0)).slice(0, 10)
  const data = [...top, ...bottom]
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'item',
      formatter: (p: any) => `${p.name}: 主力${winLabel(win.value)} ${fmtY(data[p.dataIndex]?.net_sum)}`,
    },
    grid: { left: 92, right: 40, top: 8, bottom: 10 },
xAxis: {
      type: 'value',
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: {
        color: c.text,
        formatter: (v: number) => (v >= 1000 ? (v / 1000).toFixed(1) + '千亿' : v.toFixed(0) + '亿'),
      },
    },
    yAxis: {
      type: 'category',
      data: data.map((r) => r.name),
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text },
    },
    series: [
      {
        type: 'bar',
        data: data.map((r) => ({
          value: (r.net_sum ?? 0) / 1e8,
          itemStyle: { color: (r.net_sum ?? 0) >= 0 ? c.up : c.down, borderRadius: [0, 4, 4, 0] },
        })),
        barWidth: '60%',
        label: { show: true, position: 'right', color: c.text, formatter: (p: any) => p.value.toFixed(1) + '亿' },
      },
    ],
  }
})

const histOption = computed(() => {
  const hs = history.value?.rows || []
  const xs = hs.map((h) => h.date.slice(4))
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
      formatter: (ps: any[]) =>
        ps
          .map((p: any) =>
            p.seriesName === '主力净流入(亿)'
              ? `${p.marker}${p.seriesName}: ${p.value == null ? '—' : p.value.toFixed(1)} 亿`
              : `${p.marker}${p.seriesName}: ${p.value == null ? '—' : p.value.toFixed(2)} %`,
          )
          .join('<br/>'),
    },
    legend: { data: ['主力净流入(亿)', '涨跌幅%'], textStyle: { color: c.text }, top: 0 },
    grid: [
      { left: 62, right: 55, top: 34, height: '34%' },
      { left: 62, right: 55, top: '58%', height: '30%' },
    ],
    axisPointer: { link: [{ xAxisIndex: 'all' }] },
    xAxis: [
      {
        type: 'category',
        gridIndex: 0,
        data: xs,
        axisLine: { lineStyle: { color: c.line } },
        axisLabel: { show: false },
      },
      {
        type: 'category',
        gridIndex: 1,
        data: xs,
        axisLine: { lineStyle: { color: c.line } },
        axisLabel: { color: c.text },
      },
    ],
yAxis: [
      {
        gridIndex: 0,
        type: 'value',
        splitLine: { lineStyle: { color: c.split } },
        axisLabel: { color: c.text, formatter: (v: number) => v.toFixed(0) + '亿' },
        name: '主力(亿)',
        nameTextStyle: { color: c.text },
      },
      {
        gridIndex: 1,
        type: 'value',
        splitLine: { show: false },
        axisLabel: { color: c.text },
        name: '涨跌%',
        nameTextStyle: { color: c.text },
      },
    ],
    dataZoom: [{ type: 'inside', xAxisIndex: [0, 1] }],
    series: [
      {
        name: '主力净流入(亿)',
        type: 'bar',
        xAxisIndex: 0,
        yAxisIndex: 0,
        data: hs.map((h) => (h.main_net == null ? null : +(h.main_net / 1e8).toFixed(2))),
        itemStyle: {
          color: (p: any) => (p.value >= 0 ? c.up : c.down),
          borderRadius: [3, 3, 0, 0],
        },
      },
      {
        name: '涨跌幅%',
        type: 'line',
        xAxisIndex: 1,
        yAxisIndex: 1,
        smooth: true,
        symbolSize: 5,
        connectNulls: true,
        data: hs.map((h) => h.pct),
        lineStyle: { color: c.accent, width: 2 },
        itemStyle: { color: c.accent },
      },
    ],
  }
})
</script>

<template>
  <div>
    <div class="flex between center wrap">
      <div>
        <h1 class="page-title">资金流向</h1>
        <div class="page-sub">板块主力净流入 · 行业/概念板块 · 当日 / 5·10·20·30·60 日累计</div>
      </div>
      <div class="toolbar" style="margin: 0">
        <label class="field date-field">
          <span>交易日</span>
          <TradeDatePicker v-model="date" :dates="dates" latest @change="loadBoard" />
        </label>
        <div class="seg" style="display: inline-flex; gap: 4px; align-items: center; border: 1px solid var(--border); border-radius: 8px; padding: 3px">
          <button class="ghost" :class="{ on: biz === 'industry' }" @click="biz = 'industry'" style="padding: 2px 8px">行业板块</button>
          <button class="ghost" :class="{ on: biz === 'concept' }" @click="biz = 'concept'" style="padding: 2px 8px">概念板块</button>
        </div>
        <button v-if="isAdmin" class="ghost" @click="fetchNow" :disabled="fetching"><span v-if="fetching" class="spin" />抓取最新</button>
      </div>
    </div>

    <div class="panel mb16">
      <div class="flex between center wrap" style="margin-bottom: 4px">
        <h3 style="margin: 0">
          大盘实时资金流向
          <span class="tag">沪深两市 · 主力/超大单/大单/中单/小单 净流入曲线</span>
        </h3>
        <div style="display: flex; gap: 10px; align-items: center; font-size: 12px">
          <span v-if="rt" class="muted">更新至 {{ rtTime }}</span>
          <span v-if="rt" class="tag" :class="'status-' + rtStatus">{{ rtStatusLabel }}</span>
          <span v-if="rtErr" class="up" style="font-size: 12px">{{ rtErr }}</span>
        </div>
      </div>
      <div v-if="fundTrendNote.trim()" class="trend-banner down">
        {{ fundTrendNote }}
      </div>
      <EChart v-if="rt && rt.rows.length" :option="rtOption" height="320px" />
      <p v-else class="muted" style="padding: 10px 0 4px; font-size: 13px">
        当前暂无分时数据（非交易时段或数据源未返回）。
      </p>
    </div>

    <!-- 市场情绪指数：完整移植 AShareHub 公开页的 J 值曲线（数据来自其页面） -->
    <div class="panel mb16 sentiment-panel">
      <h3 style="margin: 0 0 4px">
        市场情绪指数
        <span class="tag">AShareHub · J 值越高越亢奋，越低越恐慌</span>
      </h3>
      <p class="sentiment-desc">
        衡量 A 股整体情绪的冷热：读数越高越亢奋（警惕过热），越低越恐慌（往往超跌）；可用于捕捉情绪极端与潜在拐点。
      </p>
      <div class="sentiment-card">
        <div class="sentiment-head">
          <div class="sentiment-value">
            <span class="sentiment-val" :style="{ color: sentValColor }">{{ sentValText }}</span>
            <span class="sentiment-tag" :style="{ color: sentTagColor }">{{ sentTagText }}</span>
          </div>
          <div class="sentiment-periods">
            <button
              v-for="p in SENT_PERIODS"
              :key="p.key"
              class="sentiment-period"
              :class="{ on: sentPeriod === p.key }"
              @click="sentPeriod = p.key"
            >{{ p.key }}</button>
          </div>
        </div>
        <EChart v-if="sentPoints.length" :option="sentOption" height="360px" />
        <p v-else class="muted" style="padding: 24px 0; font-size: 13px; text-align: center">
          {{ sentErr || '市场情绪指数加载中…' }}
        </p>
        <div v-if="sent?.as_of" class="sentiment-foot muted">
          数据截至 {{ sent.as_of }}
          <span v-if="sent.stale"> · 数据源暂不可用，显示缓存</span>
          · 来源：<a href="https://asharehub.com/zh/market" target="_blank" rel="noopener">AShareHub</a>
        </div>
      </div>
    </div>

    <div class="flex wrap mb16" style="gap: 6px; margin-top: 12px">
      <button
        v-for="w in WINS"
        :key="w"
        class="pill-btn"
        :class="{ on: win === w }"
        @click="win = w"
      >
        {{ w === 1 ? '当日' : `${w} 日` }}
      </button>
      <span class="muted" style="margin-left: 8px; font-size: 12px">
        {{ winLabel(win) }}口径
        <template v-if="win > 10">· 需连续累积 {{ win }} 个交易日数据</template>
      </span>
    </div>

    <div v-if="err.trim()" class="panel mb16" style="border-color: #f85149; padding: 10px 14px; font-size: 13px">
      <span class="up">提示：</span>{{ err }}
    </div>

    <div v-if="loading" class="empty"><span class="spin" />加载中…</div>

    <template v-if="!loading">
      <div v-if="stats" class="metric-row mb16">
        <div class="metric">
          <div class="label">主力净流入板块</div>
          <div class="value up">{{ stats.inN }} / {{ rows.length }}</div>
        </div>
        <div class="metric">
          <div class="label">主力净流出板块</div>
          <div class="value down">{{ stats.outN }} / {{ rows.length }}</div>
        </div>
        <div class="metric">
          <div class="label">流入居首</div>
          <div class="value up" style="font-size: 15px">{{ stats.topIn.name }}</div>
          <div class="muted" style="font-size: 12px">{{ fmtY(stats.topIn.net_sum) }}</div>
        </div>
        <div class="metric">
          <div class="label">流出居首</div>
          <div class="value down" style="font-size: 15px">{{ stats.topOut.name }}</div>
          <div class="muted" style="font-size: 12px">{{ fmtY(stats.topOut.net_sum) }}</div>
        </div>
      </div>

      <div v-if="!rows.length" class="panel mb16">
        <p class="muted">该交易日暂无板块资金数据。请点击上方「抓取最新」下载本日收盘板块资金流（东财 push2delay），此后每个交易日收盘后抓取一次，5/10/20/30/60 日累计将随积累自动启用。</p>
      </div>

      <div v-if="rows.length" class="grid mb16" style="grid-template-columns: 1.6fr 1fr">
        <div class="panel">
          <h3>
            {{ biz === 'industry' ? '行业板块' : '概念板块' }}排名
            <span class="tag" v-if="selCode">{{ date }}</span>
          </h3>
          <div class="table-wrap" style="max-height: 560px">
            <table>
              <thead>
                <tr>
                  <th class="sortable" @click="toggleSort('name')">板块</th>
                  <th class="sortable" @click="toggleSort('net_sum')">主力净额{{ sortKey === 'net_sum' ? (sortDir === 'desc' ? ' ▼' : ' ▲') : '' }}</th>
                  <th class="sortable" @click="toggleSort('net_sum')">主力占比%</th>
                  <th class="sortable" @click="toggleSort('pct')">涨跌幅%</th>
                  <th>超大单(当日)</th>
                  <th>大单(当日)</th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="r in sortedRows"
                  :key="r.code"
                  class="clickable-row"
                  :class="{ sel: selCode === r.code }"
                  @click="selectRow(r)"
                >
                  <td>
                    {{ r.name }}
                    <span v-if="biz === 'industry'" class="muted" style="font-size: 11px">({{ r.code.slice(2) }})</span>
                  </td>
                  <td :class="(r.net_sum ?? 0) >= 0 ? 'up' : 'down'">
                    {{ fmtY(r.net_sum) }}
                    <span v-if="win > 1" class="muted" style="font-size: 11px">{{ r.days ?? '' }}</span>
                  </td>
                  <td :class="(r.net_sum ?? 0) >= 0 ? 'up' : 'down'">{{ r.main_ratio == null ? '—' : r.main_ratio.toFixed(1) }}</td>
                  <td :class="(r.pct ?? 0) >= 0 ? 'up' : 'down'">{{ r.pct?.toFixed?.(2) ?? '—' }}</td>
                  <td :class="(r.super_net ?? 0) >= 0 ? 'up' : 'down'">{{ fmtYShort(r.super_net) }}</td>
                  <td :class="(r.big_net ?? 0) >= 0 ? 'up' : 'down'">{{ fmtYShort(r.big_net) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>

        <div class="panel">
          <h3>主力净流入 TOP10 / 净流出 TOP10 <span class="tag">{{ winLabel(win) }}</span></h3>
          <EChart :option="topBarOption" height="480px" />
        </div>
      </div>

      <div v-if="history" class="panel">
        <h3>
          {{ history.name }} 资金历史
          <span class="tag">{{ biz === 'industry' ? '行业板块' : '概念板块' }} · 主力净流入柱 / 涨跌幅线</span>
        </h3>
        <div style="margin-bottom: 8px; display: flex; gap: 6px">
          <button v-for="d in [30, 60, 120]" :key="d" class="pill-btn" :class="{ on: histDays === d }" @click="histDays = d">{{ d }}日</button>
        </div>
        <EChart :option="histOption" height="400px" />
      </div>

      <div class="grid mb16" style="grid-template-columns: 1fr 1.6fr; gap: 16px">
        <div class="panel">
          <div class="flex between center">
            <h3 style="margin: 0">创业板权重 TOP12 <span class="tag">实时跟踪创业板核心权重表现</span></h3>
            <div class="flex center" style="gap: 8px">
              <span class="muted" style="font-size: 12px">权重（截至{{ cybAsof }}）</span>
              <button class="pill-btn" title="按日期回看历史榜单" @click="openRankHist('cyb')">历史</button>
            </div>
          </div>
          <div v-if="cybErr" class="muted" style="font-size: 12px; margin-top: 4px">{{ cybErr }}</div>
          <div class="table-wrap" style="margin-top: 8px">
            <table>
              <thead>
                <tr>
                  <th>名称</th>
                  <th>行业</th>
                  <th>权重（截至{{ cybAsof }}）</th>
                  <th>涨跌幅</th>
                  <th>成交额</th>
                  <th>总市值</th>
                </tr>
              </thead>
              <tbody>
                <tr v-if="cybLoading && !cybRows.length">
                  <td colspan="6" class="muted">加载中…</td>
                </tr>
                <tr v-for="r in cybRows" :key="r.code" @dblclick="openRankHistory('cyb', r.code, r.name)" title="双击看历史名次变化">
                  <td>
                    <span class="link" @click.stop="openEmChart(r.code, r.name)">{{ r.name }}</span>
                    <span class="muted"> · </span>
                    <span class="code-link" @click.stop="openSelfKline(r.code, r.name)">{{ r.code }}</span>
                  </td>
                  <td class="muted">{{ r.industry || '-' }}</td>
                  <td>{{ r.weight_str }}</td>
                  <td :class="(r.pct ?? 0) >= 0 ? 'up' : 'down'">{{ r.pct == null ? '—' : (r.pct >= 0 ? '+' : '') + r.pct.toFixed(2) + '%' }}</td>
                  <td>{{ r.amount_yi == null ? '—' : r.amount_yi.toFixed(2) + '亿' }}</td>
                  <td>{{ r.total_mv == null ? '—' : (r.total_mv / 1e8).toFixed(0) + '亿' }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>

        <div class="panel">
          <div class="flex between center">
            <h3 style="margin: 0">全市场成交额 TOP20</h3>
            <div class="flex center" style="gap: 8px">
              <span class="muted" style="font-size: 12px">
                TOP20 成交额占比 {{ marketTopRatio == null ? '—' : marketTopRatio.toFixed(1) + '%' }}
                · {{ rtStatus === 'open' ? '盘中数据' : '收盘数据' }}
                <template v-if="marketSource">· {{ marketSourceLabel }}</template>
              </span>
              <button class="pill-btn" title="按日期回看历史榜单" @click="openRankHist('amount')">历史</button>
            </div>
          </div>
          <div v-if="marketErr" class="muted" style="font-size: 12px; margin-top: 4px">{{ marketErr }}</div>
          <div class="table-wrap" style="margin-top: 8px; max-height: 460px">
            <table>
              <thead>
                <tr>
                  <th>#</th>
                  <th>名称</th>
                  <th>现价</th>
                  <th>涨跌%</th>
                  <th>成交额</th>
                  <th>总市值</th>
                  <th>行业</th>
                </tr>
              </thead>
              <tbody>
                <tr v-if="marketLoading && !marketRows.length">
                  <td colspan="7" class="muted">加载中…</td>
                </tr>
                <tr v-for="r in marketRows" :key="r.code" @dblclick="openRankHistory('amount', r.code, r.name)" title="双击看历史名次变化">
                  <td class="rank-cell">
                    {{ r.rank }}
                    <span v-if="r.is_new" class="rank-new">新</span>
                    <span v-else-if="r.rank_delta != null && r.rank_delta !== 0" :class="r.rank_delta > 0 ? 'up' : 'down'">
                      {{ r.rank_delta > 0 ? '▲' + r.rank_delta : '▼' + Math.abs(r.rank_delta) }}
                    </span>
                    <span v-else class="muted">—</span>
                  </td>
                  <td>
                    <span class="link" @click.stop="openEmChart(r.code, r.name)">{{ r.name }}</span>
                    <span class="muted"> · </span>
                    <span class="code-link" @click.stop="openSelfKline(r.code, r.name)">{{ r.code }}</span>
                  </td>
                  <td>{{ r.price == null ? '—' : r.price.toFixed(2) }}</td>
                  <td :class="(r.pct ?? 0) >= 0 ? 'up' : 'down'">{{ r.pct == null ? '—' : (r.pct >= 0 ? '+' : '') + r.pct.toFixed(2) + '%' }}</td>
                  <td>{{ r.amount_yi == null ? '—' : r.amount_yi.toFixed(2) + '亿' }}</td>
                  <td>{{ r.total_mv == null ? '—' : (r.total_mv / 1e8 >= 10000 ? (r.total_mv / 1e12).toFixed(2) + '万亿' : (r.total_mv / 1e8).toFixed(1) + '亿') }}</td>
                  <td class="muted">{{ r.industry || '-' }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </div>

    </template>
  </div>
  <KlineModal v-if="showKline" :code="showKline.code" :name="showKline.name" @close="showKline = null" />

  <EmChartModal v-if="emModal" :code="emModal.code" :name="emModal.name" @close="emModal = null" />

  <div v-if="histRank" class="kline-modal" @click.self="histRank = null">
    <div class="kline-box" style="width: min(880px, 94vw)">
      <div class="flex between center mb16">
        <h3 style="margin: 0">
          {{ histRank.name }} <span class="muted">{{ histRank.code }}</span> · 历史名次
          <span class="muted" style="font-size: 12px; margin-left: 8px">
            {{ histRank.board === 'cyb' ? '创业板权重榜' : '全市场成交额榜' }}（名次越小越好）
          </span>
        </h3>
        <button class="ghost" @click="histRank = null">关闭</button>
      </div>
      <div v-if="histRankLoading" class="empty"><span class="spin" />加载中…</div>
      <div v-else-if="!histRankRows.length" class="empty">
        暂无历史记录{{ histRankErr ? '：' + histRankErr : '' }}<br />
        <span class="muted" style="font-size: 12px">
          榜单每天 15:25 日更落库一次；某天没进榜就不会有那天的行。
        </span>
      </div>
      <template v-else>
        <EChart :option="histRankOption" height="min(380px, 52vh)" />
        <p class="muted" style="font-size: 11px; margin-top: 8px">
          共 {{ histRankRows.length }} 个交易日有记录 · 最近 {{ histRankRows[histRankRows.length - 1]?.date }}
        </p>
      </template>
    </div>
  </div>

  <div v-if="rankHist" class="kline-modal" @click.self="rankHist = null">
    <div class="kline-box" style="width: min(720px, 94vw)">
      <div class="flex between center mb16">
        <h3 style="margin: 0">
          {{ rankHist.board === 'cyb' ? '创业板权重 TOP12' : '全市场成交额 TOP20' }} · 历史榜单
        </h3>
        <div class="flex center" style="gap: 8px">
          <!-- 复用全站统一的交易日历：只有落库过的日期可选，其余点不动 -->
          <TradeDatePicker
            v-if="rankHistDays.length"
            v-model="rankHistDate"
            :dates="rankHistDays"
            latest
            align="right"
            @change="loadRankHist(rankHistDate)"
          />
          <button class="ghost" @click="rankHist = null">关闭</button>
        </div>
      </div>

      <div v-if="rankHistLoading" class="empty"><span class="spin" />加载中…</div>
      <div v-else-if="!rankHistDays.length" class="empty">
        还没有历史榜单{{ rankHistErr ? '：' + rankHistErr : '' }}
      </div>
      <template v-else>
        <div class="table-wrap" style="max-height: min(460px, 55vh)">
          <table>
            <thead>
              <tr>
                <th>#</th>
                <th>名称</th>
                <th>{{ rankHist.board === 'cyb' ? '权重' : '涨跌%' }}</th>
                <th v-if="rankHist.board !== 'cyb'">成交额</th>
                <th v-if="rankHist.board !== 'cyb'">总市值</th>
                <th>行业</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="r in rankHistRows" :key="r.code">
                <td class="rank-cell">{{ r.rank }}</td>
                <td>
                  <span class="link" @click="openEmChart(r.code, r.name)">{{ r.name }}</span>
                  <span class="muted"> · </span>
                  <span class="code-link" @click="openSelfKline(r.code, r.name)">{{ r.code }}</span>
                </td>
                <template v-if="rankHist.board === 'cyb'">
                  <td>{{ r.weight == null ? '—' : r.weight.toFixed(2) + '%' }}</td>
                </template>
                <template v-else>
                  <td :class="(r.pct ?? 0) >= 0 ? 'up' : 'down'">
                    {{ r.pct == null ? '—' : (r.pct >= 0 ? '+' : '') + r.pct.toFixed(2) + '%' }}
                  </td>
                  <td>{{ r.amount == null ? '—' : (r.amount / 1e8).toFixed(2) + '亿' }}</td>
                  <td>{{ r.total_mv == null ? '—' : (r.total_mv / 1e8).toFixed(0) + '亿' }}</td>
                </template>
                <td class="muted">{{ r.industry || '-' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p class="muted" style="font-size: 11px; margin-top: 8px">
          {{ fmtDay(rankHistDate) }} · 共 {{ rankHistRows.length }} 只
          <span v-if="rankHistErr"> · {{ rankHistErr }}</span> ·
          每天 15:25 日更落库一次，只含当天进榜的票，所以早期日期可能为空
        </p>
      </template>
    </div>
  </div>
</template>

<style scoped>
.pill-btn {
  background: transparent;
  border: 1px solid var(--border);
  color: var(--text);
  border-radius: 999px;
  padding: 5px 14px;
  font-size: 13px;
  cursor: pointer;
}
.pill-btn.on {
  border-color: var(--accent);
  color: var(--accent);
  font-weight: 700;
}
.pill-btn:hover {
  filter: none;
  border-color: var(--accent);
}
button.ghost.on {
  border-color: var(--accent);
  color: var(--accent);
}
.clickable-row {
  cursor: pointer;
}
.clickable-row:hover td {
  background: var(--bg-soft);
}
.clickable-row.sel td {
  background: color-mix(in srgb, var(--accent) 16%, transparent);
}
button:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}
.status-open {
  border-color: var(--accent);
  color: var(--accent);
}
.status-lunch {
  border-color: var(--gold);
  color: var(--gold);
}
.status-closed {
  border-color: var(--muted, #8b949e);
  color: var(--muted, #8b949e);
}
.link {
  cursor: pointer;
  border-bottom: 1px dashed transparent;
}
.link:hover {
  color: var(--accent);
  border-bottom-color: var(--accent);
}
.code-link {
  cursor: pointer;
  font-size: 12px;
  color: var(--muted, #8b949e);
}
.code-link:hover {
  color: var(--accent);
  text-decoration: underline;
}
.rank-cell {
  white-space: nowrap;
}
.rank-new {
  display: inline-block;
  margin-left: 3px;
  padding: 0 3px;
  border-radius: 3px;
  font-size: 10px;
  color: var(--accent);
  border: 1px solid var(--accent);
}

/* ── 市场情绪指数（照搬源站的卡片 / 数值 / 周期按钮布局） ── */
.sentiment-desc {
  margin: 0 0 12px;
  font-size: 12px;
  line-height: 1.6;
  color: var(--muted);
}
.sentiment-card {
  border: 1px solid var(--border);
  border-radius: 12px;
  background: var(--bg-soft);
  padding: 14px;
}
.sentiment-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 10px;
}
.sentiment-value {
  display: flex;
  align-items: baseline;
  gap: 8px;
}
.sentiment-val {
  font-size: 24px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}
.sentiment-tag {
  font-size: 12px;
  font-weight: 600;
}
.sentiment-periods {
  display: flex;
  gap: 4px;
}
.sentiment-period {
  background: transparent;
  border: 1px solid transparent;
  border-radius: 6px;
  padding: 4px 10px;
  font-size: 12px;
  font-weight: 500;
  color: var(--muted);
  cursor: pointer;
  transition: background-color 0.15s, color 0.15s;
}
.sentiment-period:hover {
  background: color-mix(in srgb, var(--text) 8%, transparent);
  color: var(--text);
}
.sentiment-period.on {
  background: color-mix(in srgb, var(--accent) 15%, transparent);
  color: var(--accent);
}
.sentiment-foot {
  font-size: 11px;
  margin-top: 6px;
}
.sentiment-foot a {
  color: var(--accent);
  text-decoration: none;
}
.sentiment-foot a:hover {
  text-decoration: underline;
}
</style>