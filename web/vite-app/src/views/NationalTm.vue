<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import {
  api, type NtOverview, type NtPositionRow, type NtHolderRank,
  type NtDetail, type NtGroup, type NtSyncJob,
  type NtHistoryCost, type NtRepairStatus, type NtReportMonitor,
  type NtConfidenceLevel, type NtHolderPortfolio,
} from '../api'
import EChart from '../components/EChart.vue'
import { isAdmin } from '../auth'
import { usePalette } from '../theme'
import { limitUpOf, plainCode } from '../utils/limitUp'

// ── 状态 ──────────────────────────────────────────────────────────────────────
const overview = ref<NtOverview | null>(null)
const groups = ref<NtGroup[]>([])
const activeGroup = ref('(全部)')
const activeStatuses = ref<string[]>([])
const activeConfidences = ref<string[]>([])
const search = ref('')
const positions = ref<NtPositionRow[]>([])
const pagination = ref({ page: 1, page_size: 50, total: 0, pages: 0 })
const loading = ref(false)
const err = ref('')
const latestDate = ref('')

// 排行
const ranks = ref<NtHolderRank[]>([])
const rankSortBy = ref<'total_profit' | 'avg_profit_pct'>('total_profit')

// 选中票
const selectedStock = ref<NtDetail | null>(null)
const detailLoading = ref(false)
const selectedHistoryCosts = ref<NtHistoryCost[]>([])

// 同步任务
const syncJob = ref<NtSyncJob | null>(null)
const syncing = ref(false)

// 修复状态
const repairStatus = ref<NtRepairStatus | null>(null)
const repairJob = ref<NtSyncJob | null>(null)
const repairing = ref(false)

// 财报监控
const reportMonitor = ref<NtReportMonitor | null>(null)

// 置信等级分布
const confidenceLevels = ref<NtConfidenceLevel[]>([])

// 机构选择（钻取）：市值分布 + 重仓TOP5
const selectedHolder = ref('')
const holderPortfolio = ref<NtHolderPortfolio | null>(null)
const holderLoading = ref(false)

// 列表排序
type SortKey = keyof NtPositionRow
type UiSortKey = SortKey | 'mv_yi' | 'hold_lots' | 'latest_report'
const sortKey = ref<UiSortKey>('profit_rate')
const sortDir = ref<'asc' | 'desc'>('desc')

// ── 颜色辅助 ──────────────────────────────────────────────────────────────────
const STATUS_COLOR: Record<string, string> = {
  '高利': '#52c41a',
  '盈利': '#389e0d',
  '被套': '#fa8c16',
  '深套': '#f5222d',
}

const CONF_COLOR: Record<string, string> = {
  'A': '#52c41a',
  'B': '#1890ff',
  'C': '#faad14',
  'D': '#f5222d',
}

function fmtRate(v: number | undefined): string {
  if (v == null) return '—'
  const sign = v >= 0 ? '+' : ''
  return `${sign}${v.toFixed(2)}%`
}

function fmtAmount(v: number): string {
  if (!v) return '—'
  if (Math.abs(v) >= 1e8) return (v / 1e8).toFixed(2) + '亿'
  if (Math.abs(v) >= 1e4) return (v / 1e4).toFixed(2) + '万'
  return v.toFixed(2)
}

// total_invest 后端口径是「万元」：≥1 亿（即 1e4 万）按亿展示，否则直接显示万
function fmtWan(v: number): string {
  if (!v) return '—'
  if (Math.abs(v) >= 1e4) return (v / 1e4).toFixed(2) + '亿'
  return v.toFixed(2)
}

function fmtPrice(v: number | null | undefined): string {
  return v == null ? '—' : Number(v).toFixed(2)
}

function fmtPct(v: number | null | undefined): string {
  if (v == null) return '—'
  const n = Number(v)
  const sign = n >= 0 ? '+' : ''
  return `${sign}${n.toFixed(2)}`
}

function fmtDate(v: string | null | undefined): string {
  if (!v) return '—'
  const s = String(v).replace(/-/g, '')
  if (/^\d{8}$/.test(s)) return `${s.slice(0, 4)}-${s.slice(4, 6)}-${s.slice(6, 8)}`
  return String(v)
}

function fmtWeight(v: number | null | undefined): string {
  if (v == null || !Number.isFinite(v)) return '—'
  return Number(v).toFixed(15).replace(/\.?0+$/, (m) => (m === '.' ? '' : m))
}

// ── 排序 ──────────────────────────────────────────────────────────────────────
type ColKey = SortKey | 'mv_yi' | 'hold_lots' | 'latest_report'
type ColDef = { key: ColKey; label: string; sortAs?: keyof NtPositionRow }
const COLUMNS: ColDef[] = [
  { key: 'ts_code', label: '代码' },
  { key: 'name', label: '名称' },
  { key: 'holder_name', label: '机构' },
  { key: 'status', label: '状态' },
  { key: 'est_cost', label: '成本' },
  { key: 'curr_price', label: '现价' },
  { key: 'profit_rate', label: '盈亏率' },
  { key: 'hold_lots', label: '持股数（手）', sortAs: 'hold_amount' },
  { key: 'mv_yi', label: '市值（亿）', sortAs: 'hold_amount' },
  { key: 'change_analysis', label: 'Q较上个财报期变动' },
  { key: 'hold_weight', label: '持仓权重' },
  { key: 'first_buy_date', label: '建仓季度' },
  { key: 'latest_report', label: '最新财报期', sortAs: 'ann_date' as keyof NtPositionRow },
  { key: 'cost_source', label: '成本来源' },
]

function sortFieldOf(key: ColKey): keyof NtPositionRow {
  const col = COLUMNS.find(c => c.key === key)
  return (col?.sortAs ?? key) as keyof NtPositionRow
}

function toggleSort(key: ColKey) {
  const k = key as SortKey
  if (sortKey.value === k) {
    sortDir.value = sortDir.value === 'asc' ? 'desc' : 'asc'
  } else {
    sortKey.value = k
    sortDir.value = ['name', 'holder_name', 'status', 'change_analysis', 'cost_source', 'first_buy_date', 'latest_report', 'period_end'].includes(key) ? 'asc' : 'desc'
  }
  pagination.value.page = 1
  loadPositions()
}

function mvYi(row: NtPositionRow): number {
  return (Number(row.hold_amount || 0) * Number(row.curr_price || 0)) / 10000
}

