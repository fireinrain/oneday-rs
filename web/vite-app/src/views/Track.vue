<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { api, http, type KellyResult, type TrackRow, type TrackSummary, type TrackDailyRow } from '../api'
import { pollTask } from '../composables/useTaskPoll'
import { useAbortOnUnmount } from '../composables/useAbortOnUnmount'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'

const pool = ref<TrackRow[]>([])
const summary = ref<TrackSummary | null>(null)
const loading = ref(false)
const refreshing = ref(false)
const err = ref('')
/** 刷新/补跑的结果提示。原先只有 err，导致「刷新成功但没变化」零反馈。 */
const msg = ref('')
/** 补跑入池的区间；留空则全量扫描（lookback=0）。 */
const cuStart = ref('')
const cuEnd = ref('')
const cuOpen = ref(false)
// 卸载即中断在飞的后台任务轮询（Game/Backtest/Track/Picker 四处同源问题）
const aborts = useAbortOnUnmount()

const selectedIds = ref<number[]>([])
const confirmBatch = ref(false)

const batchBarText = computed(() => {
  const names = pool.value.filter((r) => selectedIds.value.includes(r.id)).map((r) => r.name)
  if (!names.length) return ''
  const head = names.slice(0, 6).join('、')
  return names.length > 6 ? head + ` 等 ${names.length} 项` : names.join('、') + `（共 ${names.length} 项）`
})

const allSelected = computed(() => pool.value.length > 0 && pool.value.every((r) => selectedIds.value.includes(r.id)))
const someSelected = computed(() => selectedIds.value.length > 0 && !allSelected.value)
const activeSelectedIds = computed(() => {
  const active = new Set(
    pool.value.filter((r) => r.status !== 'exited' && r.status !== 'expired').map((r) => r.id),
  )
  return selectedIds.value.filter((id) => active.has(id))
})

function toggleAll(ev: Event) {
  selectedIds.value = (ev.target as HTMLInputElement).checked ? pool.value.map((r) => r.id) : []
  confirmBatch.value = false
}

function toggleSelect(id: number) {
  if (selectedIds.value.includes(id)) {
    selectedIds.value = selectedIds.value.filter((x) => x !== id)
  } else {
    selectedIds.value = [...selectedIds.value, id]
  }
  confirmBatch.value = false
}

function clearSelection() {
  selectedIds.value = []
  confirmBatch.value = false
}

async function doBatchRemove() {
  const ids = [...activeSelectedIds.value]
  if (!ids.length) return
  try {
    await api.trackBatchDeactivate(ids)
    selectedIds.value = []
    confirmBatch.value = false
    await loadPool()
  } catch (e: any) {
    confirmBatch.value = false
    err.value = e?.message
  }
}

const statusFilter = ref('')
const industryFilter = ref('')
const sortField = ref('entry_score')
const sortDir = ref('desc')

// 前端模糊搜索：代码 / 名称 / 拼音（全拼或首字母）
const q = ref('')

// pinyin-pro 体积 145kB(gzip)，其中 dict1.mjs 一个字典就 353KB(未压缩)，
// 而**只有用户在搜索框输入中文时**才需要它。改成首次输入时才动态 import：
// 未搜索的绝大多数用户不再为这个字典付首屏成本，
// 真要搜时多一个异步 chunk，换来首屏 -145kB。
let _py: typeof import('pinyin-pro')['pinyin'] | null = null
let _pyLoading: Promise<void> | null = null
async function ensurePinyin() {
  if (_py) return
  if (!_pyLoading) {
    _pyLoading = import('pinyin-pro').then((m) => {
      _py = m.pinyin
    })
  }
  await _pyLoading
}

const py = (s: string, first = false) =>
  _py
    ? _py(s || '', { pattern: first ? 'first' : 'pinyin', toneType: 'none' })
        .replace(/\s+/g, '')
        .toLowerCase()
    : ''

// 搜索状态：拼音字典是否就绪。未就绪时先只用代码/名称匹配，
// 就绪后自动重算补上拼音匹配——避免用户「打完字还是搜不到拼音」还需手动刷新。
const pinyinReady = ref(false)
const filteredPool = computed(() => {
  const kw = q.value.trim().toLowerCase()
  if (!kw) return pool.value
  // 必须读 pinyinReady.value（响应式），不能只读 _py（普通变量）：
  // 动态 import resolve 后 watch 只写 pinyinReady，若 computed 没订阅它，
  // Vue 不会重算 —— 手快的用户打完字就停，拼音结果永远出不来，
  // 得再敲一个字符才会刷新。读一次即可建立依赖。
  if (!pinyinReady.value || !_py) {
    return pool.value.filter(
      (r) => r.code.toLowerCase().includes(kw) || (r.name || '').toLowerCase().includes(kw)
    )
  }
  return pool.value.filter(
    (r) =>
      r.code.toLowerCase().includes(kw) ||
      (r.name || '').toLowerCase().includes(kw) ||
      py(r.name).includes(kw) ||
      py(r.name, true).includes(kw)
  )
})

