<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute } from 'vue-router'
import {
  api, PERF_COMBO_LABELS,
  type PerfCombo, type PerfRow, type PerfStrategySummary, type PerfSummary, type Pick, type PickResult,
} from '../api'
import { pollTask } from '../composables/useTaskPoll'
import { useAbortOnUnmount } from '../composables/useAbortOnUnmount'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import Backtest from './Backtest.vue'
import WencaiPick from './WencaiPick.vue'

const COMBOS: PerfCombo[] = ['r_oo', 'r_oc', 'r_co', 'r_cc']

const dates = ref<string[]>([])
const date = ref('')
const timing = ref<'auction' | 'close'>('auction')
const strategy = ref('long-kong-long')
const includeAvoid = ref(true)
const result = ref<PickResult | null>(null)
const strategiesMeta = ref<Record<string, { label: string; modes: string[] }>>({})
const loading = ref(false)
const snapLoading = ref(false)
const err = ref('')
const copied = ref(false)
const modal = ref<{ code: string; name: string } | null>(null)
const emModal = ref<{ code: string; name: string } | null>(null)
const wl = useWatchlistToggle()

// 旧的 /backtest 独立路由已并入本页，书签跳转用 ?tab=backtest 直达回测页签；
// 问财选股同样支持 ?tab=wencai 直达。
type PickerTab = 'pick' | 'history' | 'backtest' | 'wencai'
const route = useRoute()
function tabFromQuery(v: unknown): PickerTab | '' {
  return v === 'backtest' || v === 'wencai' || v === 'history' ? (v as PickerTab) : ''
}
const tab = ref<PickerTab>(tabFromQuery(route.query.tab) || 'pick')
// 从旧 /backtest 重定向过来时 query 带 tab；再点侧边栏「策略选股」回到干净 /pick 时退回首签
watch(() => route.query.tab, (v) => {
  const target = tabFromQuery(v)
  if (target) tab.value = target
  else if (tab.value === 'backtest' || tab.value === 'wencai') tab.value = 'pick'
})

// ---- 策略选股历史（T+1：信号日 T → T+1 买 → T+2 卖，毛收益）----
const perf = ref<PerfSummary | null>(null)
const perfRows = ref<PerfRow[]>([])
const perfRowTotal = ref(0)
const perfStart = ref('')
const perfEnd = ref('')
const perfStrategy = ref('')
const perfIncludeAvoid = ref(false)
const perfPage = ref(1)
const perfPageSize = ref(15)
const perfPageCount = ref(0)
const perfLoading = ref(false)
const perfRunLoading = ref(false)
const perfRunMsg = ref('')
const perfErr = ref('')

const perfDates = computed(() => perf.value?.dates ?? [])
const perfSummaryRows = computed(() => perf.value?.strategies ?? [])

/** 每行最优组合：该策略 4 组里平均收益最高的一组 */
function comboBest(s: PerfStrategySummary): PerfCombo | '' {
  let best: PerfCombo | '' = ''
  let bv = -Infinity
  for (const c of COMBOS) {
    const v = s[c]?.avg
    if (v != null && v > bv) { bv = v; best = c }
  }
  return best
}

/** 每列全局最优策略（金标）：只比单行更容易被噪声误导 */
const perfColBest = computed<Record<string, string>>(() => {
  const m: Record<string, string> = {}
  for (const c of COMBOS) {
    let name = ''
    let bv = -Infinity
    for (const s of perfSummaryRows.value) {
      const v = s[c]?.avg
      if (v != null && v > bv) { bv = v; name = s.strategy }
    }
    m[c] = name
  }
  return m
})

// 待结算/总样本一律取服务端区间统计（perf.counts）：明细已分页，
// 在前端用当前页 filter/count 出来的数只覆盖这一页，页数一变数字就跟着变。
const perfPendingCount = computed(() => perf.value?.counts?.pending ?? 0)
const perfTotalSamples = computed(() => perf.value?.counts?.rows ?? 0)
// 跨策略独立(日期,票)合计：用于提醒「这些策略大量选中同一批票，
// 别把 6 个策略的样本数当成 6 份独立证据」（实测重叠 73%）。
// 注意各策略之间仍有重叠，所以这个合计是上界而非真实独立样本数。
const perfUniquePairs = computed(() =>
  (perf.value?.strategies ?? []).reduce((a, b) => a + (b.unique_pairs ?? 0), 0)
)
// 策略两两重叠：只看各自样本数会把「6 个策略都选中同一批票」误当成
// 6 份独立证据。实测 closing-5pct ∩ xuanxue-wuxing 重叠 73%，
// 这种情况下 6 个策略的均值高度相关，不能简单平均。
// 阈值 20%：低于此基本算独立，全列出来只是噪声。
const OVERLAP_MIN = 20
const perfOverlap = computed(() =>
  (perf.value?.overlap ?? []).filter((o) => o.pct >= OVERLAP_MIN).sort((a, b) => b.pct - a.pct)
)
// pending 原因构成：光看「待结算 N 行」不知道该等什么。
// awaiting_date 是正常等 T+2；no_kline/suspended 是永远结算不了，
// 两者混在一起会让「待结算 276」被误读成「有 276 笔待赚的钱」。
const perfPendingMix = computed(() => {
  const p = perf.value?.pending
  if (!p) return []
  return (
    [
      { k: '已结算', v: p.done, cls: '' },
      { k: '等 T+2 到期', v: p.awaiting_date, cls: '' },
      { k: '缺日线', v: p.no_kline, cls: 'warn-inline' },
      { k: '停牌', v: p.suspended, cls: 'warn-inline' }
    ] as const
  ).filter((x) => x.v > 0)
})