function sortedPositions(): NtPositionRow[] {
  const raw = sortKey.value as ColKey
  const k = sortFieldOf(raw)
  const d = sortDir.value === 'asc' ? 1 : -1
  return [...positions.value].sort((a, b) => {
    let av: any
    let bv: any
    if (raw === 'mv_yi') { av = mvYi(a); bv = mvYi(b) }
    else if (raw === 'latest_report') { av = a.ann_date ?? a.period_end; bv = b.ann_date ?? b.period_end }
    else { av = a[k]; bv = b[k] }
    if (av == null && bv == null) return 0
    if (av == null) return d
    if (bv == null) return -d
    if (typeof av === 'number' && typeof bv === 'number') return (av - bv) * d
    return String(av).localeCompare(String(bv)) * d
  })
}

// ── 数据加载 ──────────────────────────────────────────────────────────────────
async function loadOverview() {
  try {
    const statusStr = activeStatuses.value.join(',')
    const confStr = activeConfidences.value.join(',')
    overview.value = await api.ntOverview(activeGroup.value, statusStr, confStr, selectedHolder.value)
  } catch (e: any) {
    err.value = e.message || '加载失败'
  }
}

async function loadPositions() {
  loading.value = true
  err.value = ''
  try {
    const statusStr = activeStatuses.value.join(',')
    const confStr = activeConfidences.value.join(',')
    const serverSort = String(sortFieldOf(sortKey.value as ColKey))
    const res = await api.ntPositions(
      activeGroup.value, statusStr, search.value, pagination.value.page, pagination.value.page_size,
      serverSort, sortDir.value, confStr, selectedHolder.value,
    )
    positions.value = res.items
    pagination.value = res.pagination
  } catch (e: any) {
    err.value = e.message || '加载失败'
  } finally {
    loading.value = false
  }
}

async function loadHolderPortfolio() {
  if (!selectedHolder.value) { holderPortfolio.value = null; return }
  holderLoading.value = true
  try {
    const statusStr = activeStatuses.value.join(',')
    const confStr = activeConfidences.value.join(',')
    holderPortfolio.value = await api.ntHolderPortfolio(selectedHolder.value, statusStr, confStr)
  } catch (e: any) {
    err.value = e.message || '加载机构组合失败'
    holderPortfolio.value = null
  } finally {
    holderLoading.value = false
  }
}

async function selectHolder(name: string) {
  if (!name) return
  selectedHolder.value = name
  pagination.value.page = 1
  await Promise.all([loadOverview(), loadPositions(), loadHolderPortfolio()])
}

async function clearHolder() {
  selectedHolder.value = ''
  holderPortfolio.value = null
  pagination.value.page = 1
  await Promise.all([loadOverview(), loadPositions()])
}

function onRankBarClick(params: any) {
  const idx = params?.dataIndex
  if (idx == null || !ranks.value.length) return
  const reversed = [...ranks.value].reverse()
  const name = reversed[idx]?.holder_name
  if (name) selectHolder(name)
}

async function loadRanks() {
  try {
    const res = await api.ntRank(5, rankSortBy.value)
    ranks.value = res.ranks
  } catch {}
}

async function loadGroups() {
  try {
    const res = await api.ntGroups()
    groups.value = res.groups
  } catch {}
}

async function loadLatestDate() {
  try {
    const res = await api.ntLatestDate()
    latestDate.value = res.date
  } catch {}
}

async function loadRepairStatus() {
  try {
    repairStatus.value = await api.ntRepairStatus()
  } catch {}
}

async function loadReportMonitor() {
  try {
    reportMonitor.value = await api.ntReportMonitor()
  } catch {}
}

async function loadConfidenceLevels() {
  try {
    const res = await api.ntConfidenceLevels()
    confidenceLevels.value = res.levels
  } catch {}
}

async function loadDetail(tsCode: string) {
  detailLoading.value = true
  try {
    selectedStock.value = await api.ntDetail(tsCode)
    // 同时加载历史成本档案
    try {
      selectedHistoryCosts.value = await api.ntHistoryCosts(tsCode)
    } catch { selectedHistoryCosts.value = [] }
  } catch (e: any) {
    selectedStock.value = { positions: [], fundamentals: {} as any, klines: [], error: e.message }
    selectedHistoryCosts.value = []
  } finally {
    detailLoading.value = false
  }
}

async function triggerSync(incremental = false) {
  syncing.value = true
  try {
    const res = incremental
      ? await api.ntSyncIncremental()
      : await api.ntSync()
    syncJob.value = { status: 'running', job_id: res.job_id } as NtSyncJob
    pollSync(res.job_id ?? '')
  } catch (e: any) {
    err.value = e.message || '同步失败'
  } finally {
    syncing.value = false
  }
}

async function triggerRepair() {
  repairing.value = true
  try {
    const res = await api.ntRepair()
    repairJob.value = { status: 'running', job_id: res.job_id } as NtSyncJob
    pollRepair(res.job_id ?? '')
  } catch (e: any) {
    err.value = e.message || '修复失败'
  } finally {
    repairing.value = false
  }
}

async function triggerHistoryTrace(full = false) {
  syncing.value = true
  try {
    const res = await api.ntHistoryTrace(full ? 'full' : 'incremental')
    syncJob.value = { status: 'running', job_id: res.job_id } as NtSyncJob
    pollSync(res.job_id ?? '')
  } catch (e: any) {
    err.value = e.message || '考古失败'
  } finally {
    syncing.value = false
  }
}

async function triggerReanalyze() {
  syncing.value = true
  try {
    const res = await api.ntReanalyze()
    syncJob.value = { status: 'running', job_id: res.job_id } as NtSyncJob
    pollSync(res.job_id ?? '')
  } catch (e: any) {
    err.value = e.message || '重算分析失败'
  } finally {
    syncing.value = false
  }
}

let _syncPollTimer: ReturnType<typeof setInterval> | null = null
let _repairPollTimer: ReturnType<typeof setInterval> | null = null

function pollSync(jobId: string) {
  if (_syncPollTimer) clearInterval(_syncPollTimer)
  _syncPollTimer = setInterval(async () => {
    try {
      const res = await api.ntSyncStatus(jobId)
      syncJob.value = res
      if (res.status === 'done' || res.status === 'error') {
        if (_syncPollTimer) clearInterval(_syncPollTimer)
        _syncPollTimer = null
        if (res.status === 'done') {
          await loadAll()
          await loadRepairStatus()
        }
      }
    } catch {
      if (_syncPollTimer) clearInterval(_syncPollTimer)
      _syncPollTimer = null
    }
  }, 2000)
}

