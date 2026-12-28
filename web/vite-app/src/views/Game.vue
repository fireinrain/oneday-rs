<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type GameHistoryItem, type GameState } from '../api'
import { pollTask } from '../composables/useTaskPoll'
import { useAbortOnUnmount } from '../composables/useAbortOnUnmount'
import EChart from '../components/EChart.vue'
import { usePalette } from '../theme'
import { limitUpOf } from '../utils/limitUp'

const loading = ref(false)
const err = ref('')
// 卸载即中断在飞的后台任务轮询（Game/Backtest/Track/Picker 四处同源问题）
const aborts = useAbortOnUnmount()
const history = ref<GameHistoryItem[]>([])
const page = ref(1)
const pages = ref(1)
const total = ref(0)
const pageSize = 10
const curId = ref<number | null>(null)
const game = ref<GameState | null>(null)
const confirmingDelete = ref<number | null>(null)
const lastResult = ref<{ up: boolean; hit: boolean } | null>(null)
const lastTrade = ref<string | null>(null)

// 新建参数
const mode = ref<'daily' | 'intraday'>('daily')
const playStyle = ref<'verdict' | 'trade'>('verdict')
const capital = ref(200000)
const blind = ref(true)
const code = ref('')
const warmOpt = ref(30)
const daysOpt = ref(60)
const warmChoices = () => (mode.value === 'intraday' ? [10, 20, 30, 60] : [10, 20, 30, 50])

onMounted(async () => {
  await loadHistory(1)
  const active = history.value.find((h) => h.status === 'active')
  if (active) await loadDetail(active.id)
})

async function loadDetail(id: number) {
  curId.value = id
  loading.value = true
  lastResult.value = null
  lastTrade.value = null
  try {
    game.value = await api.gameDetail(id)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    loading.value = false
  }
}

async function loadHistory(p = page.value) {
  const res = await api.gameHistory(p, pageSize)
  history.value = res.items
  page.value = res.pagination.page
  pages.value = res.pagination.pages
  total.value = res.pagination.total
}

function goPage(p: number) {
  if (p < 1 || p > pages.value || p === page.value) return
  loadHistory(p)
}

async function newGame() {
  loading.value = true
  err.value = ''
  game.value = null
  lastResult.value = null
  lastTrade.value = null
  // 声明在 try 外：finally 要 release，而 try 内抛错时它可能还没被创建。
  let ac: AbortController | null = null
  try {
    const c = code.value.trim()
    const t = await api.gameNew({
      mode: mode.value,
      style: playStyle.value,
      days: daysOpt.value,
      warm_start: warmOpt.value,
      blind: blind.value,
      capital: capital.value,
      code: c || undefined,
    })
    // 传 signal：原先 pollGame 的 signal 形参**没有任何调用方传值**，
    // 等于 20 分钟死等上限之外没有任何中断可能。离开页面就停。
    ac = aborts.make()
    const done = await pollGame(t.task_id, ac.signal)
    if (!done) throw new Error('训练已结束但没有返回结果')
    game.value = done
    curId.value = done.session.id
    await loadHistory(1)
  } catch (e: any) {
    if (e?.name === 'AbortError') return   // 卸载/取代，不是失败
    err.value = e?.response?.data?.detail || e.message
  } finally {
    if (ac) aborts.release(ac)
    loading.value = false
  }
}

async function pollGame(id: string, signal?: AbortSignal) {
  // 20 分钟上限 + 退避：原先 `for(;;)` 一遇到后端任务永远 running 就死等。
  return pollTask(
    () => api.gameTask(id),
    (r) => r.status === 'done' || r.status === 'error',
    (r) => {
      if (r.status === 'error') throw new Error(r.error || '训练创建失败')
      return r.result
    },
    { signal }
  )
}

async function act(predict: 'up' | 'down') {
  if (!curId.value) return
  loading.value = true
  err.value = ''
  lastTrade.value = null
  try {
    game.value = await api.gameAction(curId.value, { action: 'predict', predict })
    const last = game.value.steps[game.value.steps.length - 1]
    if (last && last.action === 'predict' && last.hit != null) {
      lastResult.value = { up: last.predict === 'up', hit: last.hit === 1 }
    }
    await loadHistory()
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    loading.value = false
  }
}

async function actTrade(trade: 'buy' | 'sell' | 'hold') {
  if (!curId.value) return
  loading.value = true
  err.value = ''
  lastResult.value = null
  try {
    game.value = await api.gameAction(curId.value, { action: 'trade', trade })
    lastTrade.value = trade === 'buy' ? '买入' : trade === 'sell' ? '卖出' : '观望'
    await loadHistory()
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    loading.value = false
  }
}

