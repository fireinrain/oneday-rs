<script setup lang="ts">
import { ref, watch, computed, nextTick } from 'vue'
import { api } from '../api'
import EChart from './EChart.vue'
import { usePalette } from '../theme'
import { limitUpOf, type LimitUpInfo } from '../utils/limitUp'
import { openEmKline } from '../klineSwitch'

const props = defineProps<{
  code: string
  name?: string
  start?: string
  end?: string
  kind?: 'stock' | 'index'
  /** 东财 market；指数同码不同市场时由调用方显式传入 */
  market?: string | number
  /** 与东财弹窗一致的宽版尺寸（1320px） */
  wide?: boolean
}>()
const emit = defineEmits<{ (e: 'close'): void }>()

/** 切换到东方财富 iframe：先关闭自己，再由全局 Host 打开东财弹窗。 */
function switchToEastmoney() {
  emit('close')
  openEmKline({ code: props.code, name: props.name, market: props.market, kind: props.kind, wide: props.wide })
}

const loading = ref(false)
const kline = ref<any[]>([])
const err = ref('')
const chartInstance = ref<any>(null)

// 区间统计
const rangeStats = ref<{
  startDate: string
  endDate: string
  startPrice: number
  endPrice: number
  changePct: number
  highPrice: number
  lowPrice: number
  amplitude: number
  totalVolume: number
  avgVolume: number
  tradingDays: number
} | null>(null)

// 点选状态：selecting=是否处于选点模式，pickStart=第一次点击的 K 线索引，
// rangeIdx=已确认区间的起止索引（供图上高亮用，比用日期字符串反查索引可靠）。
const selecting = ref(false)
const pickStart = ref<number | null>(null)
const rangeIdx = ref<{ start: number; end: number } | null>(null)

const rangeBtnLabel = computed(() => {
  if (selecting.value) return '取消选择'
  return rangeStats.value ? '重新统计' : '区间统计'
})
const pickHint = computed(() => {
  if (!selecting.value) return ''
  const s = pickStart.value
  if (s == null) return '请点击起始日期的 K 线'
  const d = kline.value[s]?.date
  return `已选起点 ${d || ''}，请点击结束日期的 K 线`
})

async function load() {
  if (!props.code) return
  loading.value = true
  err.value = ''
  // 切换标的：清空选点与旧统计，避免把上一只票的区间套到新票上
  selecting.value = false
  pickStart.value = null
  rangeIdx.value = null
  rangeStats.value = null
  try {
    if (props.kind === 'index') {
      // 指数不在本地股票池，直接走腾讯远程日K
      const r = await api.indicesKline(props.code, 240)
      kline.value = r.kline
      err.value = r.kline.length ? '' : '指数暂无日线数据'
    } else {
      const r = await api.kline(props.code, props.start, props.end)
      kline.value = r.kline
      err.value = r.error || ''
    }
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    loading.value = false
  }
}

watch(() => props.code, load, { immediate: true })

// 涨停标注：逐根K线基于前一根收盘判涨停（指数无涨跌停，跳过）。
// 这是全项目唯一的自绘日K组件，11 处入口共用这一份标注逻辑。
//
// 展示用前复权价，但涨停判定必须用**不复权原始价 + 除权参考价**：
// 后端每行附带 raw_open/high/low/close 与 ref_close（昨收按因子换算到当日、
// 四舍五入到分，除权日即交易所除权参考价）。拿复权后的昨收硬乘 1.1 会在
// 除权日多出一个假涨停/漏掉真涨停。
const EMPTY_MARK: LimitUpInfo = { price: null, sealed: false, touched: false }
const limitMarks = computed<LimitUpInfo[]>(() => {
  const rows = kline.value
  if (props.kind === 'index') return rows.map(() => EMPTY_MARK)
  return rows.map((r, i) => {
    const base =
      r.ref_close ??
      (i > 0 ? (rows[i - 1].raw_close ?? rows[i - 1].close) : null)
    if (base == null) return EMPTY_MARK
    return limitUpOf(
      base,
      { close: r.raw_close ?? r.close, high: r.raw_high ?? r.high },
      props.code,
      props.name,
    )
  })
})
const hasLimitUp = computed(() => limitMarks.value.some((m) => m.touched))

