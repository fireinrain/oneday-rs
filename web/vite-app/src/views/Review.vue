<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import { api, type EmotionPoint, type IndicesMinute, type Overview } from '../api'
import EChart from '../components/EChart.vue'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import { usePalette } from '../theme'
import { usePoll } from '../composables/usePoll'
import { useLatest } from '../composables/useLatest'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import { marketTrendAlert, trendNoteOf, clearTrendNotes, type TrendPing } from '../alerts/localAlerts'
import { curveSlope, slopeFalling } from '../alerts/slope'

const route = useRoute()

const dates = ref<string[]>([])
const date = ref('')
const overview = ref<Overview | null>(null)
const emotion = ref<EmotionPoint[]>([])
const loading = ref(false)
const err = ref('')
const modal = ref<{ code: string; name: string; kind?: 'stock' | 'index'; market?: string } | null>(null)
const emModal = ref<{ code: string; name: string; market?: string; kind?: 'stock' | 'index' } | null>(null)

const indMinute = ref<IndicesMinute | null>(null)
const indErr = ref('')
const overviewReq = useLatest()

const indStatusLabel = computed(() =>
  indMinute.value?.market_status === 'open' ? '交易中' : indMinute.value?.market_status === 'lunch' ? '午休' : '已收盘',
)

function indInterval() {
  if (indMinute.value?.market_status === 'open') return 10000
  if (indMinute.value?.market_status === 'lunch') return 30000
  return 60000
}

async function loadIndices() {
  try {
    indMinute.value = await api.indicesMinute()
    indErr.value = ''
    checkIndexTrend()
  } catch (e: any) {
    indErr.value = e?.message
  }
}

// ---------------------------------------------------------------- 指数分时报警
// 三大指数的分时涨跌幅「最新一段」明显下坡 → 文字 + 语音提醒「指数分时走弱」。
// 与资金走势报警共用斜率算法（adds/slope.ts 尾部 6 点回归 + 噪声校验），
// 但文案前缀与开关独立，用户能明确分辨是哪一路在报警。
function checkIndexTrend() {
  if (indMinute.value?.market_status !== 'open') return
  const items = indMinute.value?.items || []
  const pings: TrendPing[] = []
  for (const it of items) {
    const rows = it.rows || []
    if (rows.length < 4) continue
    const times = rows.map((r) => r.t)
    const vals = rows.map((r) => r.pct)
    const s = curveSlope(vals, times, { window: 5 })
    if (slopeFalling(s)) {
      pings.push({
        key: `index:${it.code}`,
        name: it.name,
        falling: true,
        strength: 0,
        value: s.last,
        detail: `近 ${s.n} 分钟回落 ${s.delta >= 0 ? '+' : ''}${s.delta.toFixed(2)}%`,
      })
    } else {
      pings.push({ key: `index:${it.code}`, name: it.name, falling: false, strength: 0, value: s.last, detail: '' })
    }
  }
  marketTrendAlert('index', pings)
}

const indexTrendNote = computed(() => trendNoteOf('index'))

onBeforeUnmount(() => {
  // 离开复盘页就把指数分时的提示条撤掉，免得下次进来还挂着上一次的下坡提醒
  const keys = (indMinute.value?.items || []).map((it) => `index:${it.code}`)
  clearTrendNotes(keys)
})

// 页面隐藏时停轮询，恢复可见时立刻补一次（见 composables/usePoll.ts）。
// 指数 10s 一次最费电，后台标签页里跑纯属浪费。
usePoll(loadIndices, { interval: indInterval, mode: 'timeout' })

const indXList = computed(() => (indMinute.value?.items[0]?.rows || []).map((r) => r.t))