function pollRepair(jobId: string) {
  if (_repairPollTimer) clearInterval(_repairPollTimer)
  _repairPollTimer = setInterval(async () => {
    try {
      const res = await api.ntSyncStatus(jobId)
      repairJob.value = res
      if (res.status === 'done' || res.status === 'error') {
        if (_repairPollTimer) clearInterval(_repairPollTimer)
        _repairPollTimer = null
        if (res.status === 'done') {
          await loadRepairStatus()
          await loadAll()
        }
      }
    } catch {
      if (_repairPollTimer) clearInterval(_repairPollTimer)
      _repairPollTimer = null
    }
  }, 2000)
}

async function loadAll() {
  await Promise.all([
    loadOverview(),
    loadPositions(),
    loadRanks(),
    loadGroups(),
    loadLatestDate(),
    loadRepairStatus(),
    loadReportMonitor(),
    loadConfidenceLevels(),
    selectedHolder.value ? loadHolderPortfolio() : Promise.resolve(),
  ])
}

// ── 筛选变更 ──────────────────────────────────────────────────────────────────
function onGroupChange() {
  pagination.value.page = 1
  loadOverview()
  loadPositions()
  loadRanks()
}

function onStatusToggle(s: string) {
  if (activeStatuses.value.includes(s)) {
    activeStatuses.value = activeStatuses.value.filter(x => x !== s)
  } else {
    activeStatuses.value.push(s)
  }
  pagination.value.page = 1
  loadOverview()
  loadPositions()
}

function onConfidenceToggle(lvl: string) {
  if (activeConfidences.value.includes(lvl)) {
    activeConfidences.value = activeConfidences.value.filter(x => x !== lvl)
  } else {
    activeConfidences.value.push(lvl)
  }
  pagination.value.page = 1
  loadOverview()
  loadPositions()
}

function onSearch() {
  pagination.value.page = 1
  loadPositions()
}

// ── K 线图表（叠加成本区间虚线）────────────────────────────────────────────
const klineChartOption = computed(() => {
  if (!selectedStock.value?.klines?.length) return null
  const klines = selectedStock.value.klines
  const dates = klines.map(k => k.trade_date.slice(5))
  const opens = klines.map(k => k.open)
  const closes = klines.map(k => k.close)
  const volumes = klines.map(k => k.volume)
  const colors = closes.map((cl, i) => cl >= opens[i] ? '#52c41a' : '#f5222d')
  // 涨停标注：ts_code 形如 600519.SH，取前 6 位判板块；封板粗金边+▲，触板细金边
  // K 线是前复权展示价，涨停必须用不复权原始价 + 除权参考价（ref_close）判：
  // 除权日按前收硬比会漏标/误标。
  const GOLD = usePalette().gold
  const code = plainCode(selectedStock.value.fundamentals?.ts_code || '')
  const marks = klines.map((k, i) => {
    const base = k.ref_close ?? (i > 0 ? (klines[i - 1].raw_close ?? klines[i - 1].close) : null)
    return limitUpOf(base, { close: k.raw_close ?? k.close, high: k.raw_high ?? k.high }, code)
  })
  const candle = klines.map((k, i) => {
    const base = [k.open, k.close, k.low, k.high]
    const m = marks[i]
    if (!m.touched) return base
    return {
      value: base,
      itemStyle: {
        color: '#52c41a', color0: '#f5222d',
        borderColor: GOLD, borderColor0: GOLD,
        borderWidth: m.sealed ? 2.5 : 1.5,
      },
    }
  })
  const limitPoints = marks
    .map((m, i) => (m.sealed ? { coord: [i, klines[i].high], value: '停' } : null))
    .filter((x): x is { coord: [number, number]; value: string } => x != null)

  // 成本区间：取最新的基准/乐观/保守成本
  const costLines: Array<{y: number; label: string; color: string; type: string}> = []
  const latestPos = selectedStock.value.positions
    ?.filter(p => p.est_cost && p.est_cost > 0)
    .sort((a, b) => (b.period_end ?? '').localeCompare(a.period_end ?? ''))[0]

  if (latestPos) {
    if (latestPos.est_cost_con && latestPos.est_cost_con > 0) {
      costLines.push({ y: latestPos.est_cost_con, label: `保守 ${latestPos.est_cost_con.toFixed(2)}`, color: '#f5222d', type: 'dashed' })
    }
    if (latestPos.est_cost && latestPos.est_cost > 0) {
      costLines.push({ y: latestPos.est_cost, label: `基准 ${latestPos.est_cost.toFixed(2)}`, color: '#ffd700', type: 'solid' })
    }
    if (latestPos.est_cost_opt && latestPos.est_cost_opt > 0) {
      costLines.push({ y: latestPos.est_cost_opt, label: `乐观 ${latestPos.est_cost_opt.toFixed(2)}`, color: '#52c41a', type: 'dashed' })
    }
  }

  const series: any[] = [{
    type: 'candlestick', data: candle,
    itemStyle: { color: '#52c41a', color0: '#f5222d', borderColor: '#52c41a', borderColor0: '#f5222d' },
    markPoint: {
      silent: true,
      symbol: 'triangle',
      symbolSize: 9,
      symbolOffset: [0, -8],
      itemStyle: { color: GOLD },
      label: {
        show: true, position: 'top', distance: 2,
        formatter: '停', color: GOLD, fontSize: 10, fontWeight: 'bold' as const,
      },
      data: limitPoints,
    },
  }, { type: 'bar', xAxisIndex: 1, yAxisIndex: 1, data: volumes.map((v, i) => ({ value: v, itemStyle: { color: colors[i] } })) }]

  for (const cl of costLines) {
    series.push({
      type: 'line', symbol: 'none', smooth: false,
      markLine: {
        silent: true,
        data: [{ yAxis: cl.y, label: { formatter: cl.label, color: cl.color, fontSize: 10 }, lineStyle: { color: cl.color, type: cl.type as any, width: 1.5 } }],
      },
    })
  }

  return {
    backgroundColor: 'transparent',
    grid: [{ left: 60, right: 20, top: 10, height: '55%' }, { left: 60, right: 20, top: '70%', height: '25%' }],
    xAxis: [
      { type: 'category', data: dates, gridIndex: 0, axisLine: { lineStyle: { color: '#444' } }, splitLine: { show: false }, axisLabel: { color: '#888', fontSize: 10 } },
      { type: 'category', data: dates, gridIndex: 1, axisLine: { lineStyle: { color: '#444' } }, splitLine: { show: false }, axisLabel: { show: false } },
    ],
    yAxis: [
      { type: 'value', scale: true, gridIndex: 0, splitLine: { lineStyle: { color: '#333' } }, axisLabel: { color: '#888', fontSize: 10 } },
      { type: 'value', gridIndex: 1, splitLine: { lineStyle: { color: '#333' } }, axisLabel: { show: false } },
    ],
    series,
  }
})