const weights = [1e8, 1e4]
const units = ['亿', '万']

function fmtVol(v: number) {
  if (v == null || isNaN(v)) return '-'
  for (let i = 0; i < weights.length; i++) if (v >= weights[i]) return (v / weights[i]).toFixed(2) + units[i]
  return String(Math.round(v))
}

function calcRangeStats(startIdx: number, endIdx: number) {
  const rows = kline.value
  if (!rows.length || startIdx < 0 || endIdx >= rows.length || startIdx > endIdx) {
    rangeIdx.value = null
    rangeStats.value = null
    return
  }

  const startRow = rows[startIdx]
  const endRow = rows[endIdx]
  const startPrice = startRow.open
  const endPrice = endRow.close

  let highPrice = -Infinity
  let lowPrice = Infinity
  let totalVolume = 0

  for (let i = startIdx; i <= endIdx; i++) {
    const r = rows[i]
    if (r.high > highPrice) highPrice = r.high
    if (r.low < lowPrice) lowPrice = r.low
    totalVolume += r.volume
  }

  const changePct = ((endPrice - startPrice) / startPrice) * 100
  const amplitude = ((highPrice - lowPrice) / startPrice) * 100
  const tradingDays = endIdx - startIdx + 1
  const avgVolume = totalVolume / tradingDays

  rangeIdx.value = { start: startIdx, end: endIdx }
  rangeStats.value = {
    startDate: startRow.date,
    endDate: endRow.date,
    startPrice,
    endPrice,
    changePct,
    highPrice,
    lowPrice,
    amplitude,
    totalVolume,
    avgVolume,
    tradingDays,
  }
}

function handleChartReady(chart: any) {
  chartInstance.value = chart
  // zrender 级点击：点在蜡烛、影线或空白处都触发，按鼠标横向位置换算日期索引，
  // 不必精确点中那根细蜡烛——这正是原来拖 dataZoom 滑块「非常不好操作」的根源。
  // 只在选点模式下生效；dataZoom 的拖拽/滚轮不会被当成 click，不会误触发。
  chart.getZr().on('click', (ev: any) => {
    if (!selecting.value) return
    const rows = kline.value
    if (!rows.length) return
    const x = ev.offsetX
    const y = ev.offsetY
    // 只认主图 K 线区，排除成交量图/底部滑块/坐标轴上的点击
    if (!chart.containPixel({ gridIndex: 0 }, [x, y])) return
    const coord = chart.convertFromPixel({ gridIndex: 0 }, [x, y])
    if (!coord || !isFinite(coord[0])) return
    let idx = Math.round(coord[0])
    idx = Math.max(0, Math.min(rows.length - 1, idx))
    onPick(idx)
  })
}

function startSelect() {
  selecting.value = true
  pickStart.value = null
  rangeIdx.value = null
  rangeStats.value = null
}

function cancelSelect() {
  selecting.value = false
  pickStart.value = null
}

function onRangeBtn() {
  if (selecting.value) cancelSelect()
  else startSelect()
}

function onPick(idx: number) {
  if (pickStart.value == null) {
    pickStart.value = idx
    return
  }
  // 第二次点击若早于第一次，自动按时间先后排序
  const startIdx = Math.min(pickStart.value, idx)
  const endIdx = Math.max(pickStart.value, idx)
  calcRangeStats(startIdx, endIdx)
  selecting.value = false
  pickStart.value = null
}

