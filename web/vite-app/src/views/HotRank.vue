<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type HotRankLive, type HotRankRow, type HotRankSource } from '../api'
import EChart from '../components/EChart.vue'
import { usePoll } from '../composables/usePoll'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import { usePalette, useTheme } from '../theme'
import { isAdmin } from '../auth'

const loading = ref(false)
const live = ref<HotRankSource[]>([])
const ts = ref('')
const prevTs = ref<string | null>(null)
const timeLabel = ref('')
const err = ref('')
const snapTimes = ref<string[]>([])
const viewTs = ref('')
const sliderTimes = ref<string[]>([])   // 升序：左=过去，右=最新
const sliderIdx = ref(0)
const sliderLoading = ref(false)
const trendCode = ref('')
const trendName = ref('')
const trendSource = ref('ths')
const trendData = ref<{ time: string; rank: number | null; rate: number | null }[]>([])
const trendModal = ref(false)
const modal = ref<{ code: string; name: string } | null>(null)

// 全网热度列表 iframe 视图
const showHeatList = ref(false)
const HEAT_LIST_URL = 'http://wzslinker.top/companys/%E6%83%85%E7%BB%AA%E4%B8%BA%E7%8E%8B-01%E5%85%AB%E4%B8%80%E7%83%AD%E6%A6%9C.html'
// iframe 走本站同源反向代理，避免目标站 X-Frame-Options: SAMEORIGIN 拦截
const HEAT_LIST_IFRAME_SRC = '/api/hot-rank/heat-list'

function openHeatList() {
  modal.value = null
  klineModal.value = null
  trendModal.value = false
  showHeatList.value = true
}

function backToHotRank() {
  showHeatList.value = false
}

function openHeatInNewWindow() {
  window.open(HEAT_LIST_URL, '_blank', 'noopener,noreferrer')
}

// ---- 自选（热榜侧快捷关注，完整列表在 自选观察 页面）----
// 统一走共享 composable，与其它列表页保持一致（+自选 / 已自选，再点一次移除）。
const wl = useWatchlistToggle()

function addWlFromRow(row: HotRankRow) {
  void wl.toggle(row.code, row.name || '')
}

const evSource = ref('ths')
const evMode = ref<'line' | 'heat'>('line')
const evStocks = ref<{ code: string; name: string; latest: number | null }[]>([])
const evTimes = ref<string[]>([])
const evRanks = ref<(number | null)[][]>([])
const evLoading = ref(false)

const c = usePalette()
const { isDark } = useTheme()

/** 双击热榜股票时弹窗标题里的「名称 · 代码」，名称缺失则只显示代码 */
const trendLabel = computed(() =>
  trendName.value ? `${trendName.value} · ${trendCode.value}` : trendCode.value,
)

const fmtTime = (t: string) => {
  if (t.length !== 12 && t.length !== 14) return t
  return `${t.slice(4, 6)}-${t.slice(6, 8)} ${t.slice(8, 10)}:${t.slice(10, 12) || '00'}`
}

/** 回溯窗口跨度（天）：按库里真实快照的首末时点算，写死天数会随数据积累变过期 */
const spanDays = computed(() => {
  const ts = sliderTimes.value
  if (ts.length < 2) return 1
  const p = (t: string) => {
    const y = +t.slice(0, 4), mo = +t.slice(4, 6), d = +t.slice(6, 8)
    const h = +t.slice(8, 10), mi = +t.slice(10, 12) || 0
    return new Date(y, mo - 1, d, h, mi).getTime()
  }
  const days = (p(ts[ts.length - 1]) - p(ts[0])) / 86400000
  return Math.max(1, Math.ceil(days))
})

const fmtShort = (t: string) =>
  t.length === 14 ? `${t.slice(4, 6)}-${t.slice(6, 8)} ${t.slice(8, 10)}:${t.slice(10, 12)}`
    : t.length === 12 ? `${t.slice(4, 6)}-${t.slice(6, 8)} ${t.slice(8, 10)}:00`
    : t

function liveEnabled() {
  return !viewTs.value
}

