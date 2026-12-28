<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { api, type AuctionCaptureResult, type AuctionItem, type AuctionResult } from '../api'
import { can } from '../auth'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import AuctionHistoryModal from '../components/AuctionHistoryModal.vue'
import AuctionValidationModal from '../components/AuctionValidationModal.vue'
import { limitPct } from '../utils/limitUp'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'

const emit = defineEmits<{ watchlistChanged: [] }>()

// 方案 A：一次拉全量，排序/筛选/条数全在本地做。
// 后端仍支持 sort/limit（兼容旧调用方），但本页发固定参数 —— 点表头 0 请求，
// 切日期才重新查一次；Redis 不可用时也不会每次点表头都触发全量重算。
const FULL_LIMIT = 6000

const result = ref<AuctionResult | null>(null)
const dates = ref<string[]>([])
const selected = ref('')
const sortKey = ref<SortKey>('gap_pct')
const sortDir = ref<'desc' | 'asc'>('desc')
const limit = ref(300)
const keyword = ref('')
const board = ref('')
const minGap = ref<number | null>(null)
const aqsFilter = ref('')
const loading = ref(false)
const err = ref('')
const captureMsg = ref('')
const capturing = ref(false)
const force = ref(false)

let reqSeq = 0
let pollTimer: number | undefined
const switching = ref(false)          // 仅切日期时的加载反馈（后台轮询不要闪）
const scrollEl = ref<HTMLElement | null>(null)
const scrollTop = ref(0)
const ROW_H = 30                      // 必须与 .ac-row 的 CSS 高度一致

// 与自选列表/资金趋势一致：点名称弹东财行情（EmChartModal），点代码弹自绘日K（KlineModal）。
const klineModal = ref<{ code: string; name: string } | null>(null)
const emModal = ref<{ code: string; name: string } | null>(null)
const historyOpen = ref(false)
const validationOpen = ref(false)

function openEmChart(code: string, name = '') {
  emModal.value = { code, name }
}

function openSelfKline(code: string, name: string) {
  klineModal.value = { code, name }
}

// 自选切换走共享 composable；操作后广播 watchlistChanged，让自选页/预警等订阅方刷新。
const wl = useWatchlistToggle()

// addedCodes 跨日期保留（自选是持久的），addMsg 每次重新查询时清掉。
const addMsg = ref('')

function toggleWatchlist(code: string, name: string) {
  if (wl.isPending(code)) return
  addMsg.value = ''
  void wl.toggle(code, name).then(() => {
    addMsg.value = wl.note.value || ''
    if (addMsg.value) emit('watchlistChanged')
  })
}

const fmtDate = (d?: string | null): string =>
  d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : '—'
const fmtTime = (t?: string | null): string =>
  t && t.length >= 14
    ? `${t.slice(4, 6)}-${t.slice(6, 8)} ${t.slice(8, 10)}:${t.slice(10, 12)}:${t.slice(12, 14)}`
    : '—'
const fmtPct = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
const fmtPP = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}pp`
const fmtNum = (v: number | null | undefined, digits = 2): string =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(digits)
const fmtVol = (v: number | null | undefined): string => {
  if (v == null || Number.isNaN(v)) return '—'
  return v >= 1e4 ? `${(v / 1e4).toFixed(1)}万` : v.toFixed(0)
}
const fmtAmount = (v: number | null | undefined): string => {
  if (v == null || Number.isNaN(v)) return '—'
  if (Math.abs(v) >= 1e8) return `${(v / 1e8).toFixed(2)}亿`
  if (Math.abs(v) >= 1e4) return `${(v / 1e4).toFixed(0)}万`
  return v.toFixed(0)
}
// 竞价额 / 流通市值（%）：值很小，<1% 时多留一位小数，否则 0.00% 看不出差别
const fmtRatio = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v)
    ? '—'
    : `${Math.abs(v) >= 1 ? v.toFixed(2) : v.toFixed(3)}%`
const tone = (v: number | null | undefined): string =>
  v == null ? '' : v >= 0 ? 'up' : 'down'
const fmtRet = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${(v * 100).toFixed(1)}%`
// AQS v2 展示的是归一化 0~100 分；缺维度时用 title 说明实际权重基数与风险扣分，
// 避免把「覆盖度不足的 90 分」和「全维度的 90 分」当成同一档证据。
const fmtScore = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(0)
const dimLabel: Record<string, string> = {
  gap: '高开', vol_vs5: '量/5均', amount_ffmv: '额/自由流通市值',
  amount_liq: '绝对成交额', gap_chg: '高开差', industry: '板块/行业强度',
  trend_3_5: '3/5日趋势', trend_10: '10日趋势', excess_5d: '相对板块强度',
  ma_pos: '均线/20日高点',
}
const scoreTitle = (it: AuctionItem): string => {
  if (it.aqs_score == null) return 'AQS 无法计算（关键字段缺失）'
  const bits = [
    `AQS v2 固定 100 分制：${it.aqs_score.toFixed(0)} / 100`,
    `竞价信号 ${(it.aqs_signal ?? 0).toFixed(0)}/60 + 历史趋势 ${(it.aqs_history ?? 0).toFixed(0)}/40 - 风险 ${(it.aqs_risk ?? 0).toFixed(0)}`,
    `风险：过热 ${(it.aqs_risk_overheat ?? 0).toFixed(0)} · 连板 ${(it.aqs_risk_limitup ?? 0).toFixed(0)} · 波动 ${(it.aqs_risk_volatility ?? 0).toFixed(0)} · 走弱 ${(it.aqs_risk_weakness ?? 0).toFixed(0)}`,
  ]
  if (it.aqs_pct != null) {
    bits.push(`同日可排名样本 ${it.aqs_pct.toFixed(0)} 分位 · 第 ${it.aqs_decile}/10 档 · 排名 #${it.aqs_rank}`)
  }
  bits.push(`正向覆盖度 ${((it.aqs_coverage ?? 0) * 100).toFixed(0)}%（实测权重 ${(it.aqs_max ?? 0).toFixed(0)}/100，中性填充 ${(it.aqs_filled_weight ?? 0).toFixed(0)}）`)
  if (it.aqs_missing_dims?.length) {
    bits.push(`缺失维度中性填充：${it.aqs_missing_dims.map((k) => dimLabel[k] || k).join('、')}`)
  }
  if (it.aqs_candidate) bits.push('AQS 候选：可排名 + 可交易 + 未一致过热')
  if (it.aqs_candidate_blockers?.length) bits.push(`阻断项：${it.aqs_candidate_blockers.join('、')}`)
  if (it.aqs_overheat_consensus) {
    bits.push(`一致过热：${(it.aqs_overheat_reasons || []).join('、') || '历史强势仍大幅高开'}`)
  }
  if (it.aqs_liquidity_ok === false) bits.push('竞价额不足 200 万')
  if (it.aqs_tradable === false) bits.push('按交易条件不可成交（ST/竞价涨停开/量额不足）')
  return bits.join(' · ')
}