watch(q, async (v) => {
  if (!v.trim() || pinyinReady.value) return
  await ensurePinyin()
  if (_py) pinyinReady.value = true
})

const klineCode = ref('')
const klineName = ref('')
const klineStart = ref('')
const klineEnd = ref('')

const detailId = ref<number | null>(null)
const detailTrack = ref<TrackRow | null>(null)
const detailDaily = ref<TrackDailyRow[]>([])

const backtestStats = ref<{ total: number; win_rate: number | null; avg_pnl_pct: number | null; exit_reasons: Record<string, number> } | null>(null)

  // 已退出/已过期已移除：这两类现在是**硬删除**（purge_track_dead），
  // 留着选项会让人以为筛得到，实际恒为空。
  const STATUSES = [
    { value: '', label: '全部' },
    { value: 'ready', label: '可入场' },
    { value: 'pulling_back', label: '回调中' },
    { value: 'watching', label: '观察中' },
    { value: 'entered', label: '已入场' },
  ]

  // 待办 / 全部：硬删除清掉废票后池里仍有 289 只，其中 83 只距支撑位 >10%
  // （回调才刚开始，7 天窗口内轮不到看）。默认只显示今天能动手的。
  const VIEWS = [
    { value: 'todo', label: '待办', hint: '已给信号 + 已回踩支撑位 5% 内 + 刚入池' },
    { value: 'all', label: '全部', hint: '7 天窗口内全部在跟踪的票' },
  ]
  const viewFilter = ref('todo')

const SORT_OPTIONS = [
  { value: 'entry_score', label: '评分' },
  { value: 'pull_pct', label: '回调幅度' },
  { value: 'vol_ratio', label: '量比' },
  { value: 'days_since_zt', label: '跟踪天数' },
  { value: 'zt_date', label: '涨停日' },
  { value: 'created_at', label: '入池时间' },
]

async function loadPool() {
  loading.value = true
  err.value = ''
  try {
      const params: any = { sort_by: sortField.value, sort_dir: sortDir.value }
      if (statusFilter.value) params.status = statusFilter.value
      if (industryFilter.value) params.industry = industryFilter.value
      if (!statusFilter.value) params.view = viewFilter.value
    const [p, s] = await Promise.all([api.trackPool(params), api.trackSummary()])
    pool.value = p
    summary.value = s
    const alive = new Set(p.map((r) => r.id))
    selectedIds.value = selectedIds.value.filter((id) => alive.has(id))
    if (!selectedIds.value.length) confirmBatch.value = false
  } catch (e: any) {
    err.value = e?.message
  } finally {
    loading.value = false
  }
}

async function loadBacktestStats() {
  try {
    backtestStats.value = await http.get('/api/track/backtest-stats').then(r => r.data)
  } catch { backtestStats.value = null }
}

function toggleSort(field: string) {
  if (sortField.value === field) {
    sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  } else {
    sortField.value = field
    sortDir.value = field === 'zt_date' ? 'desc' : 'asc'
  }
  loadPool()
}

function sortIndicator(field: string) {
  if (sortField.value !== field) return ''
  return sortDir.value === 'desc' ? ' ↓' : ' ↑'
}