async function apply(r: HotRankLive) {
  live.value = r.sources
  ts.value = r.ts
  prevTs.value = r.prev_ts
  timeLabel.value = r.time
}

async function loadLive(silent = false) {
  if (!silent) loading.value = true
  err.value = ''
  try {
    await apply(await api.hotRankLive())
  } catch (e: any) {
    if (!silent) {
      live.value = []
      err.value = e?.message
    }
  } finally {
    if (!silent) loading.value = false
  }
}

async function loadSnapshots() {
  try {
    const r = await api.hotRankSnapshots()
    // snapTimes 后端为倒序(最新在前)；滑条需升序(左=过去 右=最新)
    snapTimes.value = r.times
    const asc = [...r.times].sort()
    sliderTimes.value = asc
    sliderIdx.value = Math.max(0, asc.length - 1)   // 默认滑到最新
  } catch {
    snapTimes.value = []
    sliderTimes.value = []
    sliderIdx.value = 0
  }
}

async function onSliderChange() {
  if (!sliderTimes.value.length) return
  const t = sliderTimes.value[sliderIdx.value]
  if (!t) return
  if (sliderIdx.value >= sliderTimes.value.length - 1) {
    backToLive()
    return
  }
  sliderLoading.value = true
  await viewSnapshot(t)
  sliderLoading.value = false
}

async function viewSnapshot(t: string) {
  viewTs.value = t
  loading.value = true
  err.value = ''
  try {
    await apply(await api.hotRankHistory(t))
  } catch (e: any) {
    err.value = e?.message
  } finally {
    loading.value = false
  }
}

function backToLive() {
  viewTs.value = ''
  loadLive()
}

async function loadEvolution() {
  evLoading.value = true
  err.value = ''
  try {
    const r = await api.hotRankEvolution(evSource.value, 240)
    evTimes.value = r.times
    const withData = r.stocks
      .map((s) => ({
        code: s.code,
        name: s.name || s.code,
        data: s.series.map((p) => (p.rank ?? null)),
        latest: s.series.filter((p) => p.rank != null).pop()?.rank ?? null,
      }))
      .filter((s) => s.data.some((v) => v != null))
      .sort((a, b) => (a.latest ?? 999) - (b.latest ?? 999))
      .slice(0, 15)
    evStocks.value = withData.map((s) => ({ code: s.code, name: s.name, latest: s.latest }))
    evRanks.value = withData.map((s) => s.data)
  } catch (e: any) {
    err.value = e?.message
  } finally {
    evLoading.value = false
  }
}

function switchEv(s: string) {
  evSource.value = s
  loadEvolution()
}

function onEvClick(params: any) {
  if (!params || params.data == null) return
  // line 模式：data 是 {value, _yi}；heat 模式：data 是 [x, y, rank]
  const yi = evMode.value === 'line' ? params.data._yi : params.data?.[1] ?? params.dataIndex
  const item = yi != null ? evStocks.value[yi] : null
  if (item) openIntraday(item)
}

async function viewTrend(row: HotRankRow, source: string) {
  trendCode.value = row.code
  const name = (row.name || '').trim()
  trendName.value = name && name !== row.code ? name : ''
  trendSource.value = source
  trendModal.value = true
  try {
    const r = await api.hotRankTrend(row.code, source, 12)
    trendData.value = r.points.map((p) => ({
      time: p.time,
      rank: p.rank,
      rate: p.rate != null ? Number(p.rate) : null,
    }))
  } catch {
    trendData.value = []
  }
}

function closeTrend() {
  trendModal.value = false
}

let rowClickTimer: ReturnType<typeof setTimeout> | null = null

function onRowClick(row: HotRankRow, source: string) {
  if (rowClickTimer) clearTimeout(rowClickTimer)
  rowClickTimer = setTimeout(() => {
    rowClickTimer = null
    openIntraday(row)
  }, 250)
}

function onRowDblClick(row: HotRankRow, source: string) {
  if (rowClickTimer) {
    clearTimeout(rowClickTimer)
    rowClickTimer = null
  }
  viewTrend(row, source)
}

function openIntraday(row: { code: string; name?: string }) {
  modal.value = { code: row.code, name: row.name || '' }
}