const option = computed(() => {
  const rows = kline.value
  const UP = usePalette().up
  const DOWN = usePalette().down
  const axis = usePalette()
  const GOLD = axis.gold
  const dates = rows.map((r) => r.date)
  // 涨停K线：金色描边（封板粗、盘中触板细），实体仍保留红涨绿跌语义；
  // 封板额外在K线上方打一个金色三角标，tooltip 里写清涨停价与封板状态。
  const candle = rows.map((r, i) => {
    const base = [r.open, r.close, r.low, r.high]
    const m = limitMarks.value[i]
    if (!m?.touched) return base
    return {
      value: base,
      itemStyle: {
        color: UP,
        color0: DOWN,
        borderColor: GOLD,
        borderColor0: GOLD,
        borderWidth: m.sealed ? 2.5 : 1.5,
      },
    }
  })
  const vols = rows.map((r) => ({
    value: r.volume,
    itemStyle: { color: r.close >= r.open ? UP : DOWN },
  }))
  const formatter = (params: any[]) => {
    const k = params.find((p) => p.seriesType === 'candlestick')
    if (!k) return ''
    const i = k.dataIndex as number
    const r = rows[i]
    if (!r) return ''
    const { open: o, close: c, low: l, high: h } = r
    let s = `<b>${k.axisValueLabel}</b><br/>开盘：${o}<br/>收盘：${c}<br/>最低：${l}<br/>最高：${h}`
    // 真实涨跌幅优先用后端 pct（按除权参考价算，除权日也正确）；缺失时退回复权价环比
    let chg: number | null = null
    if (typeof r.pct === 'number' && isFinite(r.pct)) chg = r.pct
    else if (i > 0 && rows[i - 1]?.close) chg = ((c - rows[i - 1].close) / rows[i - 1].close) * 100
    if (chg != null) {
      const col = chg >= 0 ? UP : DOWN
      s += `<br/>涨跌幅：<span style="color:${col};font-weight:600">${chg >= 0 ? '+' : ''}${chg.toFixed(2)}%</span>`
    }
    const m = limitMarks.value[i]
    if (m?.price != null && m.touched) {
      s += m.sealed
        ? `<br/><span style="color:${GOLD};font-weight:600">⚑ 涨停 ${m.price.toFixed(2)}（封板）</span>`
        : `<br/><span style="color:${GOLD}">⚑ 盘中触板 ${m.price.toFixed(2)}</span>`
    }
    const v = params.find((p) => p.seriesType === 'bar')
    if (v) s += `<br/>成交量：${fmtVol(v.value as number)}`
    return s
  }
  const limitPoints = limitMarks.value
    .map((m, i) => (m.sealed ? { coord: [i, rows[i].high], value: '停' } : null))
    .filter((x): x is { coord: [number, number]; value: string } => x != null)

  // 区间高亮：确认后画半透明区间 + 起止竖线；只点了起点时先画起点竖线。
  // 用 xAxis 的类目值（日期字符串）定位，比索引更稳，且 dataZoom 缩放后仍对齐。
  let markAreaData: any[] = []
  let markLineData: any[] = []
  if (selecting.value && pickStart.value != null && rows[pickStart.value]) {
    const d = rows[pickStart.value].date
    markLineData = [{ xAxis: d, name: d }]
  } else if (!selecting.value && rangeIdx.value && rows[rangeIdx.value.start] && rows[rangeIdx.value.end]) {
    const ds = rows[rangeIdx.value.start].date
    const de = rows[rangeIdx.value.end].date
    markAreaData = [[{ xAxis: ds }, { xAxis: de }]]
    markLineData = [{ xAxis: ds, name: ds }, { xAxis: de, name: de }]
  }

  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: [
      { left: 50, right: 20, top: 30, height: '52%' },
      { left: 50, right: 20, top: '68%', height: '12%' },
    ],
    tooltip: { trigger: 'axis', axisPointer: { type: 'cross' }, formatter },
    xAxis: [
      {
        type: 'category',
        data: dates,
        gridIndex: 0,
        boundaryGap: true,
        axisLine: { lineStyle: { color: axis.line } },
        axisLabel: { color: axis.text, fontSize: 11 },
      },
      {
        type: 'category',
        data: dates,
        gridIndex: 1,
        axisLine: { lineStyle: { color: axis.line } },
        axisLabel: { show: false },
      },
    ],
    yAxis: [
      {
        scale: true,
        gridIndex: 0,
        splitLine: { lineStyle: { color: axis.split } },
        axisLabel: { color: axis.text, fontSize: 11 },
      },
      {
        gridIndex: 1,
        splitLine: { show: false },
        axisLabel: { show: false },
      },
    ],
    dataZoom: [
      { type: 'inside', xAxisIndex: [0, 1], start: 40, end: 100 },
      {
        type: 'slider',
        xAxisIndex: [0, 1],
        bottom: 6,
        height: 22,
        start: 40,
        end: 100,
        borderColor: axis.line,
        fillerColor: 'rgba(88,166,255,0.35)',
        textStyle: { color: axis.text, fontSize: 10 },
      },
    ],
    series: [
      {
        type: 'candlestick',
        name: 'K线',
        data: candle,
        xAxisIndex: 0,
        yAxisIndex: 0,
        itemStyle: {
          color: UP,
          color0: DOWN,
          borderColor: UP,
          borderColor0: DOWN,
        },
        // 封板日三角标；触板未封只留细金边，免得整张图被标记塞满
        markPoint: {
          silent: true,
          symbol: 'triangle',
          symbolSize: 9,
          symbolOffset: [0, -8],
          itemStyle: { color: GOLD },
          label: {
            show: true,
            position: 'top',
            distance: 2,
            formatter: '停',
            color: GOLD,
            fontSize: 10,
            fontWeight: 'bold' as const,
          },
          data: limitPoints,
        },
        // 区间统计高亮：半透明色带 + 起止虚线（选点中也显示起点线）
        markArea: {
          silent: true,
          itemStyle: { color: axis.accent, opacity: 0.12 },
          data: markAreaData,
        },
        markLine: {
          silent: true,
          symbol: ['none', 'none'],
          lineStyle: { color: axis.accent, type: 'dashed', width: 1.5 },
          label: {
            show: true,
            position: 'end',
            color: axis.accent,
            fontSize: 10,
            formatter: (p: any) => String(p.name || ''),
          },
          data: markLineData,
        },
      },
      {
        type: 'bar',
        name: '成交量',
        data: vols,
        xAxisIndex: 1,
        yAxisIndex: 1,
      },
    ],
  }
})
</script>