async function refreshAll() {
  refreshing.value = true
  // 声明在 try 外：finally 要 release，而 try 内抛错时它可能还没被创建。
  let ac: AbortController | null = null
  try {
    const t = await api.trackRefresh()
    // 20 分钟上限 + 退避；原先 `for(;;)` 遇任务卡 running 就死等。
    // error 状态不额外抛：下面的 err 由调用方统一给，这里只等终态。
    // signal：离开页面就停，别每 3s 继续打接口到超时。
    ac = aborts.make()
    const r = await pollTask(
      () => api.trackTask(t.task_id),
      (x) => x.status === 'done' || x.status === 'error',
      (x) => x,
      { interval: 3000, backoff: 1.15, signal: ac.signal }
    )
    if (r.status === 'error') throw new Error(r.error || '刷新失败')
    // 必须展示 result：原先只等终态就丢弃它，于是「刷新成功但列表没变」
    // 与「确实推进了」在界面上完全一样，漏跑的交易日也就无从察觉。
    const res = r.result
    const cu = res?.catch_up
    const parts = [`刷新 ${res?.updated ?? 0} 只`, `新增 ready ${res?.ready ?? 0} 只`]
    if (cu?.filled_total) {
      const shown = (cu.filled ?? []).slice(0, 5).join('、')
      const more = cu.filled_total > 5 ? ' 等' : ''
      parts.push(`补回漏跑 ${cu.filled_total} 天（${shown}${more}）共 ${cu.added} 只`)
    } else {
      parts.push(`补跑入池：近 ${cu?.scanned ?? 0} 个交易日无漏跑`)
    }
    // 「补不出」是常态（老数据缺字段/全被过滤），单独低调提示，不与漏跑混为一谈
    if (cu?.empty_total) parts.push(`另 ${cu.empty_total} 天数据不合格补不出`)
    msg.value = parts.join('，')
    await loadPool()
  } catch (e: any) {
    if (e?.name === 'AbortError') return   // 卸载/取代，不是失败
    err.value = e?.message
  } finally {
    if (ac) aborts.release(ac)
    refreshing.value = false
  }
}

/** 只补入池、不做状态流转。用于容器停机超过默认 20 个交易日回看窗口的情况。 */
async function catchUp() {
  refreshing.value = true
  let ac: AbortController | null = null
  try {
    // 留空 = 用服务端默认的 20 个交易日回看窗口（与「刷新」内含的补跑一致）。
    // **不要**在这里传 lookback=0：那是「全量历史」，本机可回溯到 504 个交易日，
    // 每个都要跑一遍 pool_from_limit_up，代价与产出完全不成比例。
    // 只有显式给了起止日期才放开区间——那时范围是用户自己定的。
    const ranged = !!(cuStart.value || cuEnd.value)
    const t = await api.trackCatchUp({
      start: cuStart.value || undefined,
      end: cuEnd.value || undefined,
      lookback: ranged ? 0 : undefined,
    })
    ac = aborts.make()
    const r = await pollTask(
      () => api.trackTask(t.task_id),
      (x) => x.status === 'done' || x.status === 'error',
      (x) => x,
      { interval: 3000, backoff: 1.15, signal: ac.signal }
    )
    if (r.status === 'error') throw new Error(r.error || '补跑失败')
    const res = r.result
    const n = res?.filled_total ?? 0
    if (n) {
      const shown = (res?.filled ?? []).slice(0, 5).join('、')
      msg.value = `补回漏跑 ${n} 天（${shown}${n > 5 ? ' 等' : ''}）共 ${res?.added ?? 0} 只；再点「刷新」推进状态`
    } else {
      msg.value = `扫描 ${res?.scanned ?? 0} 个交易日，无漏跑${res?.empty_total ? `（${res.empty_total} 天数据不合格）` : ''}`
    }
    await loadPool()
  } catch (e: any) {
    if (e?.name === 'AbortError') return
    err.value = e?.message
  } finally {
    if (ac) aborts.release(ac)
    refreshing.value = false
  }
}

async function removeItem(id: number) {
  try {
    await api.trackRemove(id)
    await loadPool()
  } catch (e: any) {
    err.value = e?.message
  }
}

async function confirmEntry(id: number) {
  try {
    await api.trackConfirm(id)
    await loadPool()
  } catch (e: any) {
    err.value = e?.message
  }
}

async function manualExit(id: number) {
  try {
    await http.post(`/api/track/pool/${id}/exit`)
    await loadPool()
  } catch (e: any) {
    err.value = e?.message
  }
}

async function showDetail(id: number) {
  try {
    const data = await api.trackDetail(id)
    detailTrack.value = data.track
    detailDaily.value = data.daily
    detailId.value = id
  } catch (e: any) {
    err.value = e?.message
  }
}

function closeDetail() {
  detailId.value = null
  detailTrack.value = null
  detailDaily.value = []
}

function showKline(row: TrackRow) {
  klineCode.value = row.code
  klineName.value = row.name
  klineStart.value = ''
  klineEnd.value = ''
}

const emChart = ref<{ code: string; name: string } | null>(null)

// ---- 自选切换 ----
// 走共享 composable：跟踪池同一只票可能有多条记录，按 code 记状态保证同步（详见 composable 注释）。
const wl = useWatchlistToggle()