const klineModal = ref<{ code: string; name: string } | null>(null)

function closeModal() {
  modal.value = null
}

const trendOption = computed(() => {
  const pts = trendData.value
  return {
    backgroundColor: 'transparent',
    animation: false,
    tooltip: {
      trigger: 'axis',
      formatter: (ps: any[]) => {
        const p = ps[0]
        const i = p.dataIndex as number
        const d = pts[i]
        if (!d) return ''
        return `<b>${d.time}</b><br/>名次：${d.rank ?? '—'}${d.rate != null ? `<br/>热度：${d.rate.toLocaleString()}` : ''}`
      },
    },
    legend: { top: 0, right: 6, textStyle: { color: c.text }, data: ['日度名次'] },
    grid: { left: 58, right: 30, top: 32, bottom: 28 },
    xAxis: {
      type: 'category', data: pts.map((p) => p.time),
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text, fontSize: 10 },
    },
    yAxis: {
      type: 'value', inverse: true,
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: { color: c.text, fontSize: 11 },
      min: 'dataMin', max: 'dataMax',
    },
    series: [
      {
        name: '日度名次',
        type: 'line', data: pts.map((p) => p.rank),
        showSymbol: true, symbolSize: 6,
        lineStyle: { color: c.accent, width: 1.8 },
        itemStyle: { color: c.accent },
        connectNulls: true,
      },
    ],
  }
})

const SOURCE_COLORS: Record<string, [string, string, string]> = {
  ths: ['#f85149', '#d29922', '#bc8cff'],
  dfcf: ['#58a6ff', '#d29922', '#bc8cff'],
  tgb: ['#3fb950', '#d29922', '#bc8cff'],
}

const EV_PALETTE = ['#58a6ff', '#f85149', '#3fb950', '#d29922', '#bc8cff', '#56d4dd', '#f778ba', '#e3b341', '#8b949e', '#79c0ff']

const evLineOption = computed(() => {
  const colors = SOURCE_COLORS[evSource.value] || SOURCE_COLORS.ths
  const maxRank = 15
  const x = evTimes.value.map(fmtShort)
  const series = evStocks.value.map((s, yi) => {
    const topColor = s.latest != null && s.latest >= 1 && s.latest <= 3 ? colors[Math.min(s.latest - 1, 2)] : null
    const isTop = !!topColor
    const color = EV_PALETTE[yi % EV_PALETTE.length]
    const data = evRanks.value[yi].map((v) =>
      v == null ? null : { value: v < 1 ? 1 : Math.min(v, maxRank), _yi: yi }
    )
    // 有效数据点数量：点数 <=1 时（如刚归档单档）非 top 的线没有 symbol 会不可见，统一开点
    const validPts = data.filter((v) => v != null).length
    const singleShot = validPts <= 1
    return {
      name: s.name,
      type: 'line' as const,
      data,
      connectNulls: true,
      showSymbol: isTop || singleShot,
      symbolSize: isTop ? 7 : singleShot ? 4 : 0,
      lineStyle: {
        width: isTop ? 3 : 1.6,
        opacity: 1,
        color: topColor || color,
      },
      itemStyle: { color: topColor || color },
      emphasis: {
        focus: 'series',
        lineStyle: { width: 3 },
      },
      label: singleShot
        ? { show: true, position: 'right', formatter: s.name, fontSize: 10, color: c.text }
        : { show: false },
      endLabel: isTop
        ? {
            show: true,
            formatter: s.name,
            color: topColor,
            fontSize: isTop ? 11 : 10,
            distance: 6,
          }
        : { show: false },
      z: isTop ? 10 : 1,
    }
  })
  return {
    backgroundColor: 'transparent',
    animation: false,
    tooltip: {
      trigger: 'axis',
      formatter: (ps: any[]) => {
        if (!ps.length) return ''
        const p = ps[0]
        const xi = p.dataIndex as number
        const cells = ps
          .map((q: any) => {
            const v = q.value
            return v == null ? null : `${q.marker}<b>${q.seriesName}</b> ${v}${v === 1 ? ' 👑' : ''}`
          })
          .filter((v: string | null) => v != null)
        return `<b>${x[xi]}</b><br/>${cells.join('<br/>')}`
      },
    },
    legend: { show: false },
    grid: { left: 40, right: 76, top: 28, bottom: 34 },
    xAxis: {
      type: 'category', data: x,
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text, fontSize: 10 },
    },
    yAxis: {
      type: 'value', inverse: true,
      min: 1, max: maxRank,
      splitLine: { lineStyle: { color: c.split } },
      axisLabel: {
        color: c.text, fontSize: 11,
        formatter: (v: number) => (v === 1 ? '1（榜首）' : String(v)),
      },
    },
    series,
  }
})