// ── 持股历史折线图 ────────────────────────────────────────────────────────────
const holdHistoryOption = computed(() => {
  if (!selectedStock.value?.positions?.length) return null
  const pos = selectedStock.value.positions
    .filter(p => p.hold_amount && p.hold_amount > 0)
    .sort((a, b) => (a.period_end ?? '').localeCompare(b.period_end ?? ''))
  if (!pos.length) return null

  const labels = pos.map(p => (p.period_end ?? '').slice(5))
  const data = pos.map(p => p.hold_amount ?? 0)
  const colors = pos.map(p => (p.profit_rate ?? 0) >= 0 ? '#52c41a' : '#f5222d')

  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'axis', formatter: (p: any) => `${p[0].name}: ${p[0].value.toFixed(1)}万股` },
    grid: { left: 60, right: 20, top: 10, bottom: 30 },
    xAxis: { type: 'category', data: labels, axisLabel: { color: '#888', fontSize: 10, rotate: 30 } },
    yAxis: { type: 'value', axisLabel: { color: '#888', fontSize: 10 }, splitLine: { lineStyle: { color: '#333' } } },
    series: [{
      type: 'line', smooth: true, symbol: 'circle', symbolSize: 6,
      data: data.map((v, i) => ({ value: v, itemStyle: { color: colors[i] } })),
      areaStyle: { opacity: 0.15 },
      lineStyle: { width: 2 },
    }],
  }
})

// ── 盈亏分布饼图 ──────────────────────────────────────────────────────────────
const pieChartOption = computed(() => {
  if (!overview.value) return null
  const { profit_count, loss_count } = overview.value
  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'item', formatter: '{b}: {c} ({d}%)' },
    series: [{
      type: 'pie', radius: ['40%', '70%'], center: ['50%', '50%'],
      data: [
        { name: '盈利', value: profit_count, itemStyle: { color: '#52c41a' } },
        { name: '被套', value: loss_count, itemStyle: { color: '#f5222d' } },
      ],
      label: { show: true, formatter: '{b}\n{c}只', fontSize: 11 },
    }],
  }
})

// ── 机构排名柱图 ──────────────────────────────────────────────────────────────
const barChartOption = computed(() => {
  if (!ranks.value.length) return null
  const short = (name: string) => {
    const n = String(name || '')
    return n.length > 10 ? n.slice(0, 10) + '…' : n
  }
  const labels = ranks.value.map(r => short(r.holder_name))
  const fullNames = ranks.value.map(r => r.holder_name || '')
  const data = ranks.value.map(r => (r.total_profit || 0) / 1e8)
  const colors = data.map(v => v >= 0 ? '#52c41a' : '#f5222d')
  const labelsR = [...labels].reverse()
  const fullR = [...fullNames].reverse()
  const dataR = [...data].reverse()
  const colorsR = [...colors].reverse()
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      formatter: (p: any) => {
        const idx = p?.[0]?.dataIndex ?? 0
        const hint = selectedHolder.value ? '' : '<br/><span style="color:#888">点击查看该机构组合</span>'
        return `${fullR[idx] ?? p?.[0]?.name ?? ''}: ${(p[0].value as number).toFixed(2)}亿元${hint}`
      },
    },
    grid: { left: 130, right: 30, top: 10, bottom: 40 },
    xAxis: { type: 'value', axisLabel: { color: '#888', fontSize: 10, formatter: (v: number) => `${v}亿` } },
    yAxis: { type: 'category', data: labelsR, axisLabel: { color: '#888', fontSize: 10, width: 120, overflow: 'truncate' } },
    series: [{
      type: 'bar', data: dataR, barMaxWidth: 30,
      itemStyle: { color: (params: any) => colorsR[params.dataIndex], borderRadius: [0, 4, 4, 0] },
      label: { show: true, position: 'right', formatter: (p: any) => `${(p.value as number).toFixed(2)}亿`, color: '#ccc', fontSize: 10 },
      cursor: 'pointer',
    }],
  }
})

// ── 机构持仓组合（选择机构后）────────────────────────────────────────────────
const holderPieOption = computed(() => {
  const hp = holderPortfolio.value
  if (!hp?.items?.length) return null
  const items = hp.items
  let plot = items.slice(0, 15).map(it => ({
    name: `${it.name || it.ts_code}(${it.ts_code})`,
    value: it.position_value_yi,
  }))
  if (items.length > 15) {
    const rest = items.slice(15).reduce((s, it) => s + it.position_value_yi, 0)
    plot.push({ name: '其他', value: Number(rest.toFixed(4)) })
  }
  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'item', formatter: (p: any) => `${p.name}<br/>市值 ${Number(p.value).toFixed(2)}亿 (${p.percent}%)` },
    series: [{
      type: 'pie', radius: ['35%', '68%'], center: ['50%', '52%'],
      data: plot,
      label: { show: true, formatter: '{b}\n{d}%', fontSize: 10, color: '#ccc' },
      labelLine: { length: 8, length2: 6 },
    }],
  }
})

const holderTop5 = computed(() => (holderPortfolio.value?.items ?? []).slice(0, 5))

// ── 切换股票 ──────────────────────────────────────────────────────────────────
async function selectStock(code: string) {
  await loadDetail(code)
}

// ── 生命周期 ──────────────────────────────────────────────────────────────────
onMounted(loadAll)
watch(activeGroup, onGroupChange)
watch(activeStatuses, () => { pagination.value.page = 1; loadOverview(); loadPositions(); if (selectedHolder.value) loadHolderPortfolio() }, { deep: true })
watch(activeConfidences, () => { pagination.value.page = 1; loadOverview(); loadPositions(); if (selectedHolder.value) loadHolderPortfolio() }, { deep: true })
</script>