function fmtPct(v: number | null | undefined, digits = 2): string {
  if (v == null || Number.isNaN(v)) return '—'
  return `${v > 0 ? '+' : ''}${v.toFixed(digits)}%`
}

function retClass(v: number | null | undefined): string {
  if (v == null || Number.isNaN(v)) return 'dim-cell'
  return v > 0 ? 'up' : v < 0 ? 'down' : 'dim-cell'
}

function strategyLabel(name: string): string {
  const m = strategiesMeta.value[name]
  return m ? m.label.split(' (')[0] : name
}

async function loadPerf() {
  perfLoading.value = true
  perfErr.value = ''
  try {
    const s = await api.pickPerfSummary({
      start: perfStart.value || undefined,
      end: perfEnd.value || undefined,
      include_avoid: perfIncludeAvoid.value,
    })
    perf.value = s
    if (!perfEnd.value && s.dates.length) {
      perfEnd.value = s.dates[s.dates.length - 1]
      perfStart.value = s.dates[Math.max(0, s.dates.length - 10)]
    }
    // 明细是服务端分页：只取当前页，页头总数来自 summary.counts（区间级）
    const r = await api.pickPerfRows({
      start: perfStart.value || undefined,
      end: perfEnd.value || undefined,
      strategy: perfStrategy.value || undefined,
      // 与页头 counts 用同一个开关，否则页头写「可交易样本 2151」而表头写「2528 行」
      include_avoid: perfIncludeAvoid.value,
      page: perfPage.value,
      page_size: perfPageSize.value,
    })
    perfRows.value = r.items
    perfRowTotal.value = r.pagination.total
    perfPageCount.value = r.pagination.pages
  } catch (e: any) {
    perfErr.value = e?.message
  } finally {
    perfLoading.value = false
  }
}

/** 手动补算：后台任务 + 轮询（逐日跑全策略要 1~2 分钟，不能同步等） */
async function runPerf(force = false) {
  perfRunLoading.value = true
  perfRunMsg.value = '补算中：逐日跑策略约 1~2 分钟…'
  try {
    // 「重算全部」必须走 dates=，不能靠 days：后端把 days 硬夹在 1..60
    // （max(1, min(days, 60))），传 0 会被静默变成 1 天。
    // 这个按钮原来写死 days:12，标着「重算全部」却只重算最近 12 天。
    const params = force
      ? { dates: perfDates.value.join(','), force: true }
      : { days: 12, force: false }
    if (force && !perfDates.value.length) {
      perfRunMsg.value = '没有可重算的信号日，请先补算近 12 日'
      perfRunLoading.value = false
      return
    }
    const sub = await api.pickPerfRun(params)
    // 原来 400×3s=20 分钟硬循环（这里唯一一个**有**上限的），换成带退避与
    // 明确超时错误的 pollTask，顺带把等待时长回显给用户。
    // force 全量重算实测 20 日 ≈ 10 分钟，默认 20 分钟上限偏紧，放宽到 40。
    const t = await pollTask(
      () => api.pickPerfTask(sub.task_id),
      (x) => x.status !== 'running' && x.status !== 'queued',
      (x) => x,
      {
        timeoutMs: force ? 40 * 60_000 : 20 * 60_000,
        onTick: (el) => (perfRunMsg.value = `补算中…已等 ${Math.round(el / 1000)} 秒`)
      }
    )
    if (t.status === 'error') {
      perfRunMsg.value = `补算失败：${t.error || '未知错误'}`
      perfRunLoading.value = false
      return
    }
    const res = t.result
    perfRunMsg.value = res
      ? `补算完成 ${res.from} ~ ${res.to}（${res.days} 日）· 写入 ${res.rows} 行 · 已结算 ${res.filled} 行`
      : '补算完成'
    perfRunLoading.value = false
    await loadPerf()
    return
  } catch (e: any) {
    perfRunMsg.value = `补算失败：${e?.message}`
    perfRunLoading.value = false
  }
}

function gotoPerfPage(p: number) {
  const max = Math.max(1, perfPageCount.value)
  const np = Math.min(max, Math.max(1, p))
  if (np === perfPage.value) return
  perfPage.value = np
  loadPerf()
}

function changePerfPageSize(n: number) {
  perfPageSize.value = n
  perfPage.value = 1
  loadPerf()
}