const evHeatOption = computed(() => {
  const maxRank = Math.max(1, ...evRanks.value.flat().filter((v) => v != null))
  const data: [number, number, number][] = []
  evRanks.value.forEach((row, yi) => {
    row.forEach((v, xi) => {
      if (v != null) data.push([xi, yi, v])
    })
  })
  // 深浅主题用不同的金色阶，远景色跟随当前主题底色（panel），避免新主题下撞色
  const heat = isDark.value ? ['#f5c26b', c.accent, c.panel] : ['#b8860b', c.accent, c.panel]
  return {
    backgroundColor: 'transparent',
    animation: false,
    tooltip: {
      position: (pt: any) => [pt[0] + 14, pt[1] + 60],
      formatter: (p: any) => {
        if (!p.value) return ''
        const [xi, yi, v] = p.value as [number, number, number]
        const s = evStocks.value[yi]
        return `${s ? s.name + ' ' : ''}${evTimes.value[xi] ? fmtShort(evTimes.value[xi]) : ''}<br/>名次 <b>${v}${v === 1 ? ' 👑' : ''}</b>`
      },
    },
    grid: { left: 110, right: 20, top: 30, bottom: 40 },
    xAxis: {
      type: 'category',
      data: evTimes.value.map(fmtShort),
      splitArea: { show: true },
      axisLabel: { color: c.text, fontSize: 9, rotate: 40 },
      axisLine: { lineStyle: { color: c.line } },
    },
    yAxis: {
      type: 'category',
      data: evStocks.value.map((s) => s.name),
      axisLabel: { color: c.text, fontSize: 11 },
      axisLine: { lineStyle: { color: c.line } },
      splitArea: { show: false },
    },
    visualMap: {
      min: 1,
      max: maxRank || 1,
      calculable: false,
      orient: 'horizontal',
      left: 'center',
      top: 'top',
      itemWidth: 10,
      itemHeight: 120,
      text: ['1', String(maxRank || 1)],
      textStyle: { color: c.text, fontSize: 10 },
      inRange: { color: heat },
    },
    series: [
      {
        name: '名次',
        type: 'heatmap',
        data,
        emphasis: {
          itemStyle: { borderColor: c.accent, borderWidth: 1 },
        },
      },
    ],
  }
})

const evOption = computed(() => (evMode.value === 'line' ? evLineOption.value : evHeatOption.value))

onMounted(async () => {
  await Promise.all([loadLive(), loadSnapshots()])
  loadEvolution()
})

async function silentRefresh() {
  try {
    await loadSnapshots()
    loadEvolution()
    if (liveEnabled()) await loadLive(true)
  } catch {
    // 静默刷新失败不影响当前视图
  }
}

// 5 分钟一轮的静默刷新，页面隐藏时停（见 composables/usePoll.ts）。
// immediate:false —— 首屏已由 loadRank 拉过主数据，这里是静默刷新，
// 没必要在挂载瞬间再打一次。
usePoll(silentRefresh, { interval: 5 * 60_000, mode: 'interval', immediate: false })

// ---- 自选（热榜侧快捷关注）----
</script>