const indOption = computed(() => {
  const items = indMinute.value?.items || []
  if (!items.length) return { backgroundColor: 'transparent' }
  const c = usePalette()
  const colors = [c.accent, c.gold, c.purple, c.up]
  const xList = indXList.value
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
      formatter: (ps: any[]) => {
        const f = ps[0]
        const x = f?.axisValueLabel ?? ''
        const lines = [`<div style="margin-bottom:4px;font-weight:600">${x}</div>`]
        for (const p of ps) {
          const y = p.value
          const s = y == null ? '—' : (y > 0 ? '+' : '') + y.toFixed(2) + '%'
          lines.push(`${p.marker}${p.seriesName}: <b>${s}</b>`)
        }
        return lines.join('<br/>')
      },
    },
    legend: { data: items.map((i) => i.name), textStyle: { color: c.text }, top: 0 },
    grid: { left: 8, right: 20, top: 34, bottom: 24, containLabel: true },
    xAxis: {
      type: 'category',
      data: xList,
      boundaryGap: false,
      axisLine: { lineStyle: { color: c.line } },
      axisTick: { show: false },
      axisLabel: { color: c.text, interval: (i: number) => i % 60 === 0 },
    },
    yAxis: {
      type: 'value',
      scale: true,
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: { color: c.text, formatter: (v: number) => (v === 0 ? '0' : v.toFixed(1) + '%') },
    },
    series: items.map((it, idx) => {
      const byT = new Map(it.rows.map((r) => [r.t, r.pct]))
      return {
        name: it.name,
        type: 'line',
        smooth: true,
        symbol: 'none',
        data: xList.map((t) => byT.get(t) ?? null),
        lineStyle: { color: colors[idx % colors.length], width: 2 },
        itemStyle: { color: colors[idx % colors.length] },
        markLine: idx === 0 ? { symbol: 'none', silent: true, data: [{ yAxis: 0 }], lineStyle: { color: c.split, type: 'dashed' } } : undefined,
      }
    }),
  }
})

function onIndClick(p: any) {
  if (p?.componentType !== 'series') return
  const it = indMinute.value?.items[p.seriesIndex]
  if (it) modal.value = { code: it.code, name: it.name, kind: 'index', market: it.market }
}

async function loadAll() {
  // 与 loadDate 共享同一个票号守卫：loadAll 有 4 个 await，
  // 期间用户点日期选择器会触发 loadDate，两者都写 overview/loading，
  // 不统一守卫就会出现「初始加载把新日期覆盖回去」。
  const ticket = overviewReq.begin()
  loading.value = true
  err.value = ''
  try {
    // 不要再在这里调 api.fetchToday()（POST /api/data/today）。
    // 那是写操作：15:20 之后的工作日若当日涨停池还没落库，它会在**这个
    // HTTP 请求里同步跑完整个日更**（ensure_pool_date + 全市场日线），
    // 几个用户各开一次页面就并发跑几遍，而日更本来由 scheduler._job() 负责。
    // 读页面不该触发写库；这里只等数据。
    const ds = await api.dates()
    if (!overviewReq.isCurrent(ticket)) return
    dates.value = ds
    if (ds.length) date.value = ds[ds.length - 1]
    if (date.value) {
      const ov = await api.overview(date.value)
      if (!overviewReq.isCurrent(ticket)) return
      overview.value = ov
    }
    if (overview.value && route.query.code) {
      const c = String(route.query.code)
      const hit = [...overview.value.limit_up, ...overview.value.break_pool].find(
        (x: any) => x.code === c,
      )
      if (hit) modal.value = { code: c, name: hit.name }
    }
    const em = await api.emotion()
    if (!overviewReq.isCurrent(ticket)) return
    emotion.value = em
  } catch (e: any) {
    if (overviewReq.isCurrent(ticket)) err.value = e?.message
  } finally {
    if (overviewReq.isCurrent(ticket)) loading.value = false
  }
}

async function loadDate() {
  if (!date.value) return
  // 快速连点日期选择器时，先发的请求可能后到并覆盖新日期的数据
  // （页面显示 A 日内容、标题写 B 日）。用票号丢弃过期响应。
  const ticket = overviewReq.begin()
  const want = date.value
  loading.value = true
  try {
    const r = await api.overview(want)
    if (!overviewReq.isCurrent(ticket)) return
    overview.value = r
  } catch (e: any) {
    if (overviewReq.isCurrent(ticket)) err.value = e?.message
  } finally {
    if (overviewReq.isCurrent(ticket)) loading.value = false
  }
}