/** 改过滤条件一律回到第 1 页，否则可能停在越界空页上 */
function onPerfFilterChange() {
  perfPage.value = 1
  loadPerf()
}

function setPerfRange(n: number) {
  const ds = perfDates.value
  if (!ds.length) return
  perfEnd.value = ds[ds.length - 1]
  perfStart.value = ds[Math.max(0, ds.length - n)]
  onPerfFilterChange()
}

const sortKey = ref<keyof Pick | ''>('score')
const sortDir = ref<'asc' | 'desc'>('desc')

async function init() {
  try {
    strategiesMeta.value = await api.strategies()
    dates.value = await api.dates()
    if (dates.value.length) date.value = dates.value[dates.value.length - 1]
  } catch (e: any) {
    err.value = e?.message
  }
}

const runSeqRef = ref(0)
// 每个在飞的选股轮询一个 AbortController，seq -> controller。
// 换筛选条件时 abort 掉旧的那个：既能停请求，也天然解决了 C3 的竞态。
// 离开页面（组件卸载）时由 useAbortOnUnmount 统一 abort——原先两条路都缺，
// 卸载后轮询会一直打到任务结束或 20 分钟超时。
const activePolls = new Map<number, AbortController>()
const aborts = useAbortOnUnmount()
const runMsg = ref('')
/** 'snapshot'=15:25 自动跑批的结果；'live'=用户手动跑；''=当天没有快照 */
const pickSource = ref<'snapshot' | 'live' | ''>('')
const snapAt = ref('')

/** 收盘后自动展示 15:25 跑批快照：与事后统计同一批信号，不再重复跑策略 */
const snapSeqRef = ref(0)

async function loadSnapshot() {
  if (!date.value || !strategy.value) return
  const seq = ++snapSeqRef.value
  snapLoading.value = true
  try {
    const r = await api.pickPerfSignals({
      date: date.value,
      strategy: strategy.value,
      buy_timing: timing.value,
      include_avoid: includeAvoid.value,
    })
    if (seq !== snapSeqRef.value) return
    if (r.source === 'snapshot') {
      result.value = r
      pickSource.value = 'snapshot'
      snapAt.value = r.snapshot_at || ''
      err.value = ''
    } else {
      result.value = null
      pickSource.value = ''
      snapAt.value = ''
    }
  } catch (e: any) {
    // 快照接口不可用不该挡住手动选股，静默回落到手动模式
    if (seq !== snapSeqRef.value) return
    result.value = null
    pickSource.value = ''
    snapAt.value = ''
  } finally {
    if (seq === snapSeqRef.value) snapLoading.value = false
  }
}

async function run() {
  if (!date.value) return
  loading.value = true
  err.value = ''
  copied.value = false
  const runSeq = ++runSeqRef.value
  // 作废上一次仍在轮询的请求：否则旧请求会继续打接口，序号守卫只挡住写入。
  activePolls.get(runSeq - 1)?.abort()
  try {
    const t = await api.pick({
      strategy: strategy.value,
      date: date.value,
      buy_timing: timing.value,
      include_avoid: includeAvoid.value,
    })
    await pollPick(t.task_id, runSeq)
  } catch (e: any) {
    err.value = e?.message
    result.value = null
  } finally {
    if (runSeq === runSeqRef.value) loading.value = false
  }
}

async function pollPick(id: string, seq: number) {
  // 序号守卫（换筛选条件就作废旧请求）+ 20 分钟上限，两者都要：
  // 只有序号没有上限 → 后端卡 running 就死等；只有上限没有序号 →
  // 旧结果会覆盖新筛选的结果。
  const ac = aborts.make()
  activePolls.set(seq, ac)
  try {
    const t = await pollTask(
      () => api.pickTask(id),
      (x) => x.status === 'done' || x.status === 'error',
      (x) => x,
      { signal: ac.signal, onTick: (el) => (runMsg.value = `选股中…已等 ${Math.round(el / 1000)} 秒`) }
    )
    if (seq !== runSeqRef.value) return          // 期间用户又换条件了
    if (t.status === 'error') {
      err.value = t.error || '选股失败'
      result.value = null
      return
    }
    if (!t.result) {
      // done 但无结果：当成失败并给出可读原因，不要把 undefined 塞进
      // result.value（后端异常时页面会直接白屏/报渲染错）。
      err.value = '选股已结束但没有返回结果'
      result.value = null
      return
    }
    result.value = t.result
    pickSource.value = 'live'
    snapAt.value = ''
  } catch (e: any) {
    if (seq !== runSeqRef.value) return          // 被更新的请求取代，不算错
    if (e?.name === 'AbortError') return
    err.value = e?.message
    result.value = null
  } finally {
    activePolls.delete(seq)
    aborts.release(ac)
  }
}

onMounted(init)

// 切换日期/策略/买点时机/是否含回避 → 自动重读当天快照
watch([date, strategy, timing, includeAvoid], () => {
  if (tab.value !== 'pick') return
  loadSnapshot()
})