<template>
  <div>
    <div class="flex between center wrap">
      <div>
        <div class="hr-title-row">
          <h1 class="page-title">全网热榜</h1>
          <button
            type="button"
            class="ghost sm hr-heat-btn"
            @click="showHeatList ? backToHotRank() : openHeatList()"
          >{{ showHeatList ? '← 切回全网热榜' : '查看全网热度列表' }}</button>
          <button
            v-if="showHeatList"
            type="button"
            class="ghost sm hr-heat-btn"
            @click="openHeatInNewWindow"
          >新窗口打开 ↗</button>
        </div>
        <div class="page-sub">同花顺 / 东方财富 / 淘股吧 热股榜 · 每25分钟快照 · 每5分钟自动刷新</div>
      </div>
      <div v-if="!showHeatList" class="toolbar" style="margin: 0">
        <div class="hr-slider">
          <span class="muted" style="font-size: 11px; white-space: nowrap">近{{ spanDays }}天</span>
          <input
            type="range"
            :min="0"
            :max="Math.max(0, sliderTimes.length - 1)"
            :value="sliderIdx"
            :disabled="!sliderTimes.length"
            @input="sliderIdx = Number(($event.target as HTMLInputElement).value)"
            @change="onSliderChange"
          />
          <span class="hr-slider-time" :class="{ 'is-live': liveEnabled() }">
            {{ liveEnabled() ? '实时（最新）' : fmtTime(sliderTimes[sliderIdx]) }}
            <span v-if="sliderLoading" class="spin" />
          </span>
        </div>
      </div>
    </div>

    <div v-if="showHeatList" class="hr-heat-frame-wrap">
      <div class="hr-heat-tip muted">页面通过本站同源代理加载；若长时间无法显示，可点击右上角「新窗口打开」。</div>
      <iframe
        :src="HEAT_LIST_IFRAME_SRC"
        class="hr-heat-frame"
        title="全网热度列表"
        loading="eager"
        referrerpolicy="strict-origin-when-cross-origin"
      />
    </div>

    <template v-else>
    <div v-if="err.trim()" class="panel mb16" style="border-color: var(--danger); padding: 10px 14px; font-size: 13px">
      <span class="up">提示：</span>{{ err }}
    </div>

    <div class="muted mb16" style="font-size: 12px">
      <template v-if="liveEnabled()">
        实时热榜 · {{ timeLabel }}
        <template v-if="prevTs"> · 变化基准 上一小时 {{ fmtTime(prevTs) }}</template>
      </template>
      <template v-else>回溯快照 · {{ timeLabel }}</template>
    </div>

    <div v-if="loading" class="empty"><span class="spin" />加载中…</div>

    <template v-else>
      <div v-if="!live.some((s) => s.rows.length)" class="panel mb16">
        <p class="muted">暂无热榜数据。盘中每 25 分钟自动归档；淘股吧搜索热榜为服务端渲染页面，无需配置。</p>
      </div>

      <div class="grid" style="grid-template-columns: repeat(auto-fit, minmax(min(360px, 100%), 1fr)); gap: 14px">
        <div v-for="s in live" :key="s.source" class="panel">
          <div class="flex between center" style="margin-bottom: 8px">
            <h3 style="margin: 0">{{ s.label }}</h3>
            <span class="tag">{{ s.from_db ? '已归档' : '实时' }}</span>
          </div>
          <div v-if="!s.rows.length" class="empty" style="padding: 24px 0">暂无数据</div>
          <div v-else>
            <div class="hr-header">
              <span>排名（较上一小时）</span>
              <span style="float: right">现价 · 涨幅</span>
            </div>
            <div
              v-for="row in s.rows"
              :key="row.code"
              class="hr-row clickable-row"
              @click="onRowClick(row, s.source)"
              @dblclick="onRowDblClick(row, s.source)"
            >
              <div class="hr-rank">{{ row.rank ?? '—' }}</div>
              <div class="hr-main">