<template>
  <div class="kline-modal" @click.self="emit('close')">
    <div class="kline-box kline-chart-box" :class="{ wide }">
      <div class="flex between center mb16">
        <h3 style="margin: 0">
          {{ code }} <span class="muted">{{ name }}</span> · 日线（前复权）
        </h3>
        <div class="header-actions">
          <button class="ghost sm" @click="onRangeBtn">{{ rangeBtnLabel }}</button>
          <button class="ghost sm" title="切换到东方财富 K 线弹窗" @click="switchToEastmoney">东财K</button>
          <button class="ghost" @click="emit('close')">关闭</button>
        </div>
      </div>
      <div v-if="loading" class="empty"><span class="spin" />加载日线…</div>
      <div v-else-if="!kline.length" class="empty">暂无日线数据{{ err ? '：' + err : '' }}</div>
      <template v-else>
        <div v-if="hasLimitUp" class="limit-legend">
          <span class="limit-line" />
          涨停标注：<b>粗金边 + ▲停</b> = 收盘封板，<b>细金边</b> = 盘中触板未封（悬停看涨停价）
        </div>
        <div v-if="selecting || rangeStats" class="range-hint-bar">
          <span v-if="selecting" class="range-hint picking-hint">{{ pickHint }}</span>
          <span v-else-if="rangeStats" class="range-hint">已统计区间，点「重新统计」可重选</span>
        </div>
        <div class="chart-wrap" :class="{ picking: selecting }">
          <EChart :option="option" height="560px" @chart-ready="handleChartReady" />
        </div>

        <!-- 区间统计 -->
        <div v-if="rangeStats" class="range-stats">
          <div class="stats-title">区间统计 · {{ rangeStats.startDate }} ~ {{ rangeStats.endDate }}</div>
          <div class="stats-grid">
            <div class="stat-item">
              <div class="stat-label">区间</div>
              <div class="stat-value">{{ rangeStats.startDate }} ~ {{ rangeStats.endDate }}</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">交易日</div>
              <div class="stat-value">{{ rangeStats.tradingDays }} 天</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">区间涨幅</div>
              <div class="stat-value" :class="rangeStats.changePct >= 0 ? 'up' : 'down'">
                {{ rangeStats.changePct >= 0 ? '+' : '' }}{{ rangeStats.changePct.toFixed(2) }}%
              </div>
            </div>
            <div class="stat-item">
              <div class="stat-label">最高价</div>
              <div class="stat-value">{{ rangeStats.highPrice.toFixed(2) }}</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">最低价</div>
              <div class="stat-value">{{ rangeStats.lowPrice.toFixed(2) }}</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">振幅</div>
              <div class="stat-value">{{ rangeStats.amplitude.toFixed(2) }}%</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">总成交量</div>
              <div class="stat-value">{{ fmtVol(rangeStats.totalVolume) }}</div>
            </div>
            <div class="stat-item">
              <div class="stat-label">日均成交量</div>
              <div class="stat-value">{{ fmtVol(rangeStats.avgVolume) }}</div>
            </div>
          </div>
        </div>
      </template>
    </div>
  </div>