function closeKline() {
  klineCode.value = ''
}

function statusColor(s: string) {
  switch (s) {
    case 'ready': return 'var(--up, #ef5350)'
    case 'pulling_back': return '#ffab00'
    case 'watching': return 'var(--muted, #8b949e)'
    case 'entered': return 'var(--down, #26a69a)'
    case 'exited': return '#6e7681'
    case 'expired': return '#484f58'
    default: return 'var(--muted, #8b949e)'
  }
}

function statusLabel(s: string) {
  switch (s) {
    case 'watching': return '观察'
    case 'pulling_back': return '回调'
    case 'ready': return '可入场'
    case 'entered': return '已入场'
    case 'exited': return '已退出'
    case 'expired': return '过期'
    default: return s
  }
}

function supportLabel(level: string | null) {
  switch (level) {
    case 'close': return '收盘价'
    case 'half': return '半分位'
    case 'open': return '开盘价'
    case 'low': return '最低价'
    case 'broken': return '已破位'
    default: return '—'
  }
}

function exitReasonLabel(reason: string | null) {
  switch (reason) {
    case 'broken_support': return '破支撑'
    case 'too_deep': return '回调过深'
    case 'distribution': return '出货'
    case 'max_days': return '超时'
    case 'stop_loss': return '止损'
    case 'take_profit': return '止盈'
    case 'trailing_stop': return '移动止损'
    case 'manual': return '已停用'
    case 'manual_exit': return '手动退出'
    default: return reason || '—'
  }
}

function fmtPct(v: number | null) {
  if (v == null) return '—'
  return v.toFixed(2) + '%'
}

function fmtPrice(v: number | null) {
  if (v == null) return '—'
  return v.toFixed(2)
}

function fmtDate(d: string | null) {
  if (!d) return '—'
  if (d.length === 8) return d.slice(0, 4) + '-' + d.slice(4, 6) + '-' + d.slice(6, 8)
  return d
}

function fmtKelly(k: KellyResult | null) {
  if (!k || k.position_pct <= 0) return '—'
  return (k.position_pct * 100).toFixed(1) + '%'
}

function kellyTooltip(k: KellyResult | null) {
  if (!k) return ''
  const lines = [
    `胜率: ${(k.win_rate * 100).toFixed(1)}%`,
    `盈亏比: ${k.odds_ratio.toFixed(2)}`,
    `全凯利: ${(k.kelly_full * 100).toFixed(1)}%`,
    `半凯利: ${(k.kelly_half * 100).toFixed(1)}%`,
  ]
  if (k.risk_pct != null) lines.push(`风险: ${k.risk_pct.toFixed(2)}%`)
  if (k.reward_pct != null) lines.push(`目标: ${k.reward_pct.toFixed(2)}%`)
  if (k.reason === 'half_kelly_capped') lines.push('已封顶30%')
  if (k.reason === 'no_edge') lines.push('无正期望，不建议入场')
  return lines.join('\n')
}

const industries = computed(() => {
  const set = new Set<string>()
  for (const r of pool.value) {
    if (r.zt_industry) set.add(r.zt_industry)
  }
  return [...set].sort()
})

onMounted(() => {
  loadPool()
  loadBacktestStats()
})
</script>