<div class="hr-name">
                    <!-- 股票名称：点击打开东方财富 K 线（整行点击也走东财） -->
                    <span>{{ row.name || row.code }}</span>
                    <span class="muted hr-dot">·</span>
                    <!-- 股票代码：点击打开自绘日 K -->
                    <span
                      class="muted hr-code"
                      style="cursor: pointer"
                      @click.stop="klineModal = { code: row.code, name: row.name || '' }"
                    >{{ row.code }}</span>
                    <button
                      v-if="isAdmin"
                      class="ghost wl-mini"
                      :class="{ on: wl.isAdded(row.code) }"
                      :disabled="wl.isPending(row.code)"
                      :title="wl.isAdded(row.code) ? '再点一次移出自选' : '加入自选观察'"
                      @click.stop="addWlFromRow(row)"
                    >{{ wl.labelFor(row.code) }}</button>
                    <span
                      v-if="row.rank_delta != null"
                    class="hr-delta"
                    :class="{
                      'hr-up': row.rank_delta < 0,
                      'hr-down': row.rank_delta > 0,
                      'hr-flat': row.rank_delta === 0,
                    }"
                  >
                    <template v-if="row.rank_delta === 0">→持平</template>
                    <template v-else-if="row.rank_delta < 0">{{ -row.rank_delta }} ↑</template>
                    <template v-else>{{ row.rank_delta }} ↓</template>
                  </span>
                  <span v-else-if="row.rank_chg != null" class="hr-delta" :class="row.rank_chg > 0 ? 'hr-up' : 'hr-down'">
                    {{ row.rank_chg > 0 ? `${row.rank_chg} ↑` : `${-row.rank_chg} ↓` }}
                  </span>
                </div>
                <div class="flex center" style="gap: 6px; margin-top: 1px">
                  <span v-if="row.prev_rank != null" class="muted" style="font-size: 11px; line-height: 1.2">
                    {{ row.prev_rank }} → {{ row.rank }}
                  </span>
                  <span v-else-if="!prevTs && !viewTs" class="muted" style="font-size: 11px; line-height: 1.2">暂无历史</span>
                  <span v-else class="muted" style="font-size: 11px; line-height: 1.2">—</span>
                </div>
              </div>
              <div class="hr-right">
                <div v-if="row.price != null" style="font-size: 12px">{{ row.price.toFixed(2) }}</div>
                <div :class="(row.pct ?? 0) >= 0 ? 'up' : 'down'" style="font-size: 12px">
                  {{ row.pct == null ? '—' : (row.pct >= 0 ? '+' : '') + row.pct.toFixed(2) }}%
                </div>
                <div v-if="row.rate" class="muted" style="font-size: 10px">热 {{ row.rate }}</div>
              </div>
            </div>
<p class="muted" style="font-size: 11px; margin-top: 8px">单击看分时 · 双击看热度演化</p>
          </div>
        </div>
      </div>

      <div class="panel mt16">
        <div class="flex between center wrap">
          <h3 style="margin: 0">名次演化</h3>
          <div class="flex center">
            <div class="horiz-tabs">
              <button
                v-for="s in ['ths', 'dfcf', 'tgb']"
                :key="s"
                class="ghost"
                :class="{ active: evSource === s }"
                @click="switchEv(s)"
              >
                {{ { ths: '同花顺', dfcf: '东方财富', tgb: '淘股吧' }[s] }}
              </button>
            </div>
            <div class="horiz-tabs" style="margin-left: 10px">
              <button class="ghost" :class="{ active: evMode === 'line' }" @click="evMode = 'line'">曲线</button>
              <button class="ghost" :class="{ active: evMode === 'heat' }" @click="evMode = 'heat'">热图</button>
            </div>
          </div>
        </div>
        <p class="muted" style="font-size: 11px; margin: 6px 0 10px">
          {{ evMode === 'line' ? '横轴=小时 · 纵轴=名次(顶为榜首) · 每条线一只股票，粗线=当前前三 · 线交叉=名次互换' : '颜色越亮名次越靠前' }}
          · 点击曲线/格子查看该股分时
        </p>
        <div v-if="evLoading" class="empty"><span class="spin" />加载演化数据…</div>
        <div v-else-if="evRanks.some((row) => row.length)">
          <EChart
            v-if="evMode === 'line'"
            :option="evOption"
            height="420px"
            @click="onEvClick"
          />
          <div v-else style="height: 520px; overflow: auto">
            <EChart :option="evOption" :height="Math.max(260, evStocks.length * 22 + 80) + 'px'" @click="onEvClick" />
          </div>
        </div>
        <p v-else class="muted" style="padding: 20px 0">暂无历史快照，尽快积累数据后可回溯名次演化。</p>
      </div>
    </template>

    <div v-if="trendModal" class="kline-modal" @click.self="closeTrend">
      <div class="kline-box">
        <div class="flex between center mb16">
          <h3 style="margin: 0">
            {{ trendLabel }} 近 12 日热度演化
            <span class="tag">{{ { ths: '同花顺', dfcf: '东方财富', tgb: '淘股吧' }[trendSource] }}</span>
          </h3>
          <button class="ghost" @click="closeTrend">关闭</button>
        </div>
        <div v-if="trendData.length" style="margin-top: 8px">
          <EChart :option="trendOption" height="420px" />
        </div>
        <p v-else class="muted" style="margin-top: 8px">该股暂无历史快照，尽快积累数据后可回溯热度曲线。</p>
      </div>
    </div>

    <KlineModal
      v-if="klineModal"
      :code="klineModal.code"
      :name="klineModal.name"
      @close="klineModal = null"
    />
    <EmChartModal :show="!!modal" :code="modal?.code ?? ''" :name="modal?.name" wide @close="closeModal" />
    </template>
  </div>