onMounted(loadAll)
// loadIndices 的首拉交给 usePoll（immediate 默认 true，挂载即拉）。
// 不要再单独 onMounted 一次——会重复请求。

const fmtYi = (v: number | null | undefined) =>
  v == null ? '—' : v >= 10000 ? (v / 10000).toFixed(2) + '万亿' : v.toFixed(0) + '亿'

const emotionOption = computed(() => {
  const s = emotion.value
  const xs = s.map((x, i) => {
    const mmdd = x.date.slice(4)
    if (i === 0) return mmdd
    const prevYear = s[i - 1].date.slice(0, 4)
    const curYear = x.date.slice(0, 4)
    return curYear !== prevYear ? curYear.slice(2) + '/' + mmdd : mmdd
  })
  const c = usePalette()
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
    },
    legend: {
      data: ['两市成交额(亿)', '涨停', '跌停', '炸板率%', '最高连板'],
      textStyle: { color: c.text },
      top: 0,
    },
    axisPointer: { link: [{ xAxisIndex: 'all' }] },
    grid: [
      { left: 62, right: 55, top: 34, height: '26%' },
      { left: 62, right: 55, top: '58%', height: '30%' },
    ],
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
        name: '成交额',
        scale: true,
        splitLine: { lineStyle: { color: c.split } },
        axisLabel: { color: c.accent, formatter: (v: number) => (v / 10000).toFixed(1) + '万' },
        nameTextStyle: { color: c.text },
      },
      {
        gridIndex: 1,
        type: 'value',
        name: '家数',
        splitLine: { lineStyle: { color: c.split } },
        axisLabel: { color: c.text },
        nameTextStyle: { color: c.text },
      },
      {
        gridIndex: 1,
        type: 'value',
        name: '% / 板',
        splitLine: { show: false },
        axisLabel: { color: c.text },
        nameTextStyle: { color: c.text },
      },
    ],
    dataZoom: [{ type: 'inside', xAxisIndex: [0, 1] }],
    series: [
      {
        name: '两市成交额(亿)',
        type: 'line',
        xAxisIndex: 0,
        yAxisIndex: 0,
        smooth: true,
        symbolSize: 6,
        connectNulls: true,
        data: s.map((x) => x.amount),
        lineStyle: { color: c.accent, width: 2 },
        itemStyle: { color: c.accent },
        areaStyle: { color: 'rgba(88,166,255,0.12)' },
        tooltip: { valueFormatter: (v: any) => (v == null ? '—' : fmtYi(v)) },
      },
      {
        name: '涨停',
        type: 'bar',
        xAxisIndex: 1,
        yAxisIndex: 1,
        data: s.map((x) => x.zt),
        itemStyle: { color: c.up },
        barWidth: 14,
      },
      {
        name: '跌停',
        type: 'bar',
        xAxisIndex: 1,
        yAxisIndex: 1,
        data: s.map((x) => -x.dt),
        itemStyle: { color: c.down },
        barWidth: 14,
      },
      {
        name: '炸板率%',
        type: 'line',
        xAxisIndex: 1,
        yAxisIndex: 2,
        smooth: true,
        data: s.map((x) => x.break_rate),
        itemStyle: { color: c.gold },
      },
      {
        name: '最高连板',
        type: 'line',
        xAxisIndex: 1,
        yAxisIndex: 2,
        smooth: true,
        data: s.map((x) => x.max_height),
        itemStyle: { color: c.purple },
      },
    ],
  }
})

const ladderOption = computed(() => {
  const t = overview.value?.tiers || []
  const c = usePalette()
  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'axis' },
    grid: { left: 40, right: 20, top: 20, bottom: 30 },
    xAxis: {
      type: 'category',
      data: t.map((x) => x.height),
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text },
    },
    yAxis: {
      type: 'value',
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: { color: c.text },
    },
    series: [
      {
        type: 'bar',
        data: t.map((x) => x.count),
        barWidth: '46%',
        itemStyle: {
          borderRadius: [6, 6, 0, 0],
          color: {
            type: 'linear',
            x: 0, y: 0, x2: 0, y2: 1,
            colorStops: [
              { offset: 0, color: c.up },
              { offset: 1, color: '#8b1a15' },
            ],
          },
        },
        label: { show: true, position: 'top', color: '#e6edf3' },
      },
    ],
  }
})