const currentMeta = computed(() => strategiesMeta.value[strategy.value])

function toggleSort(k: keyof Pick) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else {
    sortKey.value = k
    sortDir.value = 'desc'
  }
}
function arrow(k: keyof Pick) {
  return sortKey.value !== k ? '' : sortDir.value === 'desc' ? ' ▼' : ' ▲'
}

const rows = computed<Pick[]>(() => {
  let r = result.value?.picks || []
  if (!includeAvoid.value) r = r.filter((p) => p.tradeable)
  const k = sortKey.value
  if (!k) return r
  const dir = sortDir.value === 'desc' ? -1 : 1
  return [...r].sort((a, b) => {
    const va = a[k]
    const vb = b[k]
    const na = va === null || va === undefined || va === ''
    const nb = vb === null || vb === undefined || vb === ''
    if (na && nb) return 0
    if (na) return 1
    if (nb) return -1
    if ((va as any) < (vb as any)) return -1 * dir
    if ((va as any) > (vb as any)) return 1 * dir
    return 0
  })
})

const allAvoid = computed(() => rows.value.length > 0 && rows.value.every((p) => !p.tradeable))

const cycleClass = computed(() => {
  const c = result.value?.cycle
  return c === '主升' ? 'up' : c === '发酵' ? 'gold' : c === '退潮' ? 'down' : 'muted'
})

const fmtYi = (v: number | null | undefined) =>
  v == null ? '—' : v >= 10000 ? (v / 10000).toFixed(2) + '万亿' : v.toFixed(0) + '亿'
const fmtAmt = (v: number | null) =>
  v == null ? '-' : v >= 1e8 ? (v / 1e8).toFixed(2) + '亿' : (v / 1e4).toFixed(0) + '万'
const fmtSeal = (t: string | null) =>
  t && t.length >= 4 ? `${t.slice(0, 2)}:${t.slice(2, 4)}` : '-'
const fmtGap = (v: number | null) => (v == null ? '—' : (v >= 0 ? '+' : '') + v.toFixed(2) + '%')

async function copyPlan() {
  const r = result.value
  if (!r) return
  const head = `选股清单 ${r.date} · ${timing.value === 'auction' ? '次日竞价' : '尾盘收盘'} · 情绪:${r.cycle}`
  const lines = rows.value.map(
    (p, i) =>
      `${i + 1}. ${p.code} ${p.name} [${p.mode}] 评分${p.score} 连板${p.consecutive ?? '-'} ` +
      `参考价${p.ref_price ?? '待定'} 次日竞价${fmtGap(p.gap)}`,
  )
  const text = [head, ...lines].join('\n')
  try {
    await navigator.clipboard.writeText(text)
    copied.value = true
    setTimeout(() => (copied.value = false), 1500)
  } catch {
    err.value = '复制失败，请手动选择'
  }
}
</script>