</template>

<style scoped>
.limit-legend {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
  margin: -4px 0 8px;
  padding: 6px 8px;
  font-size: 11px;
  line-height: 1.5;
  color: var(--text-dim, #8b949e);
  border: 1px solid var(--border, #30363d);
  border-radius: 4px;
}
.limit-legend b {
  color: var(--gold, #d29922);
  font-weight: 600;
}
.limit-line {
  width: 14px;
  height: 0;
  border-top: 2px solid var(--gold, #d29922);
  flex: 0 0 auto;
}

.header-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}
.range-hint-bar {
  min-height: 16px;
  margin: -2px 0 6px;
}
.range-hint {
  font-size: 11px;
  color: var(--text-dim, #8b949e);
}
.picking-hint {
  color: var(--accent, #58a6ff);
  font-weight: 600;
}
.chart-wrap.picking,
.chart-wrap.picking :deep(canvas) {
  cursor: crosshair;
}

.range-stats {
  margin-top: 12px;
  padding: 12px;
  background: rgba(255, 255, 255, 0.05);
  border-radius: 6px;
  border: 1px solid var(--border, #30363d);
}

.stats-title {
  font-size: 13px;
  font-weight: 600;
  margin-bottom: 8px;
  color: var(--gold, #ffd700);
}

.stats-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(140px, 1fr));
  gap: 8px;
}

.stat-item {
  padding: 6px 8px;
  background: rgba(0, 0, 0, 0.2);
  border-radius: 4px;
}

.stat-label {
  font-size: 11px;
  color: var(--text-dim, #8b949e);
  margin-bottom: 2px;
}

.stat-value {
  font-size: 13px;
  font-weight: 500;
  color: var(--text, #c9d1d9);
}

/* 尺寸与东财 iframe 弹窗（EmChartModal 的 .em-chart-box）保持一致。 */
.kline-box.kline-chart-box {
  width: min(1180px, 96vw);
}
.kline-box.kline-chart-box.wide {
  width: min(1320px, 96vw);
}
</style>