const sectorOption = computed(() => {
  const ind = (overview.value?.industries || []).slice(0, 10).reverse()
  const c = usePalette()
  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'axis' },
    grid: { left: 90, right: 30, top: 10, bottom: 20 },
    xAxis: {
      type: 'value',
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: { color: c.text },
    },
    yAxis: {
      type: 'category',
      data: ind.map((x) => x.name),
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text },
    },
    series: [
      {
        type: 'bar',
        data: ind.map((x) => x.count),
        barWidth: '55%',
        itemStyle: { color: c.accent, borderRadius: [0, 6, 6, 0] },
        label: { show: true, position: 'right', color: c.text },
      },
    ],
  }
})

const tierTag = (h: number) =>
  h >= 5 ? 'gold' : h >= 3 ? 'accent' : h >= 2 ? 'warn' : ''
const fmtAmt = (v: number | null) =>
  v == null ? '-' : v >= 1e8 ? (v / 1e8).toFixed(2) + '亿' : (v / 1e4).toFixed(0) + '万'
const fmtSeal = (t: string | null) =>
  t && t.length >= 4 ? `${t.slice(0, 2)}:${t.slice(2, 4)}` : '-'

// 自选切换（+自选 / 已自选）走共享 composable，状态跨页面一致。
const wl = useWatchlistToggle()

type SortKey = 'consecutive' | 'break_count' | 'first_seal' | 'turnover' | 'amount' | 'seal_amt'
const sortKey = ref<SortKey | ''>('')
const sortDir = ref<'asc' | 'desc'>('desc')
const industryFilter = ref('')
const industryDetail = ref<{ name: string; stocks: any[] } | null>(null)

const industryOptions = computed(() => {
  const rows = overview.value?.limit_up || []
  const set = new Set<string>()
  for (const r of rows) if (r.industry) set.add(r.industry)
  return [...set].sort()
})

function toggleSort(k: SortKey) {
  if (sortKey.value === k) {
    sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  } else {
    sortKey.value = k
    sortDir.value = k === 'first_seal' ? 'asc' : 'desc'
  }
}

function onSectorClick(params: any) {
  if (!params?.name) return
  const name = params.name as string
  const stocks = (overview.value?.limit_up || []).filter((r: any) => r.industry === name)
  industryDetail.value = { name, stocks }
}

function sortArrow(k: SortKey) {
  if (sortKey.value !== k) return ''
  return sortDir.value === 'desc' ? ' ▼' : ' ▲'
}

const sortedLimitUp = computed(() => {
  let rows = [...(overview.value?.limit_up || [])]
  if (industryFilter.value) rows = rows.filter((r) => r.industry === industryFilter.value)
  if (!sortKey.value) return rows
  const k = sortKey.value
  const dir = sortDir.value === 'desc' ? -1 : 1
  rows.sort((a, b) => {
    const va = a[k]
    const vb = b[k]
    const na = va === null || va === undefined || va === ''
    const nb = vb === null || vb === undefined || vb === ''
    if (na && nb) return 0
    if (na) return 1
    if (nb) return -1
    if (va < vb) return -1 * dir
    if (va > vb) return 1 * dir
    return 0
  })
  return rows
})
</script>