<template>
  <div class="track-page">
    <div class="page-head">
      <h2>涨停跟踪</h2>
        <div class="flex gap8">
          <button class="ghost" :disabled="refreshing" @click="refreshAll">
            {{ refreshing ? '刷新中…' : '刷新' }}
          </button>
          <button class="ghost" :disabled="refreshing" @click="cuOpen = !cuOpen">
            补跑入池
          </button>
        </div>
      </div>

      <!-- 补跑：容器在某天 15:25 不在线，那天的涨停股就永远没入池，
           「刷新」只能推进已在池里的票，补不回来。这里可指定区间重扫。 -->
      <div v-if="cuOpen" class="mt12 muted" style="font-size:12px">
        <input v-model="cuStart" placeholder="起始 YYYYMMDD" style="width:120px" />
        <span class="muted">→</span>
        <input v-model="cuEnd" placeholder="结束 YYYYMMDD" style="width:120px" />
        <button class="ghost" style="margin-left:8px" :disabled="refreshing" @click="catchUp">
          {{ refreshing ? '补跑中…' : '执行补跑' }}
        </button>
        <span class="muted" style="margin-left:8px">留空 = 近 20 个交易日（与「刷新」一致）</span>
      </div>

      <div v-if="msg" class="mt12 accent">{{ msg }}</div>


      <div v-if="summary" class="summary-bar">
        <span class="stat" style="color: var(--up, #ef5350)">可入场 {{ summary.ready }}</span>
        <span class="stat" style="color: #ffab00">回调中 {{ summary.pulling_back }}</span>
        <span class="stat" style="color: var(--muted, #8b949e)">观察中 {{ summary.watching }}</span>
        <span class="stat" style="color: var(--down, #26a69a)">已入场 {{ summary.entered }}</span>
        <span class="stat muted">池内 {{ summary.total }} 只 · {{ summary.window_days || 7 }} 天窗口</span>
        <span v-if="summary.avg_pull_pct != null" class="stat muted">
        平均回调 {{ summary.avg_pull_pct.toFixed(1) }}%
      </span>
      <span v-if="summary.hit_rate != null" class="stat muted">
        盈利率 {{ summary.hit_rate }}%
      </span>
      <span v-if="summary.avg_entry_score != null" class="stat muted">
        平均评分 {{ summary.avg_entry_score }}
      </span>
    </div>

    <div v-if="backtestStats && backtestStats.total > 0" class="backtest-bar">
      <span class="stat">退出统计: {{ backtestStats.total }}笔</span>
      <span v-if="backtestStats.win_rate != null" class="stat" :style="{ color: backtestStats.win_rate >= 50 ? 'var(--up)' : 'var(--down)' }">
        胜率 {{ backtestStats.win_rate }}%
      </span>
      <span v-if="backtestStats.avg_pnl_pct != null" class="stat" :style="{ color: backtestStats.avg_pnl_pct >= 0 ? 'var(--up)' : 'var(--down)' }">
        均盈 {{ backtestStats.avg_pnl_pct > 0 ? '+' : '' }}{{ backtestStats.avg_pnl_pct }}%
      </span>
      <span v-for="(count, reason) in backtestStats.exit_reasons" :key="reason" class="stat muted">
        {{ exitReasonLabel(reason) }} {{ count }}
      </span>
    </div>

    <div class="filters">
      <input
        v-model="q"
        placeholder="搜索 代码 / 名称 / 拼音"
        style="min-width: 180px; padding: 6px 8px; background: var(--panel, #23272e); color: var(--text, #e8eaed); border: 1px solid var(--border, #3a3f47); border-radius: 8px"
      />
        <select v-model="statusFilter" @change="loadPool">
          <option v-for="s in STATUSES" :key="s.value" :value="s.value">{{ s.label }}</option>
        </select>
        <select v-model="viewFilter" @change="loadPool" :title="VIEWS.find((v) => v.value === viewFilter)?.hint">
          <option v-for="v in VIEWS" :key="v.value" :value="v.value">{{ v.label }}视图</option>
        </select>
      <select v-model="industryFilter" @change="loadPool">
        <option value="">全部行业</option>
        <option v-for="ind in industries" :key="ind" :value="ind">{{ ind }}</option>
      </select>
      <select v-model="sortField" @change="loadPool">
        <option v-for="s in SORT_OPTIONS" :key="s.value" :value="s.value">{{ s.label }}</option>
      </select>
      <button class="ghost" @click="sortDir = sortDir === 'desc' ? 'asc' : 'desc'; loadPool()">
        {{ sortDir === 'desc' ? '↓' : '↑' }}
      </button>
    </div>

    <div v-if="selectedIds.length" class="batch-bar">
      <span class="muted">已选 {{ selectedIds.length }} 项：{{ batchBarText }}</span>
      <template v-if="!confirmBatch">
        <button class="ghost sm danger" :disabled="!activeSelectedIds.length" @click="confirmBatch = true">
          批量停用
        </button>
        <button class="ghost sm" @click="clearSelection">取消选择</button>
      </template>
      <template v-else>
        <span class="muted danger">确认停用选中的 {{ activeSelectedIds.length }} 条跟踪？</span>
        <button class="ghost sm danger" @click="doBatchRemove">是</button>
        <button class="ghost sm" @click="confirmBatch = false">否</button>
      </template>
    </div>

    <div v-if="err.trim()" class="err">{{ err }}</div>

    <div v-if="loading" class="muted" style="padding: 20px">加载中…</div>

    <div v-else-if="!pool.length || !filteredPool.length" class="muted" style="padding: 20px">
      {{ q.trim() ? `没有匹配「${q.trim()}」的跟踪标的` : '暂无跟踪数据。点击「刷新」更新跟踪池。' }}
    </div>

    <div v-else class="track-table-wrap">
      <table class="track-table">
        <thead>
          <tr>
            <th style="width: 28px">
              <input
                type="checkbox"
                :checked="allSelected"
                :indeterminate="someSelected"
                @change="toggleAll"
                title="全选"
              />
            </th>
            <th>状态</th>
            <th>名称</th>
            <th class="sortable" @click="toggleSort('zt_date')">涨停日{{ sortIndicator('zt_date') }}</th>
            <th class="sortable" @click="toggleSort('days_since_zt')">天数{{ sortIndicator('days_since_zt') }}</th>
            <th class="sortable" @click="toggleSort('pull_pct')">回调%{{ sortIndicator('pull_pct') }}</th>
            <th class="sortable" @click="toggleSort('vol_ratio')">量比{{ sortIndicator('vol_ratio') }}</th>
            <th>支撑位</th>
            <th>入场信号</th>
            <th>评分</th>
            <th>建议价</th>
            <th>止损</th>
            <th>仓位</th>
            <th>盈亏</th>
            <th>操作</th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in filteredPool" :key="r.id" :class="{ 'row-ready': r.status === 'ready', 'row-entered': r.status === 'entered' }">
            <td>
              <input
                type="checkbox"
                :checked="selectedIds.includes(r.id)"
                @change="toggleSelect(r.id)"
              />
            </td>
            <td>
              <span class="status-dot" :style="{ background: statusColor(r.status) }" />
              {{ statusLabel(r.status) }}
            </td>
            <td class="name-cell">
              <span class="code link" style="cursor: pointer" @click.stop="showKline(r)">{{ r.code }}</span>
              <span class="link" style="cursor: pointer" @click.stop="emChart = { code: r.code, name: r.name }">{{ r.name }}</span>
            </td>
            <td>{{ fmtDate(r.zt_date) }}</td>
            <td>{{ r.days_since_zt }}天</td>
            <td :class="{ down: (r.pull_pct ?? 0) < 0 }">{{ fmtPct(r.pull_pct) }}</td>
            <td>{{ r.vol_ratio != null ? r.vol_ratio.toFixed(2) : '—' }}</td>
            <td>{{ supportLabel(r.support_level) }}</td>
            <td class="signal-cell">{{ r.entry_signal || '—' }}</td>
            <td>
              <span v-if="r.entry_score != null" class="score" :class="{ high: r.entry_score >= 70 }">
                {{ r.entry_score }}
              </span>
              <span v-else>—</span>
            </td>
            <td :title="r.entry_raw != null ? `真实入场价；复权口径参考：${fmtPrice(r.entry_price)}` : ''">{{ fmtPrice(r.entry_raw ?? r.entry_price) }}</td>
            <td class="stop-cell" :title="r.entry_stop_raw != null ? `真实止损价；复权口径参考：${fmtPrice(r.entry_stop)}` : ''">{{ fmtPrice(r.entry_stop_raw ?? r.entry_stop) }}</td>
            <td class="kelly-cell" :title="kellyTooltip(r.kelly)">{{ fmtKelly(r.kelly) }}</td>
            <td class="pnl-cell" :class="{ profit: (r as any).pnl_pct > 0, loss: (r as any).pnl_pct < 0 }">
              <template v-if="(r as any).pnl_pct != null">
                {{ (r as any).pnl_pct > 0 ? '+' : '' }}{{ ((r as any).pnl_pct as number).toFixed(2) }}%
              </template>
              <template v-else-if="r.status === 'exited'">
                {{ exitReasonLabel(r.exit_reason) }}
              </template>
              <template v-else>—</template>
            </td>
            <td class="action-cell">
              <button v-if="r.status === 'ready'" class="ghost sm confirm" @click="confirmEntry(r.id)">入场</button>
              <button v-if="r.status === 'entered'" class="ghost sm exit-btn" @click="manualExit(r.id)">退出</button>
              <button class="ghost sm" @click="showDetail(r.id)">详情</button>
              <button class="ghost sm" @click="showKline(r)">K线</button>
              <button
                v-if="r.status !== 'exited' && r.status !== 'expired'"
                class="ghost sm danger"
                @click="removeItem(r.id)"
              >
                停用
              </button>
              <button
                class="ghost sm"
                :class="{ on: wl.isAdded(r.code) }"
                :disabled="wl.isPending(r.code)"
                :title="wl.isAdded(r.code) ? '再点一次移出自选' : '加入自选观察'"
                @click.stop="wl.toggle(r.code, r.name)"
              >{{ wl.labelFor(r.code) }}</button>
            </td>
          </tr>
        </tbody>
      </table>
    </div>

    <div v-if="detailId && detailTrack" class="detail-overlay" @click.self="closeDetail">
      <div class="detail-panel">
        <div class="detail-head">
          <h3>{{ detailTrack.code }} {{ detailTrack.name }}</h3>
          <button class="ghost sm" @click="closeDetail">✕</button>
        </div>
        <div class="detail-info">
          <div class="info-row">
            <span class="label">涨停日</span><span>{{ fmtDate(detailTrack.zt_date) }}</span>
            <span class="label">涨停价</span><span>{{ fmtPrice(detailTrack.zt_close) }}</span>
            <span class="label">连板</span><span>{{ detailTrack.zt_consecutive || 1 }}</span>
          </div>
          <div class="info-row">
            <span class="label">支撑-收盘</span><span>{{ fmtPrice(detailTrack.support_close) }}</span>
            <span class="label">支撑-半分</span><span>{{ fmtPrice(detailTrack.support_half) }}</span>
            <span class="label">支撑-开盘</span><span>{{ fmtPrice(detailTrack.support_open) }}</span>
            <span class="label">支撑-最低</span><span>{{ fmtPrice(detailTrack.support_low) }}</span>
          </div>
          <div v-if="detailTrack.entry_signal" class="info-row highlight">
            <span class="label">信号</span><span class="signal-cell">{{ detailTrack.entry_signal }}</span>
            <span class="label">评分</span><span class="score high">{{ detailTrack.entry_score }}</span>
            <span class="label">入场价</span><span :title="detailTrack.entry_raw != null ? `复权口径参考：${fmtPrice(detailTrack.entry_price)}` : ''">{{ fmtPrice(detailTrack.entry_raw ?? detailTrack.entry_price) }}</span>
            <span class="label">止损</span><span class="stop-cell" :title="detailTrack.entry_stop_raw != null ? `复权口径参考：${fmtPrice(detailTrack.entry_stop)}` : ''">{{ fmtPrice(detailTrack.entry_stop_raw ?? detailTrack.entry_stop) }}</span>
          </div>
        </div>
        <div v-if="detailDaily.length" class="detail-daily">
          <table class="daily-table">
            <thead>
              <tr>
                <th>日序</th>
                <th>日期</th>
                <th>收盘</th>
                <th>回调%</th>
                <th>量比</th>
                <th>支撑</th>
                <th>下影</th>
                <th>企稳</th>
                <th>MA5上</th>
                <th>斐波</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="d in detailDaily" :key="d.date" :class="{ 'fib-row': d.is_fib_window }">
                <td>{{ d.day_index }}</td>
                <td>{{ fmtDate(d.date) }}</td>
                <td>{{ fmtPrice(d.close) }}</td>
                <td :class="{ down: d.pull_pct < 0 }">{{ fmtPct(d.pull_pct) }}</td>
                <td>{{ d.vol_ratio.toFixed(2) }}</td>
                <td>{{ supportLabel(d.above_support) }}</td>
                <td>{{ (d.lower_shadow * 100).toFixed(0) }}%</td>
                <td>{{ d.is_staple ? '✓' : '' }}</td>
                <td>{{ d.above_ma5 ? '✓' : '' }}</td>
                <td>{{ d.is_fib_window ? '✓' : '' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </div>

    <KlineModal
      v-if="klineCode"
      :code="klineCode"
      :name="klineName"
      :start="klineStart"
      :end="klineEnd"
      @close="closeKline"
    />
    <EmChartModal v-if="emChart" :code="emChart.code" :name="emChart.name" @close="emChart = null" />
  </div>
</template>

<style scoped>
.track-page {
  padding: 16px;
}
.page-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}
.page-head h2 {
  margin: 0;
  font-size: 18px;
}
.summary-bar, .backtest-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  padding: 8px 12px;
  background: var(--panel, #161b22);
  border: 1px solid var(--line, #30363d);
  border-radius: 6px;
  margin-bottom: 8px;
  font-size: 13px;
}
.backtest-bar {
  margin-bottom: 12px;
}
.stat {
  white-space: nowrap;
}
.muted {
  color: var(--muted, #8b949e);
}
.filters {
  display: flex;
  gap: 8px;
  align-items: center;
  margin-bottom: 12px;
}
.filters select {
  padding: 4px 8px;
  background: var(--panel, #161b22);
  color: var(--fg, #c9d1d9);
  border: 1px solid var(--line, #30363d);
  border-radius: 4px;
  font-size: 13px;
}
.batch-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding: 6px 10px;
  margin-bottom: 12px;
  background: rgba(239, 83, 80, 0.06);
  border: 1px solid var(--line, #30363d);
  border-left: 3px solid var(--up, #ef5350);
  border-radius: 4px;
  font-size: 13px;
}
.batch-bar .danger {
  color: var(--down, #ef5350);
}
.err {
  color: var(--down, #ef5350);
  font-size: 13px;
  margin-bottom: 8px;
}
.track-table-wrap {
  overflow-x: auto;
}
.track-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 13px;
}
.track-table th {
  text-align: left;
  padding: 6px 8px;
  border-bottom: 1px solid var(--line, #30363d);
  color: var(--muted, #8b949e);
  font-weight: 500;
  white-space: nowrap;
}
.sortable {
  cursor: pointer;
  user-select: none;
}
.sortable:hover {
  color: var(--fg, #c9d1d9);
}
.track-table td {
  padding: 6px 8px;
  border-bottom: 1px solid var(--line, #30363d);
  white-space: nowrap;
}
.row-ready {
  background: rgba(239, 83, 80, 0.06);
}
.row-entered {
  background: rgba(38, 166, 154, 0.06);
}
.status-dot {
  display: inline-block;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  margin-right: 4px;
  vertical-align: middle;
}
.name-cell .code {
  color: var(--muted, #8b949e);
  font-size: 11px;
  margin-right: 4px;
}
.link:hover {
  color: var(--up, #ef5350);
  text-decoration: underline;
}
.signal-cell {
  color: var(--up, #ef5350);
}
.score {
  font-weight: 600;
}
.score.high {
  color: var(--up, #ef5350);
}
.stop-cell {
  color: var(--down, #26a69a);
}
.kelly-cell {
  color: #e0af68;
  font-weight: 600;
  cursor: help;
}
.pnl-cell {
  font-weight: 600;
}
.pnl-cell.profit {
  color: var(--up, #ef5350);
}
.pnl-cell.loss {
  color: var(--down, #26a69a);
}
.action-cell {
  display: flex;
  gap: 4px;
}
.sm {
  padding: 2px 6px;
  font-size: 12px;
}
/* 已在自选：按钮保持可点（再点即移除），只换配色提示当前状态 */
.ghost.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.danger {
  color: var(--down, #ef5350);
}
.confirm {
  color: var(--up, #ef5350);
  font-weight: 600;
}
.exit-btn {
  color: #ffab00;
  font-weight: 600;
}
.down {
  color: var(--down, #26a69a);
}

.detail-overlay {
  position: fixed;
  top: 0; left: 0; right: 0; bottom: 0;
  background: rgba(0,0,0,0.5);
  z-index: 100;
  display: flex;
  justify-content: center;
  align-items: flex-start;
  padding-top: 60px;
}
.detail-panel {
  background: var(--panel, #161b22);
  border: 1px solid var(--line, #30363d);
  border-radius: 8px;
  width: 90%;
  max-width: 900px;
  max-height: 80vh;
  overflow-y: auto;
  padding: 16px;
}
.detail-head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 12px;
}
.detail-head h3 {
  margin: 0;
  font-size: 16px;
}
.detail-info {
  margin-bottom: 12px;
}
.info-row {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
  margin-bottom: 6px;
  font-size: 13px;
}
.info-row .label {
  color: var(--muted, #8b949e);
  min-width: 60px;
}
.info-row.highlight {
  padding: 6px 8px;
  background: rgba(239, 83, 80, 0.08);
  border-radius: 4px;
}
.detail-daily {
  overflow-x: auto;
}
.daily-table {
  width: 100%;
  border-collapse: collapse;
  font-size: 12px;
}
.daily-table th {
  text-align: left;
  padding: 4px 6px;
  border-bottom: 1px solid var(--line, #30363d);
  color: var(--muted, #8b949e);
  font-weight: 500;
  white-space: nowrap;
}
.daily-table td {
  padding: 4px 6px;
  border-bottom: 1px solid var(--line, #30363d);
  white-space: nowrap;
}
.fib-row {
  background: rgba(224, 175, 104, 0.08);
}
</style>