<template>
  <div class="nt-page">
    <h1 class="page-title">⚖ 国家队持仓透视</h1>
    <div class="page-sub">汇金 / 证金 / 社保 / 养老金等机构持股变动、估算成本与盈亏状态</div>
    <!-- 财报监控提示条 -->
    <div v-if="reportMonitor?.is_report_day" class="report-alert">
      📅 今日 {{ reportMonitor.today }} 为财报披露日，涉及
      <strong>{{ reportMonitor.stock_count_today }} 只</strong> 国家队持仓股票
      <span v-if="reportMonitor.stocks_today?.length" class="muted">
        （{{ reportMonitor.stocks_today.slice(0, 5).map(s => s.ts_code).join('、') }}
        {{ reportMonitor.stocks_today.length > 5 ? '…' : '' }}）
      </span>
    </div>

    <!-- 顶部概览 -->
    <div class="section">
      <div class="section-header">
        <h2>持仓概览</h2>
        <span class="muted" style="font-size:12px">截至 {{ latestDate || '暂无数据' }}</span>
      </div>

      <div v-if="err" class="err-banner">{{ err }}</div>

      <div v-if="overview" class="overview-grid">
        <div class="ov-card">
          <div class="ov-label">总持仓数</div>
          <div class="ov-value">{{ overview.total_holdings }}</div>
          <div class="ov-sub">个股 × 机构</div>
        </div>
        <div class="ov-card">
          <div class="ov-label">盈利票</div>
          <div class="ov-value up">{{ overview.profit_count }}</div>
          <div class="ov-sub">未亏损</div>
        </div>
        <div class="ov-card">
          <div class="ov-label">被套票</div>
          <div class="ov-value down">{{ overview.loss_count }}</div>
          <div class="ov-sub">含深套</div>
        </div>
        <div class="ov-card">
          <div class="ov-label">平均收益率</div>
          <div class="ov-value" :class="overview.avg_profit_rate >= 0 ? 'up' : 'down'">
            {{ fmtRate(overview.avg_profit_rate) }}
          </div>
          <div class="ov-sub">全样本均值</div>
        </div>
        <div class="ov-card">
          <div class="ov-label">持仓市值</div>
          <div class="ov-value">{{ overview.total_position_yi }}<span class="ov-unit">亿</span></div>
          <div class="ov-sub">最新收盘价</div>
        </div>
        <div class="ov-card">
          <div class="ov-label">浮动收益率</div>
          <div class="ov-value" :class="overview.position_yield >= 0 ? 'up' : 'down'">
            {{ fmtRate(overview.position_yield) }}
          </div>
          <div class="ov-sub">成本口径（修正）</div>
        </div>
      </div>

      <!-- 置信等级分布 -->
      <div v-if="confidenceLevels.some(c => c.count > 0)" class="conf-bar">
        <span class="muted" style="font-size:12px;margin-right:8px">置信等级分布：</span>
        <span v-for="cl in confidenceLevels" :key="cl.level" class="conf-pill" :style="{ borderColor: CONF_COLOR[cl.level], color: CONF_COLOR[cl.level] }">
          {{ cl.level }} <strong>{{ cl.count }}</strong>
        </span>
      </div>

      <!-- 图表行 -->
      <div class="chart-row">
        <div class="chart-box">
          <div class="chart-title">盈亏分布</div>
          <EChart v-if="pieChartOption" :option="pieChartOption" :height="'160px'" />
          <div v-else class="empty-chart">暂无数据</div>
        </div>
        <div class="chart-box">
          <div class="chart-title">机构盈亏 TOP5（亿元）<span class="muted" style="font-size:11px;font-weight:400"> · 点击柱子查看机构组合</span></div>
          <EChart v-if="barChartOption" :option="barChartOption" :height="'160px'" @click="onRankBarClick" />
          <div v-else class="empty-chart">暂无数据</div>
        </div>
      </div>

      <!-- 机构钻取：市值分布 + 重仓TOP5 -->
      <div v-if="selectedHolder" class="holder-drill">
        <div class="drill-header">
          <div>
            <strong>🏛️ {{ selectedHolder }}</strong>
            <span class="muted" style="font-size:12px;margin-left:8px" v-if="holderPortfolio">
              持仓 {{ holderPortfolio.total_holdings }} 只 · 市值 {{ holderPortfolio.total_position_yi.toFixed(2) }} 亿 · 浮盈 {{ holderPortfolio.total_profit_yi.toFixed(2) }} 亿
            </span>
          </div>
          <button class="ghost sm" @click="clearHolder">⬅ 返回全部</button>
        </div>
        <div v-if="holderLoading" class="loading">加载机构组合中…</div>
        <div v-else-if="holderPortfolio?.items?.length" class="drill-body">
          <div class="chart-box">
            <div class="chart-title">市值分布（筛选总额 {{ holderPortfolio.total_position_yi.toFixed(2) }} 亿）</div>
            <EChart v-if="holderPieOption" :option="holderPieOption" :height="'260px'" />
          </div>
          <div class="chart-box">
            <div class="chart-title">💎 重仓 TOP 5</div>
            <table class="data-table sm">
              <thead>
                <tr><th>股票名</th><th>代码</th><th>市值（亿）</th><th>占比</th></tr>
              </thead>
              <tbody>
                <tr v-for="it in holderTop5" :key="it.ts_code" class="clickable" @click="selectStock(it.ts_code)">
                  <td><b>{{ it.name || '—' }}</b></td>
                  <td class="mono">{{ it.ts_code }}</td>
                  <td class="mono">{{ it.position_value_yi.toFixed(2) }}</td>
                  <td class="mono">{{ it.proportion_pct.toFixed(2) }}%</td>
                </tr>
              </tbody>
            </table>
            <div v-if="holderPortfolio.items.length > 5" class="muted" style="font-size:11px;margin-top:8px">
              共 {{ holderPortfolio.items.length }} 只持仓，饼图展示前 15 + 其他
            </div>
          </div>
        </div>
        <div v-else class="empty-chart">该机构在当前筛选下无持仓数据</div>
      </div>
    </div>

    <!-- 筛选栏 -->
    <div class="section">
      <div class="filter-bar">
        <!-- 分组筛选 -->
        <div class="filter-group">
          <span class="filter-label">分组：</span>
          <button
            v-for="g in groups"
            :key="g.name"
            class="pill-btn"
            :class="{ on: activeGroup === g.name }"
            @click="activeGroup = g.name; onGroupChange()"
          >{{ g.name }} <span class="pill-count">{{ g.count }}</span></button>
        </div>
        <!-- 状态筛选 -->
        <div class="filter-group">
          <span class="filter-label">状态：</span>
          <button
            v-for="s in ['高利', '盈利', '被套', '深套']"
            :key="s"
            class="pill-btn"
            :class="{ on: activeStatuses.includes(s) }"
            :style="activeStatuses.includes(s) ? { borderColor: STATUS_COLOR[s], color: STATUS_COLOR[s] } : {}"
            @click="onStatusToggle(s)"
          >{{ s }}</button>
        </div>
        <!-- 置信等级筛选 -->
        <div class="filter-group">
          <span class="filter-label">置信：</span>
          <button
            v-for="lv in ['A', 'B', 'C', 'D']"
            :key="lv"
            class="pill-btn"
            :class="{ on: activeConfidences.includes(lv) }"
            :style="activeConfidences.includes(lv) ? { borderColor: CONF_COLOR[lv], color: CONF_COLOR[lv] } : {}"
            @click="onConfidenceToggle(lv)"
          >{{ lv }}</button>
        </div>
        <!-- 搜索 -->
        <div class="filter-search">
          <input v-model="search" placeholder="搜索代码/名称…" @keyup.enter="onSearch" />
          <button @click="onSearch">搜索</button>
        </div>
        <!-- 操作 -->
        <div class="filter-actions">
          <button class="ghost sm" :disabled="syncing" @click="triggerSync(false)">🔄 全量同步</button>
          <button class="ghost sm" :disabled="syncing" @click="triggerSync(true)">⚡ 增量同步</button>
          <button class="ghost sm" :disabled="syncing" @click="triggerReanalyze()" title="基于库内现有数据重建持仓分析，不抓网；可修复口径变更后遗留的「近期估算」成本快照">🔁 重算分析</button>
          <button class="ghost sm" :disabled="syncing" @click="triggerHistoryTrace(false)">🏺 持仓考古</button>
          <button class="ghost sm" :disabled="repairing" @click="triggerRepair()">🔧 自动修复</button>
          <button class="ghost sm" @click="loadAll">↻ 刷新</button>
        </div>
      </div>
      <!-- 同步状态 -->
      <div v-if="syncJob" class="sync-status">
        <span v-if="syncJob.status === 'running'" class="muted">⏳ 同步/考古中…</span>
        <span v-else-if="syncJob.status === 'done'" class="up">✅ 完成</span>
        <span v-else class="down">❌ 失败：{{ syncJob.error }}</span>
      </div>
      <!-- 修复状态 -->
      <div v-if="repairJob" class="sync-status">
        <span v-if="repairJob.status === 'running'" class="muted">⏳ 自动修复中…</span>
        <span v-else-if="repairJob.status === 'done'" class="up">✅ 修复完成</span>
        <span v-else class="down">❌ 修复失败：{{ repairJob.error }}</span>
      </div>
      <!-- 修复状态统计 -->
      <div v-if="repairStatus" class="repair-info">
        <span class="muted" style="font-size:12px">
          历史成本覆盖率
          <strong :class="repairStatus.repair_rate >= 80 ? 'up' : repairStatus.need_repair > 0 ? 'down' : ''">
            {{ repairStatus.repair_rate }}%
          </strong>
          · 需修复 <strong class="down">{{ repairStatus.need_repair }}</strong> 票
          · 已有回溯成本 {{ repairStatus.with_history_cost }} 票
        </span>
      </div>
    </div>

    <!-- 持仓列表 -->
    <div class="section">
      <div class="section-header">
        <h2>📋 持仓明细</h2>
        <span class="muted" style="font-size:12px">{{ pagination.total }} 条记录 · 第 {{ pagination.page }}/{{ pagination.pages }} 页</span>
      </div>

      <div v-if="loading" class="loading">加载中…</div>
      <div v-else-if="!positions.length" class="empty-state">
        暂无数据，请点击「全量同步」抓取东方财富股东数据。
      </div>
      <table v-else class="data-table">
        <thead>
          <tr>
            <th v-for="col in COLUMNS" :key="col.key" @click="toggleSort(col.key)" style="cursor:pointer;white-space:nowrap">
              {{ col.label }}
              <span v-if="String(sortKey) === col.key" class="sort-indicator">{{ sortDir === 'asc' ? '↑' : '↓' }}</span>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="row in sortedPositions()" :key="row.ts_code + row.holder_name" class="clickable" @click="selectStock(row.ts_code)">
            <td class="mono">{{ row.ts_code }}</td>
            <td>{{ row.name || '—' }}</td>
            <td class="holder-cell" :title="row.holder_name">{{ row.holder_name }}</td>
            <td><span class="status-badge" :style="{ background: STATUS_COLOR[row.status] + '22', color: STATUS_COLOR[row.status] }">{{ row.status }}</span></td>
            <td class="mono">{{ fmtPrice(row.est_cost) }}</td>
            <td class="mono">{{ fmtPrice(row.curr_price) }}</td>
            <td :class="(row.profit_rate ?? 0) >= 0 ? 'up' : 'down'" class="mono">{{ fmtPct((row.profit_rate ?? 0) * 100) }}</td>
            <td class="mono">{{ row.hold_amount != null ? Math.round(row.hold_amount * 100) : '—' }}</td>
            <td class="mono">{{ (row.hold_amount != null && row.curr_price != null) ? (row.hold_amount * row.curr_price / 10000).toFixed(6).replace(/\.?0+$/, '') : '—' }}</td>
            <td class="analysis" :title="row.change_analysis">{{ row.change_analysis || '—' }}</td>
            <td class="mono">{{ fmtWeight(row.hold_weight) }}</td>
            <td class="mono">{{ fmtDate(row.first_buy_date) }}</td>
            <td class="mono">{{ fmtDate(row.ann_date || row.period_end) }}</td>
            <td>{{ row.cost_source || '—' }}</td>
          </tr>
        </tbody>
      </table>

      <!-- 分页 -->
      <div v-if="pagination.pages > 1" class="pagination">
        <button class="ghost sm" :disabled="pagination.page <= 1" @click="pagination.page--; loadPositions()">上一页</button>
        <span class="page-info">{{ pagination.page }} / {{ pagination.pages }}</span>
        <button class="ghost sm" :disabled="pagination.page >= pagination.pages" @click="pagination.page++; loadPositions()">下一页</button>
      </div>
    </div>

    <!-- 详情弹窗 -->
    <div v-if="selectedStock" class="modal-mask" @click.self="selectedStock = null">
      <div class="modal">
        <div class="modal-header">
          <strong>{{ selectedStock.fundamentals?.ts_code || '' }} · 国家队持仓详情</strong>
          <button class="ghost" @click="selectedStock = null">✕</button>
        </div>
        <div class="modal-body">
          <!-- 基本面 -->
          <div v-if="selectedStock.fundamentals && Object.keys(selectedStock.fundamentals).length" class="fund-grid">
            <div class="fund-item"><span class="fund-l">现价</span><span>{{ fmtPrice(selectedStock.fundamentals.curr_price ?? 0) }}</span></div>
            <div class="fund-item"><span class="fund-l">市值</span><span>{{ fmtAmount(selectedStock.fundamentals.total_mv ?? 0) }}</span></div>
            <div class="fund-item"><span class="fund-l">PE(TTM)</span><span>{{ selectedStock.fundamentals.pe_ttm != null ? selectedStock.fundamentals.pe_ttm.toFixed(1) : '—' }}</span></div>
            <div class="fund-item"><span class="fund-l">PB</span><span>{{ selectedStock.fundamentals.pb != null ? selectedStock.fundamentals.pb.toFixed(2) : '—' }}</span></div>
            <div class="fund-item"><span class="fund-l">ROE</span><span>{{ selectedStock.fundamentals.roe != null ? selectedStock.fundamentals.roe.toFixed(1) + '%' : '—' }}</span></div>
            <div class="fund-item"><span class="fund-l">股息率</span><span>{{ selectedStock.fundamentals.div_rate != null ? selectedStock.fundamentals.div_rate.toFixed(2) + '%' : '—' }}</span></div>
          </div>

          <!-- K线图（叠加成本区间虚线） -->
          <div class="chart-box" style="margin-top:12px">
            <div class="chart-title">近 3 年 K 线
              <span class="muted" style="font-size:11px;font-weight:400">
                · 虚线=乐观/保守成本，实线=基准成本
              </span>
            </div>
            <EChart v-if="klineChartOption" :option="klineChartOption" :height="'260px'" />
            <div v-else class="empty-chart">K 线数据不足</div>
          </div>

          <!-- 持股历史变化 -->
          <div class="chart-box" style="margin-top:12px">
            <div class="chart-title">持股数量历史变化（万股）</div>
            <EChart v-if="holdHistoryOption" :option="holdHistoryOption" :height="'160px'" />
            <div v-else class="empty-chart">无持仓变化数据</div>
          </div>

          <!-- 持仓列表 -->
          <div class="pos-list">
            <div class="chart-title">持仓明细（含成本区间与置信等级）</div>
            <table class="data-table sm">
              <thead>
                <tr><th>机构</th><th>持股(万股)</th><th>成本区间</th><th>现价</th><th>收益</th><th>置信</th><th>状态</th><th>变动</th></tr>
              </thead>
              <tbody>
                <tr v-for="p in selectedStock.positions" :key="p.holder_name">
                  <td class="holder-cell" :title="p.holder_name">{{ p.holder_name }}</td>
                  <td class="mono">{{ fmtAmount(p.hold_amount) }}</td>
                  <td>
                    <div class="cost-range-sm">
                      <span v-if="p.est_cost_opt" style="color:#52c41a">{{ fmtPrice(p.est_cost_opt) }}</span>
                      <span v-if="p.est_cost" style="color:#ffd700">·{{ fmtPrice(p.est_cost) }}</span>
                      <span v-if="p.est_cost_con" style="color:#f5222d">·{{ fmtPrice(p.est_cost_con) }}</span>
                      <span v-else class="muted">—</span>
                    </div>
                  </td>
                  <td class="mono">{{ fmtPrice(p.curr_price) }}</td>
                  <td :class="p.profit_rate >= 0 ? 'up' : 'down'" class="mono">{{ fmtRate((p.profit_rate ?? 0) * 100) }}</td>
                  <td><span class="conf-badge" :style="{ background: CONF_COLOR[p.confidence]+'22', color: CONF_COLOR[p.confidence] }">{{ p.confidence }}</span></td>
                  <td><span class="status-badge" :style="{ background: STATUS_COLOR[p.status]+'22', color: STATUS_COLOR[p.status] }">{{ p.status }}</span></td>
                  <td class="analysis" :title="p.change_analysis">{{ p.change_analysis }}</td>
                </tr>
                <tr v-if="!selectedStock.positions.length"><td colspan="8" class="muted">暂无持仓数据</td></tr>
              </tbody>
            </table>
          </div>

          <!-- 历史成本档案 -->
          <div v-if="selectedHistoryCosts.length" class="pos-list">
            <div class="chart-title">历史成本档案（考古回溯）</div>
            <table class="data-table sm">
              <thead>
                <tr><th>机构</th><th>回溯成本</th><th>首次建仓日</th><th>累计持股(万股)</th><th>累计投资(万)</th></tr>
              </thead>
              <tbody>
                <tr v-for="hc in selectedHistoryCosts" :key="hc.holder_name">
                  <td class="holder-cell" :title="hc.holder_name">{{ hc.holder_name }}</td>
                  <td class="mono up" :title="`最新前复权口径；原始回溯成本（${hc.basis_date || '基准日'}）：${fmtPrice(hc.hist_cost)}`">{{ fmtPrice(hc.hist_cost_latest ?? hc.hist_cost) }}</td>
                  <td class="mono">{{ hc.first_buy_date || '—' }}</td>
                  <td class="mono">{{ hc.total_shares ? hc.total_shares.toFixed(1) : '—' }}</td>
                  <td class="mono">{{ hc.total_invest ? fmtWan(hc.total_invest) : '—' }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.nt-page { max-width: none; margin: 0; padding: 0; }

.section { margin-bottom: 24px; }
.section-header {
  display: flex; align-items: center; justify-content: space-between;
  margin-bottom: 12px; border-bottom: 1px solid var(--border, #30363d); padding-bottom: 8px;
}
.section-header h2 { margin: 0; font-size: 16px; font-weight: 700; }

/* 财报监控提示条 */
.report-alert {
  background: var(--panel, #1c2128); border: 1px solid #ffd700; border-radius: 8px;
  padding: 10px 16px; margin-bottom: 16px; font-size: 13px;
  color: var(--text, #ccc);
}

/* 概览卡片 */
.overview-grid {
  display: grid; grid-template-columns: repeat(auto-fill, minmax(160px, 1fr));
  gap: 12px;
}
.ov-card {
  background: var(--panel, #1c2128); border: 1px solid var(--border, #30363d); border-radius: 8px;
  padding: 14px; text-align: center;
}
.ov-label { font-size: 12px; color: var(--text-dim, #888); margin-bottom: 6px; }
.ov-value { font-size: 26px; font-weight: 800; font-variant-numeric: tabular-nums; }
.ov-value.up { color: var(--up, #52c41a); }
.ov-value.down { color: var(--down, #f5222d); }
.ov-unit { font-size: 14px; font-weight: 400; margin-left: 2px; }
.ov-sub { font-size: 11px; color: var(--text-dim, #888); margin-top: 4px; }

/* 置信等级分布栏 */
.conf-bar {
  display: flex; align-items: center; gap: 8px; margin-top: 12px;
  background: var(--panel, #1c2128); border: 1px solid var(--border, #30363d);
  border-radius: 8px; padding: 8px 14px;
}
.conf-pill {
  border: 1px solid; border-radius: 999px; padding: 2px 10px; font-size: 12px;
  font-weight: 600;
}

/* 图表行 */
.chart-row { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; margin-top: 16px; }
.chart-box {
  background: var(--panel, #1c2128); border: 1px solid var(--border, #30363d); border-radius: 8px;
  padding: 14px;
}
.chart-title { font-size: 13px; font-weight: 600; margin-bottom: 10px; color: var(--text, #ccc); }
.empty-chart { height: 120px; display: flex; align-items: center; justify-content: center; color: var(--text-dim, #888); font-size: 13px; }

/* 机构钻取 */
.holder-drill {
  margin-top: 16px; background: var(--panel, #1c2128);
  border: 1px solid var(--accent, #58a6ff); border-radius: 8px; padding: 14px;
}
.drill-header {
  display: flex; align-items: center; justify-content: space-between;
  margin-bottom: 12px; padding-bottom: 10px; border-bottom: 1px solid var(--border, #30363d);
}
.drill-body {
  display: grid; grid-template-columns: 1.2fr 1fr; gap: 16px; align-items: start;
}
@media (max-width: 900px) {
  .drill-body { grid-template-columns: 1fr; }
}

/* 筛选栏 */
.filter-bar {
  display: flex; flex-wrap: wrap; align-items: center; gap: 12px;
  background: var(--panel, #1c2128); border: 1px solid var(--border, #30363d); border-radius: 8px;
  padding: 12px 16px;
}
.filter-group { display: flex; align-items: center; gap: 6px; }
.filter-label { font-size: 12px; color: var(--text-dim, #888); white-space: nowrap; }
.pill-btn {
  background: transparent; border: 1px solid var(--border, #30363d); color: var(--text-dim, #888);
  border-radius: 999px; padding: 4px 12px; font-size: 12px; cursor: pointer; white-space: nowrap;
  transition: all 0.15s;
}
.pill-btn.on { border-color: var(--accent, #58a6ff); color: var(--accent, #58a6ff); font-weight: 600; }
.pill-btn:hover { filter: none; border-color: var(--accent, #58a6ff); }
.pill-count { font-size: 10px; opacity: 0.7; margin-left: 2px; }
.filter-search { display: flex; gap: 6px; margin-left: auto; }
.filter-search input {
  background: var(--bg, #0d1117); border: 1px solid var(--border, #30363d); color: var(--text, #ccc);
  border-radius: 6px; padding: 5px 10px; font-size: 13px; width: 160px;
}
.filter-actions { display: flex; gap: 6px; flex-wrap: wrap; }

/* 同步/修复状态 */
.sync-status { font-size: 12px; margin-top: 8px; }
.repair-info { font-size: 12px; margin-top: 6px; }

/* 表格 */
.data-table { width: 100%; border-collapse: collapse; font-size: 13px; }
.data-table th {
  background: var(--panel, #1c2128); border-bottom: 2px solid var(--border, #30363d);
  padding: 8px 10px; text-align: left; font-weight: 600; font-size: 12px;
  color: var(--text-dim, #888); white-space: nowrap;
}
.data-table td { padding: 8px 10px; border-bottom: 1px solid var(--border, #30363d); vertical-align: middle; }
.data-table tr:hover { background: var(--bg-soft, #161b22); }
.data-table tr.clickable { cursor: pointer; }
.data-table.clickable { cursor: pointer; }
.sort-indicator { color: var(--accent, #58a6ff); margin-left: 3px; }
.mono { font-variant-numeric: tabular-nums; }
.holder-cell { max-width: 160px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.analysis { max-width: 280px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 12px; }
.status-badge {
  display: inline-block; padding: 2px 8px; border-radius: 4px;
  font-size: 11px; font-weight: 600;
}
.conf-badge {
  display: inline-block; padding: 1px 6px; border-radius: 4px;
  font-size: 11px; font-weight: 700; letter-spacing: 0.5px;
}

/* 成本区间展示 */
.cost-range { display: flex; gap: 4px; align-items: center; font-size: 12px; }
.cost-range span:not(:last-child)::after { content: '→'; margin-left: 3px; opacity: 0.5; font-size: 10px; }
.cost-range-sm { display: flex; gap: 2px; font-size: 11px; }


/* 分页 */
.pagination { display: flex; align-items: center; justify-content: center; gap: 12px; margin-top: 16px; }
.page-info { font-size: 13px; color: var(--text-dim, #888); }

/* 弹窗 */
.modal-mask {
  position: fixed; inset: 0; background: rgba(0,0,0,0.6);
  display: flex; align-items: center; justify-content: center; z-index: 800;
}
.modal {
  background: var(--bg-soft, #161b22); border: 1px solid var(--border, #30363d); border-radius: 12px;
  width: min(960px, 95vw); max-height: 90vh; overflow-y: auto; padding: 20px;
}
.modal-header {
  display: flex; align-items: center; justify-content: space-between;
  margin-bottom: 16px; padding-bottom: 12px; border-bottom: 1px solid var(--border, #30363d);
}
.modal-header strong { font-size: 15px; }
.fund-grid {
  display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr));
  gap: 8px; background: var(--panel, #1c2128); border: 1px solid var(--border, #30363d);
  border-radius: 8px; padding: 12px;
}
.fund-item { display: flex; flex-direction: column; gap: 4px; }
.fund-l { font-size: 11px; color: var(--text-dim, #888); }
.pos-list { margin-top: 16px; }
.data-table.sm td, .data-table.sm th { padding: 6px 8px; font-size: 12px; }
button.sm { font-size: 12px; padding: 3px 10px; }
button.tiny { font-size: 11px; padding: 2px 8px; }
</style>