const tsMs = (t?: string | null): number | null => {
  if (!t || t.length < 14) return null
  return Date.UTC(
    Number(t.slice(0, 4)), Number(t.slice(4, 6)) - 1, Number(t.slice(6, 8)),
    Number(t.slice(8, 10)), Number(t.slice(10, 12)), Number(t.slice(12, 14)),
  )
}

type SortKey = 'gap_pct' | 'vol' | 'amount' | 'amount_mv_pct' | 'turnover' |
  'vol_vs5' | 'vol_vs5_shrunk' | 'vol_chg_pct' | 'amount_chg_pct' |
  'gap_chg_pp' | 'ret_5d' | 'ret_10d' | 'ret_20d' | 'excess_ret_5d' |
  'industry_gap_pct' | 'board_gap_pct' | 'volatility_20d' |
  'aqs_score' | 'aqs_pct' | 'aqs_decile' | 'aqs_rank' | 'code' | 'name'

const boardOf = (code: string): string => {
  if (/^(688|689)/.test(code)) return 'star'
  if (/^(300|301)/.test(code)) return 'gem'
  return 'main'
}

function limitTitle(it: AuctionItem): string {
  if (it.gap_pct == null || !Number.isFinite(it.gap_pct)) return ''
  const pct = limitPct(it.code, it.name)
  const left = pct - it.gap_pct
  const norm = it.gap_norm_pct == null ? '' : ` · 板块归一化 ${it.gap_norm_pct.toFixed(2)}%`
  return `板块涨停幅度 ${pct}%，距涨停 ${left >= 0 ? left.toFixed(2) : '已超'}pp${norm}`
}

function volTitle(it: AuctionItem): string {
  const bits = [`今日竞价量 / 过去实际 ${it.vol_vs5_n ?? 0} 份快照均量`]
  if (it.vol_vs5_shrunk != null) bits.push(`样本收缩后 ${it.vol_vs5_shrunk.toFixed(2)}（先验 ${(it.vol_vs5_prior ?? 1).toFixed(2)}）`)
  if (it.vol_vs5_low_conf) bits.push('⚠ 均量样本 < 3 天，低可信')
  return bits.join(' · ')
}

function sectorTitle(it: AuctionItem): string {
  const ind = it.industry || '行业未知'
  const ig = it.industry_gap_pct == null ? '—' : `${it.industry_gap_pct.toFixed(2)}%`
  const bg = it.board_gap_pct == null ? '—' : `${it.board_gap_pct.toFixed(2)}%`
  return `同行业（≥3只）高开中位 ${ig} · 同板高开中位 ${bg} · ${ind}`
}

function trendTitle(it: AuctionItem): string {
  const pct = (v: number | null) => v == null ? '—' : `${(v * 100).toFixed(2)}%`
  return `历史趋势（严格早于信号日日K）：3日 ${pct(it.ret_3d)} · 5日 ${pct(it.ret_5d)} · 10日 ${pct(it.ret_10d)} · 20日 ${pct(it.ret_20d)}；相对板块5日 ${it.excess_ret_5d == null ? '—' : pct(it.excess_ret_5d)}；20日高点距离 ${pct(it.dist_20d_high)}`
}