</template>

<style scoped>
.hr-title-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px;
}
.hr-heat-btn {
  font-size: 11.5px;
  padding: 3px 9px;
  white-space: nowrap;
}
.hr-heat-frame-wrap {
  display: flex;
  flex-direction: column;
  height: calc(100vh - 150px);
  min-height: 560px;
  border: 1px solid var(--border);
  border-radius: 14px;
  overflow: hidden;
  background: #fff;
}
.hr-heat-tip {
  flex-shrink: 0;
  padding: 8px 12px;
  font-size: 12px;
  line-height: 1.5;
  border-bottom: 1px solid var(--border);
  background: var(--bg-soft);
}
.hr-heat-frame {
  display: block;
  flex: 1;
  min-height: 0;
  width: 100%;
  border: 0;
}
.clickable-row {
  cursor: pointer;
}
.clickable-row:hover {
  background: var(--bg-soft);
}
.hr-header {
  font-size: 11px;
  color: var(--muted, #8b949e);
  margin-bottom: 4px;
}
.hr-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 3px 8px;
  border-radius: 6px;
  line-height: 1.25;
}
.hr-rank {
  width: 30px;
  text-align: center;
  font-size: 15px;
  font-weight: 700;
  color: var(--text);
  flex-shrink: 0;
}
.hr-main {
  flex: 1;
  min-width: 0;
}
.hr-name {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.hr-dot {
  margin: 0 4px;
}
.hr-right {
  text-align: right;
  flex-shrink: 0;
}
.hr-delta {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 4px;
  display: inline-block;
  white-space: nowrap;
}
.hr-from-to {
  opacity: 0.7;
  margin-left: 2px;
}
.hr-up {
  color: var(--up, #f85149);
  background: color-mix(in srgb, var(--up, #f85149) 15%, transparent);
}
.hr-down {
  color: var(--down, #3fb950);
  background: color-mix(in srgb, var(--down, #3fb950) 15%, transparent);
}
.hr-flat {
  color: var(--muted, #8b949e);
  background: color-mix(in srgb, var(--muted, #8b949e) 15%, transparent);
}
.horiz-tabs {
  display: flex;
  gap: 6px;
}
.hr-slider {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 240px;
}
.hr-slider input[type='range'] {
  flex: 1;
  accent-color: var(--accent, #58a6ff);
}
.hr-slider-time {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--accent, #58a6ff);
  min-width: 96px;
  white-space: nowrap;
}
.hr-slider-time.is-live {
  color: var(--muted, #8b949e);
}
.horiz-tabs button.active {
  border-color: var(--accent, #58a6ff);
  color: var(--accent, #58a6ff);
}

.wl-mini {
  margin-left: 6px;
  padding: 1px 8px;
  font-size: 11px;
}
.wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.wl-mini:disabled { opacity: 0.5; cursor: default; }
</style>