<template>
  <div>
    <div class="flex between center wrap">
      <div>
        <h1 class="page-title">选股工作台</h1>
        <div class="page-sub">
          三策略并行选股 · 竞价/尾盘两种买点 · 点击个股查看日线与成交量
        </div>
      </div>
      <button class="ghost" :disabled="!result" @click="copyPlan">
        {{ copied ? '已复制 ✓' : '复制清单' }}
      </button>
    </div>

    <div class="main-tabs mb16">
      <button :class="{ on: tab === 'pick' }" @click="tab = 'pick'">当日选股</button>
      <button :class="{ on: tab === 'history' }" @click="tab = 'history'; loadPerf()">
        策略选股历史
      </button>
      <button :class="{ on: tab === 'backtest' }" @click="tab = 'backtest'">选股回测</button>
      <button :class="{ on: tab === 'wencai' }" @click="tab = 'wencai'">问财选股</button>
    </div>

    <template v-if="tab === 'pick'">
    <div class="panel mb16">
      <div class="toolbar inline-fields" style="margin: 0">
        <label class="field">
          <span>交易日</span>
          <TradeDatePicker v-model="date" :dates="dates" latest />
        </label>

        <label class="field">
          <span>买入时机</span>
          <select v-model="timing">
            <option value="auction">次日竞价</option>
            <option value="close">尾盘收盘</option>
          </select>
        </label>

        <label class="field">
          <span>策略</span>
          <select v-model="strategy">
            <option v-for="(v, k) in strategiesMeta" :key="k" :value="k">
              {{ v.label.split(' (')[0] }}
            </option>
          </select>
        </label>

        <label class="field" style="flex-direction: row; align-items: center; gap: 6px">
          <input v-model="includeAvoid" type="checkbox" style="width: auto" />
          <span>显示回避</span>
        </label>

        <button :disabled="loading" @click="run">{{ loading ? '选股中…' : '重新选股' }}</button>
      </div>
      <div v-if="currentMeta" class="muted" style="font-size: 12px; margin-top: 8px">
        该策略模式：{{ currentMeta.modes.join(' / ') }}
      </div>
    </div>

    <div v-if="err.trim()" class="panel mb16" style="border-color: #f85149">
      <span class="up">出错了：</span>{{ err }}
    </div>
    <div v-if="loading" class="empty"><span class="spin" />正在运行选股…</div>
    <div v-else-if="snapLoading && !result" class="empty"><span class="spin" />正在读取当日快照…</div>
    <div
      v-else-if="!result"
      class="panel mb16"
      style="border-color: var(--border); color: var(--text-dim)"
    >
      {{ date }} 的 15:25 自动快照尚未生成（当天 15:25 后跑批，或在『历史统计』页手动补算该日）。
      点上方「运行策略」可立即手动跑一次。
    </div>

    <template v-if="result && !loading">
      <div class="metric-row">
        <div class="metric">
          <div class="label">情绪周期</div>
          <div class="value" :class="cycleClass">{{ result.cycle }}</div>
        </div>
        <div class="metric">
          <div class="label">真实涨停</div>
          <div class="value up">{{ result.env.zt_count }}</div>
        </div>
        <div class="metric">
          <div class="label">跌停</div>
          <div class="value down">{{ result.env.dt_count }}</div>
        </div>
        <div class="metric">
          <div class="label">封板率</div>
          <div class="value accent">{{ result.env.seal_rate }}%</div>
        </div>
        <div class="metric">
          <div class="label">最高连板</div>
          <div class="value gold">{{ result.env.max_height }}板</div>
        </div>
        <div class="metric">
          <div class="label">两市成交额</div>
          <div class="value" :class="(result.env.amount_chg ?? 0) >= 0 ? 'up' : 'down'">
            {{ fmtYi(result.env.amount) }}
            <span style="font-size: 12px; opacity: 0.85">
              <template v-if="result.env.amount_chg != null">
                {{ result.env.amount_chg >= 0 ? '+' : '' }}{{ result.env.amount_chg.toFixed(0) }}亿
              </template>
            </span>
          </div>
        </div>
      </div>

      <div
        v-if="result.empty_reason"
        class="panel mb16"
        style="border-color: #d29922; background: rgba(210, 153, 34, 0.08)"
      >
        <b class="gold">空仓提示：</b>{{ result.empty_reason }}
      </div>
      <div
        v-else-if="allAvoid"
        class="panel mb16"
        style="border-color: #d29922; background: rgba(210, 153, 34, 0.08)"
      >
        <b class="gold">无龙空仓：</b>所选策略当日仅给出『回避』类信号，无合格买点，纪律要求空仓等待。
      </div>
      <div
        v-else-if="result.cycle === '退潮'"
        class="panel mb16"
        style="border-color: #d29922; background: rgba(210, 153, 34, 0.08)"
      >
        <b class="gold">退潮期警告：</b>情绪处于退潮/冰点，纪律上建议空仓或极低仓位。以下信号仅作观察，不建议重仓接力。
      </div>

      <div class="panel">
        <h3>
          选股结果
          <span class="tag">
            {{ result.date }} · {{ timing === 'auction' ? '次日竞价买入' : '尾盘收盘买入' }} ·
            共 {{ rows.length }} 只
          </span>
          <span v-if="pickSource === 'snapshot'" class="tag auto" :title="`快照生成于 ${snapAt}`">
            15:25 自动生成
          </span>
          <span v-else-if="pickSource === 'live'" class="tag live">手动运行</span>
        </h3>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>代码</th>
                <th class="sortable" @click="toggleSort('name')">名称{{ arrow('name') }}</th>
                <th class="sortable" @click="toggleSort('mode')">模式{{ arrow('mode') }}</th>
                <th class="sortable" @click="toggleSort('score')">评分{{ arrow('score') }}</th>
                <th class="sortable" @click="toggleSort('consecutive')">连板{{ arrow('consecutive') }}</th>
                <th class="sortable" @click="toggleSort('break_count')">炸板{{ arrow('break_count') }}</th>
                <th class="sortable" @click="toggleSort('turnover')">换手%{{ arrow('turnover') }}</th>
                <th class="sortable" @click="toggleSort('first_seal')">封板{{ arrow('first_seal') }}</th>
                <th class="sortable" @click="toggleSort('amount')">成交额{{ arrow('amount') }}</th>
                <th class="sortable" @click="toggleSort('seal_amt')">封单{{ arrow('seal_amt') }}</th>
                <th>行业</th>
                <th class="sortable" @click="toggleSort('ref_price')">
                  {{ timing === 'auction' ? '竞价参考价' : '尾盘参考价' }}{{ arrow('ref_price') }}
                </th>
                <th class="sortable" @click="toggleSort('gap')">次日竞价%{{ arrow('gap') }}</th>
                <th>确认/说明</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="p in rows"
                :key="p.code + p.mode"
                :class="{ 'row-avoid': !p.tradeable }"
              >
                <td>
                  <a class="accent" style="cursor: pointer" @click="modal = { code: p.code, name: p.name }">
                    {{ p.code }}
                  </a>
                </td>
                <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: p.code, name: p.name }">{{ p.name || '—' }}</a></td>
                <td><span class="pill" :class="p.tradeable ? 'accent' : 'warn'">{{ p.mode }}</span></td>
                <td>{{ p.score }}</td>
                <td><span class="pill" :class="(p.consecutive ?? 1) >= 3 ? 'gold' : ''">{{ p.consecutive ?? 1 }}板</span></td>
                <td :class="p.break_count ? 'gold' : ''">{{ p.break_count ?? 0 }}</td>
                <td>{{ p.turnover?.toFixed?.(1) ?? '-' }}</td>
                <td>{{ fmtSeal(p.first_seal) }}</td>
                <td>{{ fmtAmt(p.amount) }}</td>
                <td>{{ fmtAmt(p.seal_amt) }}</td>
                <td class="muted">{{ p.industry || '-' }}</td>
                <td>{{ p.ref_price ?? '待定' }}</td>
                <td :class="p.gap == null ? 'muted' : p.gap >= 0 ? 'up' : 'down'">{{ fmtGap(p.gap) }}</td>
                <td class="muted" style="max-width: 260px; white-space: normal">{{ p.confirm || '-' }}</td>
                <td>
                  <button
                    class="ghost wl-mini"
                    :class="{ on: wl.isAdded(p.code) }"
                    :disabled="wl.isPending(p.code)"
                    :title="wl.isAdded(p.code) ? '再点一次移出自选' : '加入自选观察'"
                    @click.stop="wl.toggle(p.code, p.name || '')"
                  >{{ wl.labelFor(p.code) }}</button>
                </td>
              </tr>
              <tr v-if="!rows.length">
                <td colspan="15" class="empty" style="padding: 30px">无可买入标的（已过滤回避类）</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </template>
    </template>

    <!-- ===================== 策略选股历史 ===================== -->
    <template v-else-if="tab === 'history'">
      <div class="panel mb16">
        <div class="toolbar inline-fields" style="margin: 0">
          <label class="field">
            <span>起始信号日</span>
            <TradeDatePicker v-model="perfStart" :dates="perfDates" @change="onPerfFilterChange" />
          </label>
          <label class="field">
            <span>结束信号日</span>
            <TradeDatePicker v-model="perfEnd" :dates="perfDates" @change="onPerfFilterChange" />
          </label>
          <label class="field">
            <span>策略</span>
            <select v-model="perfStrategy" @change="onPerfFilterChange">
              <option value="">全部策略</option>
              <option v-for="(v, k) in strategiesMeta" :key="k" :value="k">
                {{ v.label.split(' (')[0] }}
              </option>
            </select>
          </label>
          <label class="field" style="flex-direction: row; align-items: center; gap: 6px">
            <input v-model="perfIncludeAvoid" type="checkbox" style="width: auto" @change="onPerfFilterChange" />
            <span>统计含回避类</span>
          </label>
          <button :disabled="perfLoading" @click="loadPerf">
            {{ perfLoading ? '查询中…' : '查询' }}
          </button>
          <button class="ghost" :disabled="perfRunLoading" @click="runPerf(false)">
            {{ perfRunLoading ? '补算中…' : '补算近 12 日' }}
          </button>
          <button class="ghost" :disabled="perfRunLoading" @click="runPerf(true)">
            {{ perfRunLoading ? '补算中…' : `重算全部 ${perfDates.length} 日（忽略存量）` }}
          </button>
        </div>
        <div class="perf-quick">
          <a @click="setPerfRange(5)">近 5 日</a>
          <a @click="setPerfRange(10)">近 10 日</a>
          <a @click="setPerfRange(0)">全部</a>
          <span class="muted">
          口径：信号日 T 收盘出信号 → T+1 买入（竞价=开盘价 / 尾盘=收盘价）→ T+2 卖出，A 股 T+1 制度；
          大字为<b>毛</b>收益，表格里另列扣除成本的<b>净</b>收益。
        </span>
        </div>
        <div v-if="perfRunMsg" class="muted" style="margin-top: 8px; font-size: 12px">{{ perfRunMsg }}</div>
        <div v-if="perfErr" class="up" style="margin-top: 8px; font-size: 12px">{{ perfErr }}</div>
      </div>

      <div class="panel mb16">
        <h3>
          分策略收益汇总
          <span class="tag">
            {{ perfStart || '—' }} ~ {{ perfEnd || '—' }} · 可交易样本 {{ perfTotalSamples }} ·
            待结算 {{ perfPendingCount }} 行 · 独立(日期,票) {{ perfUniquePairs }}
          </span>
        </h3>
        <div class="table-wrap">
          <table class="perf-table">
            <thead>
              <tr>
                <th>策略</th>
                <th>样本</th>
                <th v-for="c in COMBOS" :key="c">{{ PERF_COMBO_LABELS[c] }}</th>
                <th>最优组合</th>
              </tr>
            </thead>
            <tbody>
              <tr
                v-for="s in perfSummaryRows"
                :key="s.strategy"
                :class="{ 'row-focus': perfStrategy === s.strategy }"
                @click="perfStrategy = perfStrategy === s.strategy ? '' : s.strategy; onPerfFilterChange()"
              >
                <td>
                  <b>{{ strategyLabel(s.strategy) }}</b>
                  <div class="dim-cell" style="font-size: 11px">
                    {{ s.strategy }}
                    <template v-if="s.total_rows > 0 && s.sample_ok === false">
                      · <span class="warn-inline">样本不足({{ s.unique_pairs ?? 0 }}/30)</span>
                    </template>
                  </div>
                </td>
                <td>{{ s.r_oo?.n || 0 }}</td>
                <td v-for="c in COMBOS" :key="c">
                  <div :class="[retClass(s[c]?.avg), { gold: perfColBest[c] === s.strategy && s.strategy !== '' }]">
                    {{ fmtPct(s[c]?.avg) }}
                  </div>
                  <div class="dim-cell" style="font-size: 11px">
                    <template v-if="s[c]?.win_rate != null">
                      胜率 {{ s[c].win_rate }}% · 样本 {{ s[c]?.n || 0 }}
                    </template>
                    <template v-else>无样本</template>
                  </div>
                  <div v-if="s[c]?.net != null" class="dim-cell" style="font-size: 11px">
                    净 {{ fmtPct(s[c].net) }}
                  </div>
                </td>
                <td>
                  <span v-if="comboBest(s)" class="pill gold">{{ PERF_COMBO_LABELS[comboBest(s) as PerfCombo] }}</span>
                  <span v-else class="dim-cell">无样本</span>
                </td>
              </tr>
              <tr v-if="!perfSummaryRows.length">
                <td colspan="6" class="empty" style="padding: 30px">暂无统计数据，请先点「补算近 12 日」</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="muted" style="margin-top: 8px; font-size: 12px">
          单元格上为平均<b>毛</b>收益、下为胜率与样本数、再下为扣除佣金/印花税/过户费/滑点后的
          <b>净</b>收益（净值为「—」表示该列存量行尚未回填，不代表 0）；
          <b class="gold">金色</b>表示该列平均收益最高的策略。
          0 样本策略也会列出，便于区分「当天无信号」与「未配置」；
          独立样本不足 30 的策略会标注<b class="warn-inline">样本不足</b>，
          其胜率与均值波动大，不宜据此判断策略优劣。
        </div>

        <div v-if="perfOverlap.length" style="margin-top: 14px">
          <div class="muted" style="font-size: 12px; margin-bottom: 6px">
            策略重叠（≥{{ OVERLAP_MIN }}% 才列）：<b>重叠高说明这几个策略选的是同一批票</b>，
            它们的样本高度相关，<b>不能把各自的胜率/均值当成独立证据一起平均</b>。
          </div>
          <table>
            <thead>
              <tr>
                <th>策略 A</th>
                <th>策略 B</th>
                <th class="right">共同选中</th>
                <th class="right">占 A</th>
                <th class="right">占 B</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="o in perfOverlap" :key="`${o.s1}|${o.s2}`">
                <td>{{ strategyLabel(o.s1) }}</td>
                <td>{{ strategyLabel(o.s2) }}</td>
                <td class="right">{{ o.both }}</td>
                <td class="right" :class="{ 'warn-inline': o.pct >= 50 }">{{ o.pct }}%</td>
                <td class="right">{{ o.n2 ? Math.round((o.both / o.n2) * 100) : 0 }}%</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>

      <div v-if="perfPendingMix.length" class="panel">
        <h3>待结算构成（全库）</h3>
        <div class="muted" style="font-size: 12px; margin-bottom: 6px">
          「等 T+2 到期」是正常的，等交易日到了会自动补算；
          <b class="warn-inline">缺日线 / 停牌</b>是<b>永远结算不了</b>的票，
          继续等下去也不会有收益，不该算进「待赚的钱」。
        </div>
        <div class="flex wrap" style="gap: 8px">
          <span
            v-for="p in perfPendingMix"
            :key="p.k"
            class="pill"
            :class="p.cls"
            style="font-size: 12px"
          >
            {{ p.k }} {{ p.v }}
          </span>
        </div>
      </div>

      <div class="panel">
        <h3>
          收益明细
          <span class="tag">
            {{ perfRowTotal }} 行
            <template v-if="perfStrategy"> · {{ strategyLabel(perfStrategy) }}</template>
          </span>
          <span v-if="perfPageCount > 1" class="pager">
            <button class="ghost sm" :disabled="perfPage <= 1" @click="gotoPerfPage(perfPage - 1)">上一页</button>
            <span class="pager-txt">{{ perfPage }} / {{ perfPageCount }}</span>
            <button class="ghost sm" :disabled="perfPage >= perfPageCount" @click="gotoPerfPage(perfPage + 1)">下一页</button>
            <select class="ghost sm" :value="perfPageSize" @change="changePerfPageSize(Number(($event.target as HTMLSelectElement).value))">
              <option v-for="n in [15, 30, 50, 100]" :key="n" :value="n">{{ n }} 条/页</option>
            </select>
          </span>
        </h3>
        <div class="table-wrap">
          <table class="perf-table">
            <thead>
              <tr>
                <th>信号日</th>
                <th>策略</th>
                <th>代码</th>
                <th>名称</th>
                <th>模式</th>
                <th>评分</th>
                <th>买入日<br />T+1</th>
                <th>卖出日<br />T+2</th>
                <th v-for="c in COMBOS" :key="c">{{ PERF_COMBO_LABELS[c] }}</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="r in perfRows" :key="r.signal_date + r.strategy + r.code + r.mode">
                <td>{{ r.signal_date }}</td>
                <td>{{ strategyLabel(r.strategy) }}</td>
                <td>
                  <a class="accent" style="cursor: pointer" @click="modal = { code: r.code, name: r.name }">
                    {{ r.code }}
                  </a>
                </td>
                <td>
                  <a class="accent" style="cursor: pointer" @click="emModal = { code: r.code, name: r.name }">
                    {{ r.name || '—' }}
                  </a>
                </td>
                <td>
                  <span class="pill" :class="r.tradeable ? 'accent' : 'warn'">{{ r.mode }}</span>
                </td>
                <td>{{ r.score ?? '—' }}</td>
                <td>{{ r.buy_date || '待定' }}</td>
                <td>{{ r.sell_date || '待定' }}</td>
                <td v-for="c in COMBOS" :key="c" :class="retClass(r[c])">{{ fmtPct(r[c]) }}</td>
                <td>
                  <button
                    class="ghost wl-mini"
                    :class="{ on: wl.isAdded(r.code) }"
                    :disabled="wl.isPending(r.code)"
                    :title="wl.isAdded(r.code) ? '再点一次移出自选' : '加入自选观察'"
                    @click.stop="wl.toggle(r.code, r.name || '')"
                  >{{ wl.labelFor(r.code) }}</button>
                </td>
              </tr>
              <tr v-if="!perfRows.length">
                <td colspan="14" class="empty" style="padding: 30px">该区间暂无信号记录</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </template>

    <!-- 问财选股：自然语言选股（wencai-go），位于选股回测之后 -->
    <WencaiPick v-else-if="tab === 'wencai'" />

    <!-- 选股回测：原独立页面，现作为本页第三个页签 -->
    <Backtest v-else />

    <KlineModal v-if="modal" :code="modal.code" :name="modal.name" @close="modal = null" />
    <EmChartModal v-if="emModal" :code="emModal.code" :name="emModal.name" @close="emModal = null" />
  </div>