async function finish() {
  if (!curId.value) return
  loading.value = true
  err.value = ''
  try {
    game.value = await api.gameAction(curId.value, { action: 'finish' })
    await loadHistory()
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    loading.value = false
  }
}

async function delGame(id: number) {
  try {
    await api.gameDelete(id)
    if (curId.value === id) {
      curId.value = null
      game.value = null
    }
    confirmingDelete.value = null
    await loadHistory()
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  }
}

const isActive = computed(() => game.value?.status === 'active')
const isFinished = computed(() => game.value?.status === 'finished')
const blinded = computed(() => (game.value?.blind ?? false) && (game.value?.status === 'active'))
const styleOf = (g: GameState) => g.session.style || 'verdict'
const isTrade = computed(() => (game.value ? styleOf(game.value) === 'trade' : false))

const progress = computed(() => {
  const g = game.value
  if (!g) return ''
  const warm = g.session.warm_start ?? 0
  const t = g.bar_count
  const unit = g.session.mode === 'intraday' ? '分钟' : '根'
  const done = g.visible - warm
  return isTrade.value
    ? `${g.status === 'finished' ? '已结算' : '已决策'} ${done}/${t - warm}${unit}`
    : `${g.status === 'finished' ? '已结算' : '已预测'} ${done}/${t - warm} · 总 ${t} 根`
})

const fmtPct = (v: number | null | undefined) => (v == null ? '-' : v.toFixed(2) + '%')
const fmtMoney = (v: number | null | undefined) =>
  v == null ? '-' : (v >= 0 ? '+' : '') + v.toLocaleString('zh-CN', { maximumFractionDigits: 0 })

const floatPnl = computed(() => {
  const g = game.value
  if (!g || !isTrade.value) return null
  const s = g.session
  if (!s.position || g.current_close == null) return null
  return s.position * g.current_close - s.cost_basis
})

const palette = usePalette()

function barByDate(g: GameState, date: string | null) {
  if (!date) return null
  return g.bars.find((b) => b.date === date) || null
}

// 纯判断：命中/失误散点
const verdictData = computed(() => {
  const g = game.value
  if (!g) return { hit: [], miss: [] }
  const hit: any[] = []
  const miss: any[] = []
  const dict = new Map(g.bars.map((b) => [b.day, b]))
  for (const s of g.steps) {
    if (s.action !== 'predict' || s.hit == null || !dict.has(s.day)) continue
    const pt = dict.get(s.day)!
    const val = { value: [pt.date, pt.close], day: s.day, predict: s.predict, hit: s.hit }
    if (s.hit) hit.push(val)
    else miss.push(val)
  }
  return { hit, miss }
})

// 模拟交易：买入/卖出点
const tradeMarks = computed(() => {
  const g = game.value
  if (!g) return { buys: [], sells: [] }
  const buys: any[] = []
  const sells: any[] = []
  for (const t of g.trades) {
    const b = barByDate(g, t.buy_date)
    if (b) buys.push({ value: [b.date, b.close], price: t.buy_price, shares: t.shares })
    const s = barByDate(g, t.sell_date)
    if (s) {
      sells.push({
        value: [s.date, s.close], price: t.sell_price, shares: t.shares,
        pnl: t.pnl, pnl_pct: t.pnl_pct,
      })
    }
  }
  return { buys, sells }
})

const hideAxisLabels = computed(() => blinded.value)

const markerSeries = () => {
  if (isTrade.value) {
    const tm = tradeMarks.value
    return [
      {
        type: 'scatter', name: '买入', data: tm.buys,
        xAxisIndex: 0, yAxisIndex: 0, symbol: 'pin', symbolSize: 18, symbolRotate: 180,
        itemStyle: { color: '#e3b341' },
        label: { show: true, formatter: 'B', color: '#000', fontSize: 9 },
      },
      {
        type: 'scatter', name: '卖出', data: tm.sells,
        xAxisIndex: 0, yAxisIndex: 0, symbol: 'pin', symbolSize: 18,
        itemStyle: { color: palette.accent },
        label: { show: true, formatter: 'S', color: '#fff', fontSize: 9 },
      },
    ]
  }
  const vd = verdictData.value
  return [
    {
      type: 'scatter', name: '命中', data: vd.hit,
      xAxisIndex: 0, yAxisIndex: 0, symbol: 'pin', symbolSize: 16,
      itemStyle: { color: palette.accent },
      label: { show: true, formatter: '✓', color: '#fff', fontSize: 9 },
    },
    {
      type: 'scatter', name: '失误', data: vd.miss,
      xAxisIndex: 0, yAxisIndex: 0, symbol: 'pin', symbolSize: 16,
      itemStyle: { color: '#b62324' },
      label: { show: true, formatter: '✗', color: '#fff', fontSize: 9 },
    },
  ]
}