function aqsFilterMatch(it: AuctionItem, f: string): boolean {
  if (!f) return true
  if (f === 'candidate') return it.aqs_candidate === true
  if (f === 'rankable') return it.aqs_rankable === true
  if (f === 'tradable') return it.aqs_tradable === true
  if (f === 'overheat') return it.aqs_overheat_consensus === true
  if (f === 'blocked') return (it.aqs_candidate_blockers?.length ?? 0) > 0
  return true
}

// 排序与筛选都基于已加载的全量数据；点表头/改条数不再请求后端。
const filtered = computed<AuctionItem[]>(() => {
  const all = result.value?.items ?? []
  const kw = keyword.value.trim().toLowerCase()
  const mg = minGap.value
  const bd = board.value
  const af = aqsFilter.value
  if (!kw && mg == null && !bd && !af) return all
  return all.filter((it) => {
    if (kw && !`${it.code} ${it.name || ''}`.toLowerCase().includes(kw)) return false
    if (mg != null && (it.gap_pct == null || it.gap_pct < mg)) return false
    if (bd && boardOf(it.code) !== bd) return false
    if (!aqsFilterMatch(it, af)) return false
    return true
  })
})

const items = computed<AuctionItem[]>(() => {
  const key = sortKey.value
  const dir = sortDir.value === 'asc' ? 1 : -1
  const good: AuctionItem[] = []
  const bad: AuctionItem[] = []
  for (const it of filtered.value) {
    const v = (it as unknown as Record<string, unknown>)[key]
    // AQS 排序把覆盖度不足或非候选（不可交易/一致过热）沉底，但保留分数展示。
    if (v == null || (typeof v === 'number' && !Number.isFinite(v)) ||
        (key === 'aqs_score' && (it.aqs_rankable === false || it.aqs_candidate === false))) bad.push(it)
    else good.push(it)
  }
  good.sort((a, b) => {
    const av = (a as unknown as Record<string, unknown>)[key]
    const bv = (b as unknown as Record<string, unknown>)[key]
    const cmp = typeof av === 'number' && typeof bv === 'number'
      ? (av as number) - (bv as number)
      : String(av).localeCompare(String(bv), 'zh-CN')
    return cmp * dir
  })
  // 空值恒定沉底（与后端口径一致），不受升降序影响
  return [...good, ...bad].slice(0, Math.max(1, limit.value))
})

// 虚拟滚动：全量数据留在内存里，DOM 只渲染视窗附近 ~30 行。
// 「全部 6000」时避免一次塞进 5500×14 个单元格把浏览器拖死。
const virtual = computed(() => {
  const all = items.value
  const viewH = typeof window === 'undefined' ? 600 : window.innerHeight * 0.62
  const start = Math.max(0, Math.floor(scrollTop.value / ROW_H) - 6)
  const end = Math.min(all.length, start + Math.ceil(viewH / ROW_H) + 12)
  return {
    rows: all.slice(start, end).map((it, i) => ({ ...it, __top: (start + i) * ROW_H })),
  }
})

function onScroll(e: Event) {
  scrollTop.value = (e.target as HTMLElement).scrollTop
}

watch([selected, keyword, board, minGap, aqsFilter, sortKey, sortDir, limit], () => {
  scrollTop.value = 0
  if (scrollEl.value) scrollEl.value.scrollTop = 0
})

const stats = computed(() => result.value?.stats ?? null)
const hasData = computed(() => result.value?.source === 'snapshot')
const canCapture = computed(() => can('data:write'))

const spanSec = computed(() => {
  const a = tsMs(result.value?.ts_min)
  const b = tsMs(result.value?.ts_max)
  return a != null && b != null && b >= a ? Math.round((b - a) / 1000) : null
})
const lowCoverage = computed(() => {
  const c = result.value?.quality?.coverage
  return c != null && c < 0.97
})
const qualityNote = computed(() => {
  const q = result.value?.quality
  if (!q || !q.total) return ''
  const parts = [`覆盖 ${q.kept}/${q.total}（${((q.coverage ?? 0) * 100).toFixed(1)}%）`]
  if (q.dead_batches) parts.push(`失败批 ${q.dead_batches}`)
  // 自由流通市值取不到时 AQS 的「竞价额/自由流通市值」维度（15 分）整体缺席，
  // 必须让用户看见，否则会误以为「这票竞价得分低」而不是「这个维度没算」
  if (q.free_float_mv === 0) parts.push('自由流通市值缺失，竞价得分缺 15 分维度')
  if (spanSec.value != null && spanSec.value > 1) parts.push(`行情时间跨 ${spanSec.value}s`)
  return parts.join(' · ')
})

function toggleSort(k: SortKey) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else {
    sortKey.value = k
    sortDir.value = k === 'code' || k === 'name' ? 'asc' : 'desc'
  }
  // 本地排序，不发请求
}

function sortArrow(k: SortKey): string {
  if (sortKey.value !== k) return ''
  return sortDir.value === 'desc' ? ' ▼' : ' ▲'
}