</template>

<style scoped>
button.ghost.on {
  border-color: var(--accent);
  color: var(--accent);
  background: rgba(88, 166, 255, 0.1);
}
.row-avoid td {
  opacity: 0.5;
}
.tag.auto {
  color: var(--accent);
  border-color: var(--accent);
}
.tag.live {
  color: var(--text-dim);
}
.wl-mini {
  font-size: 11px;
  padding: 2px 8px;
  white-space: nowrap;
}
.wl-mini:disabled {
  opacity: 0.5;
  cursor: default;
}
.wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.pager {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  font-weight: 400;
}
.pager-txt {
  color: var(--text-dim);
  min-width: 52px;
  text-align: center;
}
button.ghost.sm,
select.ghost.sm {
  padding: 3px 9px;
  font-size: 12px;
}

/* 主 tab */
.main-tabs {
  display: flex;
  gap: 6px;
  border-bottom: 1px solid var(--border);
  padding-bottom: 8px;
}
.main-tabs button {
  background: transparent;
  border: 1px solid transparent;
  border-radius: 8px;
  padding: 7px 16px;
  font-size: 13px;
  font-weight: 600;
  color: var(--text-dim);
  cursor: pointer;
}
.main-tabs button:hover {
  color: var(--text);
  border-color: var(--border);
}
.main-tabs button.on {
  color: var(--accent);
  border-color: var(--accent);
  background: rgba(88, 166, 255, 0.1);
}

/* 历史页 */
.perf-quick {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-top: 10px;
  flex-wrap: wrap;
  font-size: 12px;
}
.perf-quick a {
  color: var(--accent);
  cursor: pointer;
}
.perf-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
}
.perf-table th {
  text-align: left;
  color: var(--text-dim);
  font-weight: 600;
  padding: 6px 8px;
  border-bottom: 1px solid var(--border);
  white-space: nowrap;
}
.perf-table td {
  padding: 6px 8px;
  border-bottom: 1px solid var(--border);
  font-variant-numeric: tabular-nums;
}
.perf-table tbody tr:hover {
  background: rgba(127, 127, 127, 0.08);
  cursor: pointer;
}
.perf-table tr.row-focus {
  background: rgba(88, 166, 255, 0.1);
}
.dim-cell {
  color: var(--text-dim);
}
.warn-inline {
  color: var(--warning);
}
.right {
  text-align: right;
}
</style>