<template>
  <div>
    <div class="flex between center wrap">
      <div>
        <h1 class="page-title">每日复盘</h1>
        <div class="page-sub">真实赚钱效应 · 连板梯队 · 板块生态（已剔除 ST / 独食控盘口径）</div>
      </div>
      <div class="toolbar" style="margin: 0">
        <label class="field date-field">
          <span>交易日</span>
          <TradeDatePicker v-model="date" :dates="dates" latest @change="loadDate" />
        </label>
        <button class="ghost" @click="loadAll">刷新</button>
      </div>
    </div>

    <div v-if="err.trim()" class="panel mb16" style="border-color: #f85149">
      <span class="up">加载失败：</span>{{ err }} —— 请先到「数据」页抓取行情数据。
    </div>

    <div class="panel mb16">
      <div class="flex between center wrap" style="margin-bottom: 4px">
        <h3 style="margin: 0">
          大盘实时分时
          <span class="tag">上证 · 深成 · 创业板 · 科创50 涨跌幅% · 点击曲线查看日K</span>
        </h3>
        <div style="display: flex; gap: 10px; align-items: center; font-size: 12px">
          <span v-if="indMinute" class="muted">交易日 {{ indMinute.date }}</span>
          <span v-if="indMinute" class="tag" :class="'status-' + indMinute.market_status">{{ indStatusLabel }}</span>
          <span v-if="indErr" class="up" style="font-size: 12px">{{ indErr }}</span>
        </div>
      </div>
      <div v-if="indMinute && indMinute.items.length" class="ind-chips">
        <div v-for="it in indMinute.items" :key="it.code" class="ind-chip">
          <span class="ind-name" style="cursor: pointer" @click="emModal = { code: it.code, name: it.name, market: it.market, kind: 'index' }">{{ it.name }}</span>
          <span class="muted" style="font-size: 12px">{{ it.price == null ? '—' : it.price.toFixed(2) }}</span>
          <span :class="(it.pct ?? 0) >= 0 ? 'up' : 'down'" style="font-weight: 600">
            {{ it.pct == null ? '—' : (it.pct >= 0 ? '+' : '') + it.pct.toFixed(2) + '%' }}
          </span>
          <button
            class="ghost ind-kbtn"
            :data-code="it.code"
            @click.stop="modal = { code: it.code, name: it.name, kind: 'index', market: it.market }"
          >日K</button>
        </div>
      </div>
      <EChart v-if="indMinute && indMinute.items.length && indXList.length" :option="indOption" height="300px" @click="onIndClick" />
      <p v-else class="muted" style="padding: 10px 0; font-size: 13px">大盘实时分时暂不可用。</p>
    </div>

    <div v-if="loading" class="empty"><span class="spin" />加载中…</div>

    <template v-if="overview">
      <div class="metric-row">
        <div class="metric">
          <div class="label">真实涨停</div>
          <div class="value up">{{ overview.zt_count }}</div>
        </div>
        <div class="metric">
          <div class="label">跌停</div>
          <div class="value down">{{ overview.dt_count }}</div>
        </div>
        <div class="metric">
          <div class="label">炸板数</div>
          <div class="value gold">{{ overview.zb_count }}</div>
        </div>
        <div class="metric">
          <div class="label">封板率</div>
          <div class="value accent">{{ overview.seal_rate }}%</div>
        </div>
        <div class="metric">
          <div class="label">最高连板</div>
          <div class="value gold">{{ overview.max_height }}板</div>
        </div>
        <div class="metric">
          <div class="label">晋级率</div>
          <div class="value accent">
            {{ overview.promotion_rate == null ? '—' : overview.promotion_rate + '%' }}
          </div>
        </div>
        <div class="metric">
          <div class="label">两市成交额</div>
          <div class="value" :class="(overview.amount_chg ?? 0) >= 0 ? 'up' : 'down'">
            {{ fmtYi(overview.amount) }}
            <span style="font-size: 12px; opacity: 0.85">
              <template v-if="overview.amount_chg != null">
                {{ overview.amount_chg >= 0 ? '+' : '' }}{{ overview.amount_chg.toFixed(0) }}亿
              </template>
            </span>
          </div>
        </div>
      </div>

      <div class="grid mb16" style="grid-template-columns: 2fr 1fr">
        <div class="panel">
          <h3>情绪周期 <span class="tag">两市成交额 · 涨停/跌停 · 炸板率 · 最高板</span></h3>
          <EChart :option="emotionOption" height="420px" />
        </div>
        <div class="panel">
          <h3>连板梯队 <span class="tag">{{ overview.date }}</span></h3>
          <EChart :option="ladderOption" height="320px" />
        </div>
      </div>

      <div class="grid mb16" style="grid-template-columns: 1fr 1.4fr">
        <div class="panel">
          <h3>板块(行业)热度 Top10 <span class="tag">涨停家数 · 点击查看明细</span></h3>
          <EChart :option="sectorOption" height="360px" @click="onSectorClick" />
        </div>
        <div class="panel">
          <h3>涨停池明细 <span class="tag">{{ sortedLimitUp.length }} 只 · 点击查看日线</span>
            <select v-model="industryFilter" style="margin-left: 8px; font-size: 12px; padding: 2px 6px; background: var(--bg); color: var(--text); border: 1px solid var(--border); border-radius: 4px;">
              <option value="">全部行业</option>
              <option v-for="ind in industryOptions" :key="ind" :value="ind">{{ ind }}</option>
            </select>
          </h3>
          <div class="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>代码</th>
                  <th>名称</th>
                  <th class="sortable" @click="toggleSort('consecutive')">连板{{ sortArrow('consecutive') }}</th>
                  <th class="sortable" @click="toggleSort('break_count')">炸板{{ sortArrow('break_count') }}</th>
                  <th class="sortable" @click="toggleSort('first_seal')">封板时间{{ sortArrow('first_seal') }}</th>
                  <th class="sortable" @click="toggleSort('turnover')">换手%{{ sortArrow('turnover') }}</th>
                  <th class="sortable" @click="toggleSort('amount')">成交额{{ sortArrow('amount') }}</th>
                  <th class="sortable" @click="toggleSort('seal_amt')">封单{{ sortArrow('seal_amt') }}</th>
                  <th>行业</th>
                  <th>涨停原因</th>
                  <th>操作</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="s in sortedLimitUp" :key="s.code">
                  <td>
                    <a class="accent" style="cursor: pointer" @click="modal = { code: s.code, name: s.name }">
                      {{ s.code }}
                    </a>
                  </td>
                  <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: s.code, name: s.name }">{{ s.name }}</a></td>
                  <td><span class="pill" :class="tierTag(s.consecutive)">{{ s.consecutive }}板</span></td>
                  <td :class="s.break_count ? 'gold' : ''">{{ s.break_count ?? 0 }}</td>
                  <td>{{ fmtSeal(s.first_seal) }}</td>
                  <td>{{ s.turnover?.toFixed?.(1) ?? '-' }}</td>
                  <td>{{ fmtAmt(s.amount) }}</td>
                  <td>{{ fmtAmt(s.seal_amt) }}</td>
                  <td class="muted">{{ s.industry }}</td>
                  <td class="muted" :title="s.up_reason || ''" style="max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">{{ s.up_reason || '-' }}</td>
                  <td>
                    <button
                      class="ghost wl-mini"
                      :class="{ on: wl.isAdded(s.code) }"
                      :disabled="wl.isPending(s.code)"
                      :title="wl.isAdded(s.code) ? '再点一次移出自选' : '加入自选观察'"
                      @click.stop="wl.toggle(s.code, s.name)"
                    >{{ wl.labelFor(s.code) }}</button>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </div>

      <div v-if="overview.break_pool.length || overview.limit_down.length" class="grid mb16" style="grid-template-columns: 3fr 2fr">
        <div v-if="overview.break_pool.length" class="panel">
          <h3>炸板池 <span class="tag">{{ overview.break_pool.length }} 只（未回封，警惕）</span></h3>
          <div class="table-wrap" style="max-height: 300px">
            <table>
              <thead>
                <tr>
                  <th>代码</th><th>名称</th><th>涨跌幅</th><th>炸板次数</th><th>振幅%</th><th>换手%</th><th>成交额</th><th>行业</th><th>操作</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="s in overview.break_pool" :key="s.code">
                  <td><a class="accent" style="cursor: pointer" @click="modal = { code: s.code, name: s.name }">{{ s.code }}</a></td>
                  <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: s.code, name: s.name }">{{ s.name }}</a></td>
                  <td :class="(s.pct ?? 0) >= 0 ? 'up' : 'down'">{{ s.pct?.toFixed?.(2) }}%</td>
                  <td class="gold">{{ s.break_count }}</td>
                  <td>{{ s.amplitude?.toFixed?.(2) }}</td>
                  <td>{{ s.turnover?.toFixed?.(1) }}</td>
                  <td>{{ fmtAmt(s.amount) }}</td>
                  <td class="muted">{{ s.industry }}</td>
                  <td>
                    <button
                      class="ghost wl-mini"
                      :class="{ on: wl.isAdded(s.code) }"
                      :disabled="wl.isPending(s.code)"
                      :title="wl.isAdded(s.code) ? '再点一次移出自选' : '加入自选观察'"
                      @click.stop="wl.toggle(s.code, s.name)"
                    >{{ wl.labelFor(s.code) }}</button>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
        <div v-if="overview.limit_down.length" class="panel">
          <h3>跌停池 <span class="tag">{{ overview.limit_down.length }} 只</span></h3>
          <div class="table-wrap" style="max-height: 300px">
            <table>
              <thead>
                <tr>
                  <th>代码</th><th>名称</th><th>涨跌幅</th><th>换手%</th><th>成交额</th><th>行业</th><th>操作</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="s in overview.limit_down" :key="s.code">
                  <td><a class="accent" style="cursor: pointer" @click="modal = { code: s.code, name: s.name }">{{ s.code }}</a></td>
                  <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: s.code, name: s.name }">{{ s.name }}</a></td>
                  <td class="down">{{ s.pct?.toFixed?.(2) }}%</td>
                  <td>{{ s.turnover?.toFixed?.(1) }}</td>
                  <td>{{ fmtAmt(s.amount) }}</td>
                  <td class="muted">{{ s.industry }}</td>
                  <td>
                    <button
                      class="ghost wl-mini"
                      :class="{ on: wl.isAdded(s.code) }"
                      :disabled="wl.isPending(s.code)"
                      :title="wl.isAdded(s.code) ? '再点一次移出自选' : '加入自选观察'"
                      @click.stop="wl.toggle(s.code, s.name)"
                    >{{ wl.labelFor(s.code) }}</button>
                  </td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </template>

    <div v-if="industryDetail" class="ind-mask" @click.self="industryDetail = null">
      <div class="ind-card">
        <div class="ind-header">
          <h3>{{ industryDetail.name }} · 涨停明细</h3>
          <button class="ghost" style="padding: 4px 10px" @click="industryDetail = null">✕</button>
        </div>
        <div class="table-wrap" style="max-height: 60vh">
          <table>
            <thead>
              <tr>
                <th>代码</th><th>名称</th><th>连板</th><th>炸板</th><th>封板时间</th><th>换手%</th><th>成交额</th><th>涨停原因</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="s in industryDetail.stocks" :key="s.code">
                <td><a class="accent" style="cursor: pointer" @click="modal = { code: s.code, name: s.name }; industryDetail = null">{{ s.code }}</a></td>
                <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: s.code, name: s.name }">{{ s.name }}</a></td>
                <td><span class="pill" :class="tierTag(s.consecutive)">{{ s.consecutive }}板</span></td>
                <td :class="s.break_count ? 'gold' : ''">{{ s.break_count ?? 0 }}</td>
                <td>{{ fmtSeal(s.first_seal) }}</td>
                <td>{{ s.turnover?.toFixed?.(1) ?? '-' }}</td>
                <td>{{ fmtAmt(s.amount) }}</td>
                <td class="muted" :title="s.up_reason || ''" style="max-width: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">{{ s.up_reason || '-' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <KlineModal v-if="modal" :code="modal.code" :name="modal.name" :kind="modal.kind" :market="modal.market" @close="modal = null" />
    <EmChartModal v-if="emModal" :code="emModal.code" :name="emModal.name" :market="emModal.market" @close="emModal = null" />
  </div>
</template>

<style scoped>
/* 与竞价/曾涨停页的「加自选」按钮同款（ghost wl-mini），别在这里另起一套样式 */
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
.ind-chips {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin-bottom: 8px;
}
.ind-chip {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 4px 10px 4px 12px;
  font-size: 13px;
}
.ind-name {
  font-weight: 600;
}
.ind-kbtn {
  padding: 2px 8px;
  font-size: 12px;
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
.ind-mask {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.55);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 800;
}
.ind-card {
  width: min(680px, 92vw);
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 20px;
}
.ind-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}
.ind-header h3 {
  margin: 0;
}
</style>