async function load() {
  const seq = ++reqSeq
  loading.value = !result.value
  wl.clearNote()
  addMsg.value = ''
  try {
    const r = await api.auctionSnapshot(selected.value, 'gap_pct', FULL_LIMIT, 'desc')
    if (seq !== reqSeq) return  // 切日期时的旧响应不能覆盖新结果
    result.value = r
    err.value = ''
  } catch (e: any) {
    if (seq !== reqSeq) return
    err.value = e?.message || '加载竞价快照失败'
  } finally {
    if (seq === reqSeq) loading.value = false
  }
}

async function onDateChange() {
  switching.value = true
  try {
    await load()
  } finally {
    switching.value = false
  }
}

async function loadDates() {
  try {
    const r = await api.auctionDates()
    dates.value = r.dates ?? []
    if (!selected.value && r.latest) selected.value = r.latest
  } catch {
    // 日期列表拿不到不阻断当日数据查询
  }
}

function captureMessage(r: AuctionCaptureResult): string {
  const base = r.message || (r.status === 'ok' ? '采集成功' : '采集返回')
  const bits: string[] = []
  if (r.total) bits.push(`总数 ${r.total}`)
  if (r.kept != null) bits.push(`有效 ${r.kept}`)
  if (r.coverage != null) bits.push(`覆盖 ${(r.coverage * 100).toFixed(1)}%`)
  if (r.dead_batches) bits.push(`失败批 ${r.dead_batches}`)
  if (r.outside_window) bits.push(`越界 ${r.outside_window}`)
  if (r.stale_date) bits.push(`过期 ${r.stale_date}`)
  if (r.fetch_sec != null) bits.push(`耗时 ${r.fetch_sec}s`)
  return bits.length ? `${base}（${bits.join(' / ')}）` : base
}

async function doCapture() {
  capturing.value = true
  captureMsg.value = ''
  try {
    const r = await api.auctionCapture('', force.value)
    captureMsg.value = captureMessage(r)
    if (r.status === 'ok' || r.status === 'degraded') {
      await loadDates()
      selected.value = r.date
      await load()
    }
  } catch (e: any) {
    captureMsg.value = e?.message || '采集失败'
  } finally {
    capturing.value = false
  }
}

// 竞价窗口内轻量补刷：后端 60s 缓存 + 采集后主动失效，10s 一次成本很低。
// 用 UTC+8 而不是本机时区，避免浏览器在别的时区时错过窗口。
function inAuctionWindow(): boolean {
  const d = new Date(Date.now() + 8 * 3600_000)
  const hm = d.getUTCHours() * 100 + d.getUTCMinutes()
  return hm >= 925 && hm <= 931
}

onMounted(async () => {
  await loadDates()
  await load()
  pollTimer = window.setInterval(() => {
    if (inAuctionWindow() && document.visibilityState === 'visible') void load()
  }, 10_000)
})
onUnmounted(() => {
  if (pollTimer !== undefined) window.clearInterval(pollTimer)
})
</script>