const markerLegend = () => (isTrade.value ? ['K线', '买入', '卖出'] : ['K线', '命中', '失误'])

const tooltipExtra = (i: number) => {
  const g = game.value
  if (!g) return ''
  if (isTrade.value) {
    const bu = tradeMarks.value.buys.find((x: any) => g.bars[i] && x.value[0] === g.bars[i].date)
    if (bu) return `<br/><span style="color:#e3b341">B 买入 ${bu.shares}股 @${bu.price}</span>`
    const se = tradeMarks.value.sells.find((x: any) => g.bars[i] && x.value[0] === g.bars[i].date)
    if (se)
      return `<br/><span style="color:${palette.accent}">S 卖出 ${se.shares}股 @${se.price} · ${se.pnl >= 0 ? '盈利' : '亏损'}${se.pnl}(${se.pnl_pct}%)</span>`
    return ''
  }
  const mv = verdictData.value.hit.find((x: any) => x.day === i)
  const mm = verdictData.value.miss.find((x: any) => x.day === i)
  if (mv) return `<br/><span style="color:${palette.accent}">★ 预测${mv.predict === 'up' ? '涨' : '跌'} ✓</span>`
  if (mm) return `<br/><span style="color:${palette.down}">✗ 预测${mm.predict === 'up' ? '涨' : '跌'}，实际${mm.predict === 'up' ? '跌' : '涨'}</span>`
  return ''
}