<template>
  <div class="page">
    <div class="ac-head">
      <div>
        <p class="muted ac-sub">
          9:25 撮合价即当日开盘价，配合竞价量额看「资金用真金白银投的票」；
          量额环比与高开差对比上一交易日，「量/5均」对比历史快照均量。
          数据一次加载，排序与筛选在本地完成。
        </p>
      </div>
      <div class="ac-tools">
        <input v-model="keyword" class="ac-input" placeholder="搜索代码/名称" title="本地筛选，不重新请求" />
        <select v-model="board" class="ac-select" title="按板块筛选">
          <option value="">全部板块</option>
          <option value="main">主板</option>
          <option value="gem">创业板</option>
          <option value="star">科创板</option>
        </select>
        <select v-model="aqsFilter" class="ac-select" title="按 AQS 候选/可交易/过热状态筛选">
          <option value="">AQS 全部</option>
          <option value="candidate">仅 AQS 候选</option>
          <option value="rankable">仅可排名（覆盖达标）</option>
          <option value="tradable">仅可交易</option>
          <option value="overheat">仅一致过热</option>
          <option value="blocked">仅含阻断项</option>
        </select>
        <select v-model.number="minGap" class="ac-select" title="按高开幅度筛选">
          <option :value="null">高开不限</option>
          <option :value="0">≥ 0%</option>
          <option :value="3">≥ 3%</option>
          <option :value="5">≥ 5%</option>
          <option :value="9">≥ 9%</option>
        </select>
        <TradeDatePicker
          v-model="selected"
          :dates="dates"
          latest
          align="right"
          @change="onDateChange"
        />
        <select v-model.number="limit" class="ac-select" title="本地显示条数（数据已全量加载）">
          <option :value="100">100 条</option>
          <option :value="300">300 条</option>
          <option :value="1000">1000 条</option>
          <option :value="6000">全部</option>
        </select>
        <span v-if="switching" class="ac-refreshing">加载中…</span>
        <template v-if="canCapture">
          <label class="ac-force" title="跳过本地时钟与今日已采集门禁，但仍校验行情时间戳窗口">
            <input v-model="force" type="checkbox" /> 强制重抓
          </label>
          <button class="ghost" :disabled="capturing" @click="doCapture">
            {{ capturing ? '采集中…' : '立即采集' }}
          </button>
        </template>
        <button class="ghost" title="按已落库快照查看平均高开与竞价总额的历史曲线" @click="historyOpen = true">
          历史走势
        </button>
        <button class="ghost" title="查看历史 AQS 得分与 T+1 成本后收益的验证结果" @click="validationOpen = true">
          历史验证
        </button>
      </div>
    </div>

    <div class="ac-banner">
      <span>⏱ 免费行情只有当下快照：自动采集在交易日 <b>9:26~9:29</b>，过时竞价量额变成全天累计，无法补抓。</span>
      <span>📐 环比=今日竞价量额 vs {{ fmtDate(result?.prev_date) }}；「量/5均」为本库自建快照口径。</span>
      <span v-if="qualityNote" :class="lowCoverage ? 'ac-warn' : ''">📊 {{ qualityNote }}</span>
      <span v-if="result?.market_env" title="前一交易日复盘情绪周期，仅作独立环境层展示，不揉进 AQS 权重">
        🌡 环境 {{ fmtDate(result.market_env.date) }} · {{ result.market_env.cycle }}：
        涨停 {{ result.market_env.zt_count }} / 炸板 {{ result.market_env.zb_count }} / 跌停 {{ result.market_env.dt_count }}
        · 封板率 {{ result.market_env.seal_rate }}% · 最高 {{ result.market_env.max_height }} 板
        <template v-if="result.market_env.promotion_rate != null"> · 晋级率 {{ result.market_env.promotion_rate }}%</template>
      </span>
    </div>

    <p v-if="captureMsg.trim()" class="ac-msg">{{ captureMsg }}</p>
    <p v-if="err.trim()" class="ac-err">{{ err }}</p>

    <div v-if="stats && hasData" class="kpi-grid">
      <div class="kpi">
        <span class="kpi-label">快照时间</span>
        <span class="kpi-value">{{ fmtTime(result?.captured_at) }}</span>
        <span class="kpi-note">{{ fmtDate(result?.date) }} · {{ stats.count }} 只</span>
      </div>
      <div class="kpi">
        <span class="kpi-label">平均高开</span>
        <span class="kpi-value" :class="tone(stats.avg_gap)">{{ fmtPct(stats.avg_gap) }}</span>
        <span class="kpi-note">
          高开 <b class="up">{{ stats.gap_up }}</b> / 低开 <b class="down">{{ stats.gap_down }}</b>
        </span>
      </div>
      <div class="kpi">
        <span class="kpi-label">竞价总额</span>
        <span class="kpi-value">{{ fmtAmount(stats.total_amount) }}</span>
        <span class="kpi-note">总量 {{ fmtVol(stats.total_vol) }} 手</span>
      </div>
      <div class="kpi">
        <span class="kpi-label">对比基准</span>
        <span class="kpi-value">{{ fmtDate(result?.prev_date) }}</span>
        <span class="kpi-note">5 日均量：{{ (result?.avg5_dates ?? []).length }} 个交易日</span>
      </div>
    </div>

    <div v-if="loading && !result" class="ac-empty">加载中…</div>
    <div v-else-if="!hasData" class="ac-empty">
      <template v-if="result && result.source === 'none'">
        {{ fmtDate(selected || result.date) }} 尚无竞价快照。<br />
        自动采集只在交易日 9:26~9:29 运行；免费源过时不补抓。
      </template>
      <template v-else>暂无数据</template>
    </div>

    <section v-else class="panel ac-panel" :class="{ 'ac-stale': switching }">
      <div class="ac-table-wrap" ref="scrollEl" @scroll.passive="onScroll">
        <div class="ac-row ac-head-row">
          <span class="ac-sortable" :class="{ on: sortKey === 'code' }" @click="toggleSort('code')">代码{{ sortArrow('code') }}</span>
          <span class="ac-sortable" :class="{ on: sortKey === 'name' }" @click="toggleSort('name')">名称{{ sortArrow('name') }}</span>
          <span class="c">竞价价</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'gap_pct' }" @click="toggleSort('gap_pct')">高开{{ sortArrow('gap_pct') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'vol' }" @click="toggleSort('vol')">竞价量{{ sortArrow('vol') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'amount' }" @click="toggleSort('amount')">竞价额{{ sortArrow('amount') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'turnover' }" @click="toggleSort('turnover')">换手{{ sortArrow('turnover') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'amount_mv_pct' }" @click="toggleSort('amount_mv_pct')" title="竞价成交额 ÷ 流通市值">额/市值{{ sortArrow('amount_mv_pct') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'vol_vs5' }" @click="toggleSort('vol_vs5')">量/5均{{ sortArrow('vol_vs5') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'vol_chg_pct' }" @click="toggleSort('vol_chg_pct')">量环比{{ sortArrow('vol_chg_pct') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'amount_chg_pct' }" @click="toggleSort('amount_chg_pct')">额环比{{ sortArrow('amount_chg_pct') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'gap_chg_pp' }" @click="toggleSort('gap_chg_pp')">高开差{{ sortArrow('gap_chg_pp') }}</span>
          <span class="c">昨高开</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'ret_5d' }" @click="toggleSort('ret_5d')" title="历史趋势：5日 / 20日涨跌幅（只用早于信号日的日K）；点击按5日涨跌幅排序">趋势{{ sortArrow('ret_5d') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'industry_gap_pct' }" @click="toggleSort('industry_gap_pct')" title="同行业（≥3只）或同板高开中位数，作为板块竞价强度代理；单元格显示行业优先、否则板块高开中位">板块{{ sortArrow('industry_gap_pct') }}</span>
          <span class="ac-sortable c" :class="{ on: sortKey === 'aqs_score' }" @click="toggleSort('aqs_score')" title="AQS v2 机会质量分：固定 100 分制，独立风险扣分；悬停看覆盖度/分位/候选与阻断项">竞价得分{{ sortArrow('aqs_score') }}</span>
          <span class="c">操作</span>
        </div>
        <div class="ac-virtual" :style="{ height: (items.length * ROW_H) + 'px' }">
          <div
            v-for="it in virtual.rows"
            :key="it.code"
            class="ac-row ac-data-row ac-virtual-row"
            :class="{ 'ac-row-even': (it.__top / ROW_H) % 2 === 1 }"
            :style="{ top: it.__top + 'px' }"
          >
          <!-- 代码：项目自绘日K；名称：东方财富 iframe 日K（与自选列表一致） -->
          <span class="ac-code code-link" :title="`查看 ${it.code} 自绘日K`" @click.stop="openSelfKline(it.code, it.name)">{{ it.code }}</span>
          <span class="ac-name link" :title="it.name ? `查看 ${it.name} 东方财富行情` : ''" @click.stop="openEmChart(it.code, it.name)">{{ it.name || '—' }}</span>
          <span class="c">{{ fmtNum(it.price) }}</span>
          <span class="c" :class="tone(it.gap_pct)" :title="limitTitle(it)">{{ fmtPct(it.gap_pct) }}</span>
          <span class="c">{{ fmtVol(it.vol) }}</span>
          <span class="c">{{ fmtAmount(it.amount) }}</span>
          <span class="c">{{ fmtNum(it.turnover) }}%</span>
          <span class="c">{{ fmtRatio(it.amount_mv_pct) }}</span>
          <span class="c" :class="{ 'ac-lowconf': it.vol_vs5_low_conf }" :title="volTitle(it)">{{ fmtNum(it.vol_vs5) }}</span>
          <span class="c" :class="tone(it.vol_chg_pct)">{{ fmtPct(it.vol_chg_pct) }}</span>
          <span class="c" :class="tone(it.amount_chg_pct)">{{ fmtPct(it.amount_chg_pct) }}</span>
          <span class="c" :class="tone(it.gap_chg_pp)">{{ fmtPP(it.gap_chg_pp) }}</span>
          <span class="c muted">{{ fmtPct(it.prev_gap_pct) }}</span>
          <span class="c ac-trend" :class="tone(it.ret_5d)" :title="trendTitle(it)">
            {{ fmtRet(it.ret_5d) }}<small class="ac-subval">{{ fmtRet(it.ret_20d) }}</small>
          </span>
          <span class="c" :title="sectorTitle(it)">{{ fmtPct(it.industry_gap_pct ?? it.board_gap_pct) }}</span>
          <span class="c ac-score" :class="{ hot: it.aqs_score != null && it.aqs_score >= 70, cand: it.aqs_candidate }" :title="scoreTitle(it)">
            <span v-if="it.aqs_candidate" class="ac-flag">★</span>
            <span v-else-if="it.aqs_overheat_consensus" class="ac-flag warn">⚠</span>
            {{ fmtScore(it.aqs_score) }}<small v-if="it.aqs_pct != null" class="ac-pct">P{{ Math.round(it.aqs_pct) }}</small><small v-else class="ac-pct">—</small>
          </span>
          <span class="c ac-op">
            <button
              class="ghost wl-mini"
              :class="{ on: wl.isAdded(it.code) }"
              :disabled="wl.isPending(it.code)"
              :title="wl.isAdded(it.code) ? '再点一次移出自选' : '加入自选观察'"
              @click.stop="toggleWatchlist(it.code, it.name)"
            >{{ wl.labelFor(it.code) }}</button>
          </span>
          </div>
        </div>
      </div>
      <p v-if="addMsg.trim()" class="ac-add-msg">{{ addMsg }}</p>
      <p class="muted ac-foot">
        共 {{ result?.total }} 只，筛选后 {{ filtered.length }} 只，当前列表 {{ items.length }} 只（屏幕渲染 {{ virtual.rows.length }} 行）。
        「高开差」单位为百分点（pp）；无上一交易日快照或停牌时对比列显示「—」。
        「额/市值」= 竞价成交额 ÷ 流通市值，市值随快照在采集时落库（旧快照无此列显示「—」）。
        「量/5均」= 今日竞价量 ÷ 过去实际快照均量（样本不足会标低可信并按样本量收缩）。
        「竞价得分」= AQS v2 机会质量分（固定 100 分制，不是上涨概率）：竞价信号 60（高开 15、量/5均 10、
        竞价额/自由流通市值 15、绝对成交额 5、高开差 5、板块/行业竞价强度 10）+ 历史趋势 40
        （3/5日、10日、相对板块、均线/20日高点）− 独立风险惩罚（过热/连板/波动/走弱，最多 40）。
        高开与量比按板块归一化/样本量收缩；缺失维度用当日横截面中性先验填充并展示覆盖度；
        ★=AQS 候选（可排名+可交易+未一致过热），⚠=历史强势仍大幅高开的一致过热；悬停得分列可见分位/十分位/排名、
        风险拆分、缺失维度与阻断项。历史特征严格只取当日之前的日 K（5日/20日列），
        「竞价额/自由流通市值」的分母是自由流通股本 × 竞价价，与「额/市值」列的流通市值口径不同。
        环境层（前一交易日情绪周期）独立展示，不参与 AQS 权重；未匹配量/撤单率/虚拟价格轨迹暂缺数据源。
        历史验证为 T 收盘→T+1 收盘、严格 T+1、扣交易成本的方向性检查，历史快照天数少时仅供探索、不可当收益承诺。
      </p>
    </section>

    <KlineModal
      v-if="klineModal"
      :code="klineModal.code"
      :name="klineModal.name"
      @close="klineModal = null"
    />
    <EmChartModal
      v-if="emModal"
      :code="emModal.code"
      :name="emModal.name"
      @close="emModal = null"
    />
    <AuctionHistoryModal v-if="historyOpen" @close="historyOpen = false" />
    <AuctionValidationModal v-if="validationOpen" @close="validationOpen = false" />
  </div>
</template>

<style scoped>
.page { display: flex; flex-direction: column; gap: 12px; }
.ac-head {
  display: flex; align-items: flex-start; justify-content: space-between;
  flex-wrap: wrap; gap: 10px 16px;
}
.ac-sub { font-size: 12px; margin: 0 0 4px; line-height: 1.5; max-width: 720px; }
.ac-tools { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
.ac-select, .ac-input {
  background: var(--bg); color: var(--text); border: 1px solid var(--border);
  border-radius: 8px; padding: 7px 8px; font-size: 12px; font-family: inherit;
}
.ac-input { width: 140px; }
.ac-force { font-size: 12px; color: var(--text-dim); display: flex; align-items: center; gap: 4px; }

.ac-banner {
  display: flex; flex-wrap: wrap; gap: 4px 20px;
  padding: 8px 12px; border: 1px solid var(--border);
  border-radius: 8px; background: color-mix(in srgb, var(--accent, #58a6ff) 6%, transparent);
  font-size: 12px; line-height: 1.5;
}
.ac-warn { color: var(--danger, #f85149); font-weight: 600; }
.ac-msg {
  margin: 0; padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--accent); color: var(--accent);
  background: color-mix(in srgb, var(--accent) 8%, transparent);
}
.ac-err {
  margin: 0; padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--danger, #f85149); color: var(--danger, #f85149);
}
.ac-empty {
  padding: 40px 12px; text-align: center; font-size: 13px;
  color: var(--text-dim); border: 1px dashed var(--border); border-radius: 8px;
  line-height: 1.8;
}

.kpi-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 10px; }
.kpi {
  display: flex; flex-direction: column; gap: 3px;
  padding: 10px 12px; border: 1px solid var(--border); border-radius: 8px;
}
.kpi-label { font-size: 11px; color: var(--text-dim); }
.kpi-value { font-size: 19px; font-weight: 700; font-variant-numeric: tabular-nums; }
.kpi-note { font-size: 11px; color: var(--muted, #8b949e); }

.ac-panel { padding: 8px 10px 10px; }
.ac-table-wrap { overflow-y: auto; overflow-x: hidden; max-height: 62vh; min-width: 0; }
.ac-stale .ac-table-wrap { opacity: 0.6; }
.ac-refreshing { font-size: 11px; color: var(--accent, #58a6ff); }
.ac-row {
  display: grid;
  grid-template-columns:
    minmax(0, 0.75fr) minmax(0, 1.2fr) minmax(0, 0.68fr) minmax(0, 0.85fr)
    minmax(0, 0.8fr) minmax(0, 0.85fr) minmax(0, 0.8fr) minmax(0, 1.02fr)
    minmax(0, 0.8fr) minmax(0, 1.08fr) minmax(0, 1.08fr) minmax(0, 0.88fr)
    minmax(0, 0.8fr) minmax(0, 0.75fr) minmax(0, 0.7fr) minmax(0, 1.1fr)
    minmax(0, 0.88fr);
  align-items: center; gap: 4px;
  padding: 6px 6px; min-width: 0;
  height: 30px; box-sizing: border-box;  /* 必须与脚本 ROW_H 一致 */
}
.ac-row > span { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.ac-head-row {
  font-size: 11px; color: var(--text-dim);
  border-bottom: 1px solid var(--border); position: sticky; top: 0;
  background: var(--bg); z-index: 2;
}
.ac-virtual { position: relative; min-width: 0; }
.ac-virtual-row { position: absolute; left: 0; right: 0; width: 100%; }
.ac-data-row { font-size: 12px; border-radius: 5px; font-variant-numeric: tabular-nums; }
.ac-data-row.ac-row-even { background: var(--bg-soft, transparent); }
.ac-sortable { cursor: pointer; user-select: none; white-space: nowrap; }
.ac-sortable:hover, .ac-sortable.on { color: var(--accent, #58a6ff); }
.ac-sortable.on { font-weight: 600; }
.c { text-align: center; }
.ac-code { font-family: ui-monospace, monospace; }
.ac-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
/* 代码 → 自绘日K，名称 → 东财行情；与自选列表/资金趋势页同一交互口径 */
.ac-code.code-link, .ac-name.link { cursor: pointer; }
.ac-code.code-link:hover, .ac-name.link:hover { color: var(--accent, #58a6ff); }
.ac-op { white-space: nowrap; }
/* AQS 得分：≥70 加粗高亮，一眼扫出高质量竞价；具体分母看 title */
.ac-score { font-variant-numeric: tabular-nums; font-weight: 600; }
.ac-score.hot { color: var(--up, #f85149); }
.ac-score.cand { background: color-mix(in srgb, #d29922 14%, transparent); border-radius: 4px; }
.ac-flag { color: #d29922; font-size: 11px; margin-right: 2px; }
.ac-flag.warn { color: var(--danger, #f85149); }
.ac-pct { margin-left: 3px; font-size: 10px; font-weight: 400; color: var(--text-dim); }
.ac-trend { white-space: nowrap; }
.ac-subval { display: block; font-size: 10px; color: var(--text-dim); line-height: 1; }
.ac-lowconf { color: var(--text-dim); text-decoration: underline dotted; }
/* 与曾涨停观察的「加自选」按钮同款（ghost wl-mini），别在这里另起一套样式 */
.wl-mini { font-size: 11px; padding: 2px 8px; }
.wl-mini:disabled { opacity: 0.5; cursor: default; }
/* 已在自选：按钮保持可点（再点即移除），只换配色提示当前状态 */
.wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.ac-add-msg {
  margin: 8px 2px 0; padding: 6px 10px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--accent, #58a6ff); color: var(--accent, #58a6ff);
  background: color-mix(in srgb, var(--accent, #58a6ff) 8%, transparent);
}
.ac-foot { font-size: 11px; line-height: 1.6; margin: 8px 2px 0; }

.up { color: var(--up, #f85149); }
.down { color: var(--down, #3fb950); }

/* 中等宽度（侧栏已收起但不足 17 列）：隐藏换手、昨高开、板块/行业，保留 14 列避免横滚 */
@media (max-width: 960px) and (min-width: 769px) {
  .ac-row {
    grid-template-columns:
      minmax(0, 0.75fr) minmax(0, 1.2fr) minmax(0, 0.68fr) minmax(0, 0.85fr)
      minmax(0, 0.8fr) minmax(0, 0.85fr) minmax(0, 1.02fr) minmax(0, 0.8fr)
      minmax(0, 1.08fr) minmax(0, 1.08fr) minmax(0, 0.88fr) minmax(0, 0.75fr)
      minmax(0, 1.1fr) minmax(0, 0.88fr);
    gap: 3px; padding: 6px 5px;
  }
  .ac-data-row { font-size: 11px; }
  .ac-head-row { font-size: 10.5px; }
  .ac-row > :nth-child(7),
  .ac-row > :nth-child(13),
  .ac-row > :nth-child(15) { display: none; }
}

/* 移动端只留代码/名称/高开/竞价量/竞价额/操作六列；其余列 display:none
   直接从 grid 流里移除，不用维护第二套行模板。 */
@media (max-width: 768px) {
  .ac-sub { max-width: none; }
  .ac-tools { width: 100%; }
  .ac-input { width: 100%; }
  .ac-row {
    grid-template-columns:
      minmax(38px, 0.95fr) minmax(48px, 1.35fr) minmax(42px, 0.95fr)
      minmax(36px, 0.85fr) minmax(42px, 0.95fr) minmax(44px, 0.95fr);
    min-width: 0; gap: 3px; padding: 6px 4px;
  }
  .ac-head-row { font-size: 10.5px; }
  .ac-data-row { font-size: 11px; }
  .ac-virtual { min-width: 0; }
  .ac-table-wrap { max-height: 56vh; }
  /* 列序：1代码 2名称 3竞价价 4高开 5竞价量 6竞价额 7换手 8竞价额/市值
     9量/5均 10量环比 11额环比 12高开差 13昨高开 14趋势 15板块/行业
     16竞价得分 17操作 */
  .ac-row > :nth-child(3),
  .ac-row > :nth-child(n+7):nth-child(-n+16) { display: none; }
}
</style>