const klineOption = computed(() => {
  const g = game.value
  if (!g || (g.session.mode || 'daily') !== 'daily') return null
  const bars = g.bars
  const dates = bars.map((b) => b.date)
  // 涨停标注：K 线展示用前复权，但涨停必须用「不复权原始价 + 除权参考价」。
  // 新会话 bars 带 raw_*/ref_close；旧会话没有时退回复权价近似（保持兼容）。
  const marks = bars.map((b, i) => {
    const anyB = b as any
    const base = anyB.ref_close ?? (i > 0 ? ((bars[i - 1] as any).raw_close ?? bars[i - 1].close) : null)
    if (base == null) return { price: null, sealed: false, touched: false }
    return limitUpOf(
      base,
      { close: anyB.raw_close ?? b.close, high: anyB.raw_high ?? b.high },
      g.shown_code,
      g.shown_name,
    )
  })
  const candle = bars.map((b, i) => {
    const base = [b.open, b.close, b.low, b.high]
    const m = marks[i]
    if (!m.touched) return base
    return {
      value: base,
      itemStyle: {
        color: palette.up, color0: palette.down,
        borderColor: palette.gold, borderColor0: palette.gold,
        borderWidth: m.sealed ? 2.5 : 1.5,
      },
    }
  })
  const vols = bars.map((b) => ({
    value: b.volume,
    itemStyle: { color: b.close >= b.open ? palette.up : palette.down },
  }))
  const fmtDate = (d: string) => (d.length >= 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}` : d)
  const formatter = (params: any[]) => {
    const k = params.find((p: any) => p.seriesType === 'candlestick')
    if (!k) return ''
    const i = k.dataIndex as number
    const b = bars[i]
    if (!b) return ''
    const { open: o, high: h, low: l, close: c } = b
    const prev = i > 0 ? bars[i - 1].close : null
    const pct = (b as any).pct
    let s = `日期：${fmtDate(dates[i])}`
    if (pct != null) s += `<br/>涨跌幅：${Number(pct).toFixed(2)}%`
    else if (prev) s += `<br/>涨跌幅：${((c - prev) / prev * 100).toFixed(2)}%`
    s += `<br/>开盘：${o} 高：${h}<br/>低：${l} 收：${c}`
    const m = marks[i]
    if (m?.price != null && m.touched) {
      s += m.sealed
        ? `<br/><span style="color:${palette.gold};font-weight:600">⚑ 涨停 ${m.price.toFixed(2)}（封板）</span>`
        : `<br/><span style="color:${palette.gold}">⚑ 盘中触板 ${m.price.toFixed(2)}</span>`
    }
    s += tooltipExtra(i)
    const v = params.find((p: any) => p.seriesType === 'bar')
    if (v) s += `<br/>成交量：${(v.value as number).toLocaleString()}`
    return s
  }
  const limitPoints = marks
    .map((m, i) => (m.sealed ? { coord: [i, bars[i].high], value: '停' } : null))
    .filter((x): x is { coord: [number, number]; value: string } => x != null)
  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: [
      { left: 58, right: 22, top: 24, height: '56%' },
      { left: 58, right: 22, top: '76%', height: '12%' },
    ],
    tooltip: { trigger: 'axis', axisPointer: { type: 'cross' }, formatter },
    legend: {
      top: 0, right: 6,
      textStyle: { color: palette.text, fontSize: 11 },
      data: markerLegend(),
    },
    xAxis: [
      {
        type: 'category', data: dates, gridIndex: 0, boundaryGap: true,
        axisLine: { lineStyle: { color: palette.line } },
        axisLabel: {
          color: palette.text, fontSize: 10,
          formatter: (d: string) => (hideAxisLabels.value ? '' : d.slice(4)),
        },
      },
      {
        type: 'category', data: dates, gridIndex: 1,
        axisLine: { lineStyle: { color: palette.line } }, axisLabel: { show: false },
      },
    ],
    yAxis: [
      {
        scale: true, gridIndex: 0,
        splitLine: { lineStyle: { color: palette.split } },
        axisLabel: { color: palette.text, fontSize: 11 },
      },
      {
        gridIndex: 1, splitLine: { show: false }, axisLabel: { show: false },
      },
    ],
    dataZoom: [
      { type: 'inside', xAxisIndex: [0, 1], start: 0, end: 100 },
      {
        type: 'slider', xAxisIndex: [0, 1], bottom: 2, height: 16,
        start: 0, end: 100,
        borderColor: palette.line,
        fillerColor: 'rgba(88,166,255,0.25)',
        textStyle: { color: palette.text, fontSize: 10 },
      },
    ],
    series: [
      {
        type: 'candlestick', name: 'K线', data: candle, xAxisIndex: 0, yAxisIndex: 0,
        itemStyle: {
          color: palette.up, color0: palette.down,
          borderColor: palette.up, borderColor0: palette.down,
        },
        markPoint: {
          silent: true,
          symbol: 'triangle',
          symbolSize: 9,
          symbolOffset: [0, -8],
          itemStyle: { color: palette.gold },
          label: {
            show: true, position: 'top', distance: 2,
            formatter: '停', color: palette.gold, fontSize: 10, fontWeight: 'bold' as const,
          },
          data: limitPoints,
        },
      },
      {
        type: 'bar', name: '成交量', data: vols, xAxisIndex: 1, yAxisIndex: 1,
      },
      ...markerSeries(),
    ],
  }
})

const intradayOption = computed(() => {
  const g = game.value
  if (!g || (g.session.mode || 'daily') !== 'intraday') return null
  const bars = g.bars
  const labels = bars.map((b) => b.date)
  const prices = bars.map((b) => b.close)
  const avgs = bars.map((b) => (b.amount != null && b.volume ? b.amount / (b.volume * 100) : null))
  const fmtDate = (d: string) => (d.length >= 4 ? `${d.slice(0, 2)}:${d.slice(2, 4)}` : d)
  const formatter = (params: any[]) => {
    const p = params.find((x: any) => x.seriesType === 'line' && x.seriesName === '分时')
    if (!p) return ''
    const i = p.dataIndex as number
    return `<b>${fmtDate(labels[i])}</b><br/>分时价：${prices[i]}${tooltipExtra(i)}`
  }
  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: [
      { left: 58, right: 22, top: 24, height: '58%' },
      { left: 58, right: 22, top: '78%', height: '12%' },
    ],
    tooltip: { trigger: 'axis', axisPointer: { type: 'cross' }, formatter },
    legend: {
      top: 0, right: 6,
      textStyle: { color: palette.text, fontSize: 11 },
      data: ['分时', '均价', ...markerLegend().slice(1)],
    },
    xAxis: [
      {
        type: 'category', data: labels, gridIndex: 0, boundaryGap: false,
        axisLine: { lineStyle: { color: palette.line } },
        axisLabel: {
          color: palette.text, fontSize: 10,
          formatter: (d: string) => (hideAxisLabels.value ? '' : fmtDate(d)),
        },
      },
      {
        type: 'category', data: labels, gridIndex: 1,
        axisLine: { lineStyle: { color: palette.line } }, axisLabel: { show: false },
      },
    ],
    yAxis: [
      {
        scale: true, gridIndex: 0,
        splitLine: { lineStyle: { color: palette.split } },
        axisLabel: { color: palette.text, fontSize: 11 },
      },
      {
        gridIndex: 1, splitLine: { show: false }, axisLabel: { show: false },
      },
    ],
    dataZoom: [
      { type: 'inside', xAxisIndex: [0, 1], start: 0, end: 100 },
      {
        type: 'slider', xAxisIndex: [0, 1], bottom: 2, height: 16,
        start: 0, end: 100,
        borderColor: palette.line,
        fillerColor: 'rgba(88,166,255,0.25)',
        textStyle: { color: palette.text, fontSize: 10 },
      },
    ],
    series: [
      {
        type: 'line', name: '分时', data: prices, xAxisIndex: 0, yAxisIndex: 0,
        showSymbol: false, lineStyle: { color: palette.accent, width: 1.5 },
      },
      {
        type: 'line', name: '均价', data: avgs, xAxisIndex: 0, yAxisIndex: 0,
        showSymbol: false, lineStyle: { color: palette.gold, width: 1, type: 'dashed' },
      },
      {
        type: 'bar', name: '成交量', data: bars.map((b, i) => ({
          value: b.volume,
          itemStyle: {
            color: (prices[i] ?? 0) >= (i > 0 ? (prices[i - 1] ?? 0) : (prices[0] ?? 0)) ? palette.up : palette.down,
          },
        })), xAxisIndex: 1, yAxisIndex: 1,
      },
      ...markerSeries(),
    ],
  }
})

// 模拟交易：资产曲线 vs 初始资金
const equityOption = computed(() => {
  const g = game.value
  if (!g || !isTrade.value) return null
  const capital0 = g.session.capital || 200000
  const pts = g.steps.filter((s) => s.assets != null)
  if (!pts.length) return null
  const labels = pts.map((s) => (s.date && s.date.length > 6 ? s.date.slice(4, 8) : s.date || ''))
  const assets = pts.map((s) => s.assets)
  const lastAssets = assets[assets.length - 1] ?? capital0
  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: { left: 62, right: 20, top: 24, bottom: 28 },
    tooltip: {
      trigger: 'axis',
      formatter: (ps: any[]) => `${g.bars[0]?.date ? '' : ''}第 ${ps[0].dataIndex + 1} 根<br/>资产：${(ps[0].value as number).toLocaleString()}`,
    },
    legend: {
      top: 0, right: 6,
      textStyle: { color: palette.text, fontSize: 11 },
      data: ['资产', '初始资金'],
    },
    xAxis: {
      type: 'category', data: labels,
      axisLine: { lineStyle: { color: palette.line } },
      axisLabel: { color: palette.text, fontSize: 10 },
    },
    yAxis: {
      scale: true,
      splitLine: { lineStyle: { color: palette.split } },
      axisLabel: { color: palette.text, fontSize: 11 },
    },
    series: [
      {
        type: 'line', name: '资产', data: assets,
        showSymbol: false, lineStyle: { color: lastAssets >= capital0 ? palette.up : palette.down, width: 1.6 },
        areaStyle: { opacity: 0.08 },
      },
      {
        type: 'line', name: '初始资金', data: assets.map(() => capital0),
        showSymbol: false, lineStyle: { color: palette.text, width: 1, type: 'dashed' },
      },
    ],
  }
})

const option = computed(() => klineOption.value ?? intradayOption.value)
const modeLabel = computed(() =>
  game.value ? `${styleOf(game.value) === 'trade' ? '模拟交易' : '纯判断'} · ${(game.value.session.mode || 'daily') === 'intraday' ? '分时' : '日线'}` : '',
)

const blindLabel = computed(() => (game.value?.blind ? (blinded.value ? '盲盘·未揭晓' : '盲盘·已揭晓') : '明盘'))

const posLabel = computed(() => {
  const g = game.value
  if (!g) return ''
  return g.session.position ? `${g.session.position} 股` : '空仓'
})
</script>

<template>
  <div>
    <h1 class="page-title">模拟游戏</h1>
    <div class="page-sub">
      盲K训练：隐藏未来K线逐根揭示 · 纯判断练盘感 / 模拟交易练资金与收益
    </div>

    <div class="panel mb16">
      <h3>新训练</h3>
      <div class="toolbar" style="margin-bottom: 0; align-items: flex-end; gap: 12px; flex-wrap: wrap">
        <label class="field">
          <span>玩法</span>
          <select v-model="playStyle">
            <option value="verdict">纯判断（命中率）</option>
            <option value="trade">模拟交易（收益）</option>
          </select>
        </label>
        <label class="field">
          <span>模式</span>
          <select v-model="mode">
            <option value="daily">日线盲K</option>
            <option value="intraday">当日分时</option>
          </select>
        </label>
        <label v-if="playStyle === 'trade'" class="field">
          <span>初始资金</span>
          <select v-model.number="capital">
            <option :value="100000">10 万</option>
            <option :value="200000">20 万</option>
            <option :value="500000">50 万</option>
            <option :value="1000000">100 万</option>
          </select>
        </label>
        <label class="field">
          <span>总根数</span>
          <select v-model.number="daysOpt">
            <option :value="30">30</option>
            <option :value="60">60</option>
            <option :value="120">120</option>
            <option :value="200">200</option>
          </select>
        </label>
        <label class="field">
          <span>预热根数</span>
          <select v-model.number="warmOpt">
            <option v-for="w in warmChoices()" :key="w" :value="w">{{ w }}</option>
          </select>
        </label>
        <label class="field" style="flex: 0 0 160px">
          <span>指定股票(可选)</span>
          <input v-model="code" placeholder="留空=随机抽取" />
        </label>
        <label class="field">
          <span>双盲隐藏名称日期</span>
          <button class="ghost" @click="blind = !blind">{{ blind ? '已隐藏 ✓' : '不隐藏' }}</button>
        </label>
        <button :disabled="loading" @click="newGame">
          <span v-if="loading" class="spin" />
          {{ loading ? '训练生成中…' : '开始训练' }}
        </button>
      </div>
      <div class="muted mt8" style="font-size: 12px">
        <template v-if="playStyle === 'verdict'">
          {{ mode === 'daily' ? '真实日线，随机抽历史片段，预热后逐根预测涨跌，统计命中率与连胜。' : '当日真实分时，逐分钟预测下一分钟涨跌，统计命中率。' }}
        </template>
        <template v-else>
          {{ mode === 'daily' ? '真实日线，逐根做 买入/卖出/观望，按收盘价成交，结算收益率并与「同期买入持有」基准对比。' : '当日真实分时逐分钟交易，同样带资金与收益对比。' }}
        </template>
      </div>
    </div>

    <div v-if="err" class="panel mb16" style="border-color: #f85149">
      <span class="up">错误：</span>{{ err }}
    </div>

    <!-- 当前训练详情 -->
    <template v-if="game">
      <div class="metric-row mb16">
        <div class="metric">
          <div class="label">标的{{ blinded ? ' (盲盘)' : '' }}</div>
          <div class="value">{{ game.shown_code }} <span class="muted" style="font-size: 12px">{{ game.shown_name }}</span></div>
        </div>
        <div class="metric">
          <div class="label">进度</div>
          <div class="value">{{ progress }}</div>
        </div>

        <template v-if="!isTrade">
          <div class="metric">
            <div class="label">平均命中率</div>
            <div class="value" :class="(game.stats.hit_rate ?? 0) >= 50 ? 'up' : 'down'">{{ fmtPct(game.stats.hit_rate) }}</div>
          </div>
          <div class="metric">
            <div class="label">命中 / 预测</div>
            <div class="value">{{ game.stats.correct }} / {{ game.stats.total }}</div>
          </div>
          <div class="metric">
            <div class="label">当前连胜</div>
            <div class="value accent">{{ game.stats.last_streak }}</div>
          </div>
          <div class="metric">
            <div class="label">最大连胜</div>
            <div class="value accent">{{ game.stats.max_streak }}</div>
          </div>
        </template>

        <template v-else>
          <div class="metric">
            <div class="label">本局收益率</div>
            <div class="value" :class="(game.stats.ret_pct ?? 0) >= 0 ? 'up' : 'down'">{{ fmtPct(game.stats.ret_pct) }}</div>
          </div>
          <div class="metric">
            <div class="label">总盈亏</div>
            <div class="value" :class="(game.stats.total_pnl ?? 0) >= 0 ? 'up' : 'down'">{{ fmtMoney(game.stats.total_pnl) }}</div>
          </div>
          <div class="metric">
            <div class="label">同期买持基准</div>
            <div class="value muted">{{ fmtPct(game.stats.bench_ret_pct) }}</div>
          </div>
          <div class="metric">
            <div class="label">超额收益</div>
            <div class="value" :class="(game.stats.excess_pct ?? 0) >= 0 ? 'up' : 'down'">{{ fmtPct(game.stats.excess_pct) }}</div>
          </div>
          <div class="metric">
            <div class="label">{{ isActive ? '持仓' : '交易笔数' }}</div>
            <div class="value">
              <template v-if="isActive">{{ posLabel }}</template>
              <template v-else>{{ game.stats.trade_count }} 笔</template>
            </div>
          </div>
          <div class="metric">
            <div class="label">{{ isActive && game.session.position ? '浮动盈亏' : '单笔胜率' }}</div>
            <div class="value" :class="(((isActive && game.session.position) ? floatPnl ?? 0 : game.stats.win_rate ?? 0) >= 0) ? 'up' : 'down'">
              <template v-if="isActive && game.session.position">{{ fmtMoney(floatPnl) }}</template>
              <template v-else>{{ fmtPct(game.stats.win_rate) }} <span class="muted" style="font-size: 11px">({{ game.stats.win_trades }}/{{ game.stats.trade_count }})</span></template>
            </div>
          </div>
        </template>
      </div>

      <div class="panel mb16">
        <div class="flex between center" style="flex-wrap: wrap; gap: 8px">
          <div>
            <h3 style="margin: 0; display: inline">{{ modeLabel }}</h3>
            <span class="pill accent" style="margin-left: 8px">
              {{ isFinished ? '已结算' : '进行中' }}
            </span>
            <span class="pill" style="margin-left: 6px">{{ blindLabel }}</span>
            <span class="muted" style="margin-left: 10px; font-size: 12px">
              {{ game.session.start_date }} → {{ game.session.end_date }}
            </span>
          </div>
          <div v-if="isActive" class="flex gap8">
            <template v-if="!isTrade">
              <button class="predict-up" @click="act('up')">▲ 预测涨</button>
              <button class="predict-down" @click="act('down')">▼ 预测跌</button>
            </template>
            <template v-else>
              <button class="buy" :disabled="game.session.position > 0" @click="actTrade('buy')">买入</button>
              <button class="sell" :disabled="game.session.position === 0" @click="actTrade('sell')">卖出</button>
              <button class="ghost" @click="actTrade('hold')">观望</button>
            </template>
            <button class="ghost" title="提前结束，查看成绩并揭晓标的" @click="finish">结束训练</button>
          </div>
        </div>

        <div v-if="isActive && !isTrade && lastResult" class="mt8" style="font-size: 13px">
          <span v-if="lastResult.hit" class="up">✓ 上次预测命中：你猜{{ lastResult.up ? '涨' : '跌' }}，对了</span>
          <span v-else class="down">✗ 上次预测未中：你猜{{ lastResult.up ? '涨' : '跌' }}，实际{{ lastResult.up ? '跌' : '涨' }}</span>
        </div>
        <div v-if="isActive && isTrade && lastTrade" class="mt8" style="font-size: 13px">
          <span class="accent">· 本次操作：{{ lastTrade }}</span>
          <span class="muted" style="margin-left: 10px">持仓 {{ posLabel }} · 现金 {{ fmtMoney(game.session.cash) }}</span>
        </div>

        <div v-if="!option && game.bars.length" class="empty mt8">图表加载中…</div>
        <EChart v-else-if="option && game.bars.length" :option="option" height="min(460px, 62vh)" />
        <div v-else class="empty">暂无K线数据</div>

        <div v-if="isTrade && equityOption" class="mt8">
          <div class="muted" style="font-size: 12px; margin-bottom: 4px">资产曲线</div>
          <EChart :option="equityOption" height="180px" />
        </div>

        <div class="muted mt8" style="font-size: 11px">
          <template v-if="!isTrade">✓ 蓝针=预测命中 · ✗ 红针=预测失误（预测针对已揭示的下一根K线）</template>
          <template v-else>B=买入 · S=卖出（按当日/当前收盘价成交，含佣金与印花税）</template>
        </div>
      </div>

      <div v-if="isFinished && (game.stats.total || isTrade)" class="panel mb16">
        <h3>本局成绩</h3>
        <div class="metric-row" style="grid-template-columns: repeat(auto-fit, minmax(150px, 1fr))">
          <template v-if="!isTrade">
            <div class="metric">
              <div class="label">预测次数</div>
              <div class="value">{{ game.stats.total }}</div>
            </div>
            <div class="metric">
              <div class="label">命中次数</div>
              <div class="value up">{{ game.stats.correct }}</div>
            </div>
            <div class="metric">
              <div class="label">命中率</div>
              <div class="value" :class="(game.stats.hit_rate ?? 0) >= 50 ? 'up' : 'down'">{{ fmtPct(game.stats.hit_rate) }}</div>
            </div>
            <div class="metric">
              <div class="label">最大连胜</div>
              <div class="value accent">{{ game.stats.max_streak }} 连</div>
            </div>
          </template>
          <template v-else>
            <div class="metric">
              <div class="label">最终资产</div>
              <div class="value">{{ fmtMoney(game.stats.final_assets) }}</div>
            </div>
            <div class="metric">
              <div class="label">收益率</div>
              <div class="value" :class="(game.stats.ret_pct ?? 0) >= 0 ? 'up' : 'down'">{{ fmtPct(game.stats.ret_pct) }}</div>
            </div>
            <div class="metric">
              <div class="label">同期买持基准</div>
              <div class="value muted">{{ fmtPct(game.stats.bench_ret_pct) }}</div>
            </div>
            <div class="metric">
              <div class="label">超额收益</div>
              <div class="value" :class="(game.stats.excess_pct ?? 0) >= 0 ? 'up' : 'down'">{{ fmtPct(game.stats.excess_pct) }}</div>
            </div>
            <div class="metric">
              <div class="label">最大回撤</div>
              <div class="value down">{{ fmtPct(game.stats.max_drawdown) }}</div>
            </div>
            <div class="metric">
              <div class="label">交易 / 胜率</div>
              <div class="value">{{ game.stats.trade_count }} 笔 · {{ fmtPct(game.stats.win_rate) }}</div>
            </div>
          </template>
          <div class="metric">
            <div class="label">标的是谁</div>
            <div class="value">{{ game.shown_code }} {{ game.shown_name }}</div>
          </div>
        </div>
        <div class="mt8 muted" style="font-size: 12px">
          <template v-if="!isTrade">涨跌方向长期命中率高于 50%，说明你的看盘直觉有效。</template>
          <template v-else>超额收益 = 你的收益率 − 同期买入持有收益率；跑赢基准才说明交易择时创造了 value。</template>
        </div>
      </div>
    </template>

    <div v-else-if="!loading && !err" class="empty">选择一局训练回看，或「开始训练」</div>

    <!-- 历史战绩 -->
    <div class="panel">
      <h3>训练记录 <span class="tag">{{ total }} 局</span></h3>
      <div v-if="!history.length" class="empty" style="padding: 24px 0">暂无记录，点击上方「开始训练」</div>
      <div v-else class="table-wrap" style="max-height: 320px">
        <table>
          <thead>
            <tr>
              <th>ID</th><th>玩法</th><th>模式</th><th>代码</th><th>名称</th><th>根数</th><th>状态</th>
              <th>成绩</th><th>详情</th><th>操作</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="h in history"
              :key="h.id"
              :style="{ cursor: 'pointer', background: h.id === curId ? 'rgba(88,166,255,0.08)' : undefined }"
              @click="loadDetail(h.id)"
            >
              <td class="muted">#{{ h.id }}</td>
              <td>
                <span class="pill">{{ (h.style || 'verdict') === 'trade' ? '模拟交易' : '纯判断' }}</span>
              </td>
              <td><span class="pill">{{ h.mode === 'intraday' ? '分时' : '日线' }}</span></td>
              <td>{{ h.code }}</td>
              <td>{{ h.name }}</td>
              <td>{{ h.days }}{{ h.mode === 'intraday' ? '分钟' : '根' }}</td>
              <td>
                <span :class="h.status === 'active' ? 'pill accent' : 'pill'">
                  {{ h.status === 'active' ? '进行中' : '已结算' }}
                </span>
              </td>
              <td
                :class="
                  (h.style || 'verdict') === 'trade'
                    ? (h.metrics.ret_pct ?? 0) >= 0 ? 'up' : 'down'
                    : (h.metrics.hit_rate ?? 0) >= 50 ? 'up' : 'down'
                "
              >
                {{ h.final_ret_pct != null ? fmtPct(h.final_ret_pct) : '-' }}
              </td>
              <td>
                <template v-if="(h.style || 'verdict') === 'trade'">
                  {{ h.metrics.trade_count ?? 0 }} 笔
                  <span class="muted" style="font-size: 11px">
                    · 超额 {{ fmtPct(h.metrics.excess_pct) }}
                  </span>
                </template>
                <template v-else>{{ h.metrics.correct }} / {{ h.metrics.total }}</template>
              </td>
              <td>
                <div class="flex gap8" style="justify-content: flex-end">
                  <button
                    class="ghost"
                    style="padding: 2px 6px"
                    @click.stop="confirmingDelete = confirmingDelete === h.id ? null : h.id"
                  >
                    删除
                  </button>
                </div>
                <div v-if="confirmingDelete === h.id" class="flex gap8 mt4" style="font-size: 12px">
                  <span>确认？</span>
                  <button class="ghost down" style="padding: 2px 8px" @click.stop="delGame(h.id)">是</button>
                  <button class="ghost" style="padding: 2px 8px" @click.stop="confirmingDelete = null">否</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <div v-if="pages > 1" class="flex between center mt8" style="font-size: 12px">
        <span class="muted">第 {{ page }} / {{ pages }} 页 · 共 {{ total }} 局</span>
        <div class="flex gap8 center">
          <button class="ghost" style="padding: 2px 10px" :disabled="page <= 1" @click="goPage(1)">« 首页</button>
          <button class="ghost" style="padding: 2px 10px" :disabled="page <= 1" @click="goPage(page - 1)">‹ 上一页</button>
          <button class="ghost" style="padding: 2px 10px" :disabled="page >= pages" @click="goPage(page + 1)">下一页 ›</button>
          <button class="ghost" style="padding: 2px 10px" :disabled="page >= pages" @click="goPage(pages)">末页 »</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.predict-up,
.sell {
  background: #f85149;
  border-color: #f85149;
}
.predict-up:hover,
.sell:hover {
  background: #ff6a61;
}
.predict-down,
.buy {
  background: #3fb950;
  border-color: #3fb950;
}
.predict-down:hover,
.buy:hover {
  background: #56d364;
}
.buy:disabled,
.sell:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
</style>