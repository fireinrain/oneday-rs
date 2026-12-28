<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { api, type WencaiColumn, type WencaiFavorite, type WencaiQueryResult, type WencaiQueryType } from '../api'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from '../components/KlineModal.vue'
import { openEmKline } from '../klineSwitch'
import WencaiFavorites from '../components/WencaiFavorites.vue'
import WencaiSubscriptions from '../components/WencaiSubscriptions.vue'
import { extractWencaiTopN, findWencaiRangeIssues, fixWencaiRangeIssues, WENCAI_MAX_PER_PAGE, wencaiRangeIssueMessage } from '../utils/wencaiQuestion'

const MAX_Q = 200
const HISTORY_KEY = 'wencai-history-v1'
const HISTORY_MAX = 8
const PAGE_SIZES = [20, 50, 100]

const TYPE_OPTIONS: { value: WencaiQueryType; label: string; hint: string }[] = [
  { value: 'stock', label: 'A股', hint: '沪深京上市公司' },
  { value: 'zhishu', label: '指数', hint: '大盘/行业指数' },
  { value: 'fund', label: '基金', hint: '场内/场外基金' },
]
const TYPE_LABEL: Record<string, string> = { stock: 'A股', zhishu: '指数', fund: '基金' }

const SUGGESTIONS: { label: string; question: string; type: WencaiQueryType }[] = [
  { label: '今日涨停', question: '今日涨停，非ST，封单额大于1亿', type: 'stock' },
  { label: '主力净流入 Top20', question: '主力资金净流入前20名，非ST', type: 'stock' },
  { label: '连续3日放量上涨', question: '连续3日放量上涨，换手率大于3%，非ST', type: 'stock' },
  { label: '站上20日均线', question: '股价站上20日均线，成交额大于5亿，非ST', type: 'stock' },
  { label: '低估值高ROE', question: '市盈率小于20，净资产收益率大于15%，非ST', type: 'stock' },
  { label: '5日强势股', question: '近5日涨幅大于20%，换手率大于5%，非ST', type: 'stock' },
  { label: '破净股', question: '市净率小于1，非ST', type: 'stock' },
  { label: '沪深300成分股', question: '沪深300成分股中涨幅大于3%', type: 'stock' },
  { label: '今日上涨的指数', question: '今日上涨的指数', type: 'zhishu' },
]

// 问财返回的内部字段，不作为业务列展示
const INTERNAL_KEYS = new Set(['code', 'market_code'])

const question = ref('')
const queryType = ref<WencaiQueryType>('stock')
const perPage = ref(20)
const loading = ref(false)
const err = ref('')
const result = ref<WencaiQueryResult | null>(null)
const active = ref<{ question: string; queryType: WencaiQueryType; topN: number | null } | null>(null)
const page = ref(1)
const sortKey = ref('')
const sortOrder = ref<'asc' | 'desc'>('desc')
const history = ref<{ q: string; t: WencaiQueryType }[]>([])
const modal = ref<{ code: string; name: string } | null>(null)
const inputEl = ref<HTMLInputElement | null>(null)
const focused = ref(false)

// 子页签：问财选股 / 我的收藏 / 策略订阅
type SubTab = 'pick' | 'favorites' | 'subscriptions'
const SUB_TABS: { key: SubTab; label: string }[] = [
  { key: 'pick', label: '问财选股' },
  { key: 'favorites', label: '我的收藏' },
  { key: 'subscriptions', label: '策略订阅' },
]
const subTab = ref<SubTab>('pick')
const favorites = ref<WencaiFavorite[]>([])
const favLoading = ref(false)
const favErr = ref('')
const subCount = ref(0)
const focusSub = ref<{ id: number; warning?: string } | null>(null)
const actionNote = ref('')
const actionNoteErr = ref(false)
// 识别到「前 N 个」后缀时的自动转换说明
const topNNote = ref('')
const favBusy = ref(false)
const subBusy = ref(false)

const wl = useWatchlistToggle()
const wlNote = wl.note
const wlNoteErr = wl.noteIsError

let seq = 0
let controller: AbortController | null = null

onMounted(() => {
  try {
    const raw = localStorage.getItem(HISTORY_KEY)
    if (raw) {
      const arr = JSON.parse(raw)
      if (Array.isArray(arr)) {
        history.value = arr
          .filter((it) => it && typeof it.q === 'string' && it.q && (it.t === 'stock' || it.t === 'zhishu' || it.t === 'fund'))
          .slice(0, HISTORY_MAX)
      }
    }
  } catch {
    history.value = []
  }
  void reloadFavorites(true)
  void reloadSubCount()
})

onUnmounted(() => {
  if (controller) controller.abort()
})

function normalizeQuestion(raw: string): string {
  return raw.replace(/\s+/g, ' ').trim()
}

// 前端直接提示问句格式问题：区间比较的第二个数值缺少单位时，上游会解析为空结果。
const questionIssues = computed(() => findWencaiRangeIssues(question.value))

function applyQuestionFix() {
  question.value = fixWencaiRangeIssues(question.value)
  err.value = ''
  inputEl.value?.focus()
}

// 每页条数选项：始终包含「前 N 个」解析出的自定义值（如 30）
const pageSizeOptions = computed(() => {
  const opts = new Set(PAGE_SIZES)
  if (perPage.value > 0) opts.add(perPage.value)
  return [...opts].sort((a, b) => a - b)
})

function topNMessage(parsed: ReturnType<typeof extractWencaiTopN>): string {
  if (parsed.topN == null) return ''
  if (parsed.requested != null && parsed.requested > parsed.topN) {
    return `已识别「${parsed.rawSuffix}」：单页最多 ${WENCAI_MAX_PER_PAGE} 条，已按「前 ${parsed.topN} 个」展示`
  }
  return `已识别「${parsed.rawSuffix}」：查询时按每页 ${parsed.topN} 条发送，并只展示前 ${parsed.topN} 条`
}

// 只在请求/保存时去掉「前 N 个」后缀，输入框保留用户原文
function stripTopNQuestion(raw: string): string {
  return extractWencaiTopN(raw).question
}

function rememberHistory(q: string, t: WencaiQueryType) {
  const next = [{ q, t }, ...history.value.filter((h) => !(h.q === q && h.t === t))].slice(0, HISTORY_MAX)
  history.value = next
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(next))
  } catch {
    // 隐私模式 / 存储已满：历史仅本次会话有效，不影响查询
  }
}

function clearHistory() {
  history.value = []
  try {
    localStorage.removeItem(HISTORY_KEY)
  } catch {
    // 同上：忽略存储不可用
  }
}

function pickSuggestion(s: { question: string; type: WencaiQueryType }) {
  question.value = s.question
  queryType.value = s.type
  void runSearch()
}

function pickHistory(h: { q: string; t: WencaiQueryType }) {
  question.value = h.q
  queryType.value = h.t
  void runSearch()
}

async function runSearch(questionOverride?: string) {
  actionNote.value = ''
  topNNote.value = ''
  const raw = normalizeQuestion(questionOverride ?? question.value)
  if (!raw) {
    err.value = '先输入一个选股问句，例如「今日涨停，封单额大于1亿」'
    inputEl.value?.focus()
    return
  }
  // 识别末尾「前 N 个」：去掉后缀，并把每页条数设为 N（单页上限 100）
  const parsed = extractWencaiTopN(raw)
  const q = parsed.question
  if (q.length > MAX_Q) {
    err.value = `问句过长，请控制在 ${MAX_Q} 字以内（当前 ${q.length} 字）`
    return
  }
  if (parsed.topN != null) {
    perPage.value = parsed.topN
    topNNote.value = topNMessage(parsed)
  }
  // 输入框保留用户原文（含「，前50个」），仅请求时使用去掉后缀的问句和 per_page
  question.value = raw
  if (findWencaiRangeIssues(q).length) {
    err.value = ''
    inputEl.value?.focus()
    return
  }
  active.value = { question: q, queryType: queryType.value, topN: parsed.topN }
  sortKey.value = ''
  sortOrder.value = 'desc'
  rememberHistory(raw, queryType.value)
  wl.clearNote()
  await fetchResult(1, false, true)
}

async function fetchResult(targetPage: number, refresh = false, freshSearch = false) {
  const a = active.value
  if (!a) return
  if (controller) controller.abort()
  const mySeq = ++seq
  const ac = new AbortController()
  controller = ac
  loading.value = true
  err.value = ''
  if (freshSearch) result.value = null
  try {
    const resp = await api.wencaiQuery(
      {
        question: a.question,
        query_type: a.queryType,
        page: targetPage,
        per_page: perPage.value,
        refresh: refresh || undefined,
      },
      ac.signal,
    )
    if (mySeq !== seq) return
    if (a.topN != null && resp.rows.length > a.topN) {
      resp.rows = resp.rows.slice(0, a.topN)
    }
    // 总数在两次查询间缩水导致页码越界：回落到最后一页
    if (resp.rows.length === 0 && targetPage > 1 && resp.page_count > 0 && targetPage > resp.page_count) {
      await fetchResult(resp.page_count, false, false)
      return
    }
    result.value = resp
    page.value = resp.page
  } catch (e: any) {
    if (ac.signal.aborted || mySeq !== seq) return
    const name = e?.name
    if (name === 'CanceledError' || name === 'AbortError') return
    err.value = e?.message || '问财查询失败，请稍后重试'
  } finally {
    if (mySeq === seq) {
      loading.value = false
      controller = null
    }
  }
}

function onPerPageChange() {
  topNNote.value = ''
  // 用户手动改每页条数时，不再受「前 N 个」上限约束
  if (active.value) active.value.topN = null
  if (active.value) void fetchResult(1, false, false)
}

const shownTotal = computed(() => {
  const r = result.value
  if (!r) return 0
  const cap = active.value?.topN
  return cap != null ? Math.min(r.row_count, cap) : r.row_count
})

const topNTruncated = computed(() => {
  const r = result.value
  const cap = active.value?.topN
  return cap != null && r != null && r.row_count > cap
})

const displayPageCount = computed(() => {
  const r = result.value
  if (!r) return 1
  const cap = active.value?.topN
  const total = cap != null ? Math.min(r.row_count, cap) : r.row_count
  if (total <= 0) return 1
  return Math.max(1, Math.ceil(total / Math.max(r.per_page, 1)))
})

// ---- 列与取值 ----
const columns = computed<WencaiColumn[]>(() => {
  const cols = result.value?.columns || []
  if (cols.length) return cols
  const keys = new Set<string>()
  for (const r of result.value?.rows || []) Object.keys(r).forEach((k) => keys.add(k))
  return [...keys].map((key) => ({ key }))
})

const codeKey = computed(() => {
  const keys = columns.value.map((c) => c.key)
  for (const p of ['股票代码', '指数代码', '基金代码', '代码', 'code']) {
    if (keys.includes(p)) return p
  }
  return keys.find((k) => /代码$/.test(k)) || ''
})

const nameKey = computed(() => {
  const keys = columns.value.map((c) => c.key)
  for (const p of ['股票简称', '指数简称', '基金简称', '名称', '简称']) {
    if (keys.includes(p)) return p
  }
  return keys.find((k) => /简称$/.test(k)) || ''
})

const showStockCol = computed(() => !!codeKey.value || !!nameKey.value)

const dataColumns = computed(() => {
  const hidden = new Set<string>(INTERNAL_KEYS)
  if (codeKey.value) hidden.add(codeKey.value)
  if (nameKey.value) hidden.add(nameKey.value)
  return columns.value.filter((c) => !hidden.has(c.key))
})

const numericKeys = computed(() => {
  const set = new Set<string>()
  const rows = result.value?.rows || []
  for (const col of dataColumns.value) {
    if (col.type && /^(DOUBLE|LONG|INT|FLOAT|NUMBER)$/i.test(col.type)) {
      set.add(col.key)
      continue
    }
    for (let i = 0; i < Math.min(rows.length, 5); i++) {
      const v = rows[i][col.key]
      if (typeof v === 'number') {
        set.add(col.key)
        break
      }
      if (v != null && v !== '') break
    }
  }
  return set
})

function colDisplay(col: WencaiColumn): { name: string; date: string } {
  const raw = col.title || col.key
  const m = raw.match(/^(.*)\[(\d{8})\]$/)
  if (!m) return { name: raw, date: '' }
  return { name: m[1], date: `${m[2].slice(4, 6)}-${m[2].slice(6, 8)}` }
}

function colTitleByKey(key: string): string {
  const c = columns.value.find((x) => x.key === key)
  return c ? c.title || c.key : key
}

function rawCode(row: Record<string, unknown>): string {
  const v = codeKey.value ? row[codeKey.value] : row['code']
  return v == null ? '' : String(v)
}

function stockCode(row: Record<string, unknown>): string {
  const m = rawCode(row).match(/\d{6}/)
  return m ? m[0] : ''
}

function stockName(row: Record<string, unknown>): string {
  if (!nameKey.value) return ''
  const v = row[nameKey.value]
  return v == null ? '' : String(v)
}

/** 只有 A 股结果里 6 位代码的标的才支持看 K 线和加自选（指数/基金不适用）。 */
function isStockRow(row: Record<string, unknown>): boolean {
  return result.value?.query_type === 'stock' && /^\d{6}$/.test(stockCode(row))
}

// 点击股票代码：打开自绘日K
function openKline(row: Record<string, unknown>) {
  if (!isStockRow(row)) return
  const code = stockCode(row)
  modal.value = { code, name: stockName(row) || code }
}

// 点击股票名称：打开东方财富 iframe 日K
function openEastmoneyKline(row: Record<string, unknown>) {
  if (!isStockRow(row)) return
  const code = stockCode(row)
  openEmKline({ code, name: stockName(row) || code, kind: 'stock' })
}

// ---- 格式化 ----
function round2(v: number): string {
  return (Math.round(v * 100) / 100).toFixed(2).replace(/\.?0+$/, '')
}

function fmtNumber(v: number, unit?: string): string {
  if (!Number.isFinite(v)) return '—'
  if (unit === '%') return `${round2(v)}%`
  if (unit === '元' || unit === '股') {
    const a = Math.abs(v)
    if (a >= 1e12) return `${round2(v / 1e12)}万亿`
    if (a >= 1e8) return `${round2(v / 1e8)}亿`
    if (a >= 1e4) return `${round2(v / 1e4)}万`
    return unit === '元' ? round2(v) : String(Math.round(v))
  }
  if (unit === '天' || unit === '次' || unit === '个') return String(Math.round(v))
  if (!unit) return Number.isInteger(v) ? String(v) : round2(v)
  return round2(v)
}

const NUMERIC_TYPES = new Set(['DOUBLE', 'FLOAT', 'NUMBER', 'DECIMAL', 'INT', 'INTEGER', 'LONG'])
const NUMERIC_RE = /^-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?$/

interface DetailField {
  label: string
  value: string
}

const DETAIL_LABELS: Record<string, string> = { q: '问句', domain: '领域', timelist: '区间' }

function fmtDate8(s: string): string {
  return s.length === 8 ? `${s.slice(0, 4)}-${s.slice(4, 6)}-${s.slice(6, 8)}` : s
}

/** 解析问财「明细数据」这类 { url_params: "q=...&domain=...&timelist=..." } 结构，便于展示与跳转。 */
function parseDetail(v: unknown): { fields: DetailField[]; href: string } | null {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return null
  const raw = (v as Record<string, unknown>).url_params
  if (typeof raw !== 'string' || !raw.trim()) return null
  const usp = new URLSearchParams(raw)
  const entries = Array.from(usp.entries())
  if (!entries.length) return null
  const q = usp.get('q') || ''
  const timelist = usp.get('timelist') || ''
  const fields: DetailField[] = entries.map(([k, val]) => {
    let out = val
    if (k === 'domain') out = val.replace(/^abs_/, '')
    else if (k === 'timelist') {
      const m = val.match(/^(\d{8})-(\d{8})$/)
      if (m) out = `${fmtDate8(m[1])} ~ ${fmtDate8(m[2])}`
    } else if (k === 'q') out = val.replace(/^([^,]+),/, '$1 · ')
    return { label: DETAIL_LABELS[k] || k, value: out }
  })
  const params = new URLSearchParams()
  params.set('w', q || raw)
  params.set('querytype', 'stock')
  if (timelist) params.set('timelist', timelist)
  return { fields, href: `https://www.iwencai.com/screener/result?${params.toString()}` }
}

function detailFields(v: unknown): DetailField[] {
  return parseDetail(v)?.fields || []
}

function detailHref(v: unknown): string {
  return parseDetail(v)?.href || ''
}

function fmtCell(v: unknown, col: WencaiColumn): string {
  if (v == null || v === '') return '—'
  if (typeof v === 'number') return fmtNumber(v, col.unit)
  if (typeof v === 'boolean') return v ? '是' : '否'
  if (typeof v === 'string') {
    const s = v.trim()
    if (s === '') return '—'
    // 问财不少数值字段（涨跌幅、金额等）以字符串形式返回，按列元数据格式化，
    // 避免出现 10.023724792408073 这种原始浮点串。
    if ((col.unit || NUMERIC_TYPES.has((col.type || '').toUpperCase())) && NUMERIC_RE.test(s)) {
      return fmtNumber(Number(s), col.unit)
    }
    return s
  }
  if (Array.isArray(v)) return v.map((x) => (typeof x === 'object' ? JSON.stringify(x) : String(x))).join(' / ')
  return JSON.stringify(v)
}

function cellTitle(v: unknown, col: WencaiColumn): string | undefined {
  const s = fmtCell(v, col)
  if (s.length <= 28) return undefined
  return s.length > 300 ? `${s.slice(0, 300)}…` : s
}

function cellClass(v: unknown, col: WencaiColumn): string {
  const name = col.title || col.key
  const pctLike = col.unit === '%' || /(涨跌幅|涨跌|涨幅|收益率)/.test(name)
  if (!pctLike) return ''
  const n = toNum(v)
  if (n == null || n === 0) return ''
  return n > 0 ? 'up' : 'down'
}

function fmtTime(s: string): string {
  const d = new Date(s)
  if (Number.isNaN(d.getTime())) return s
  const now = new Date()
  const sameDay = d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate()
  const hm = d.toLocaleTimeString('zh-CN', { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' })
  return sameDay ? hm : `${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')} ${hm}`
}

// ---- 当前页排序（纯前端，不额外触发上游查询）----
function toNum(v: unknown): number | null {
  if (typeof v === 'number' && Number.isFinite(v)) return v
  if (typeof v === 'string') {
    const m = v.replace(/,/g, '').trim().match(/^(-?\d+(?:\.\d+)?)\s*(万亿|亿|万|%)?$/)
    if (!m) return null
    const n = parseFloat(m[1])
    const unit = m[2]
    const mult = unit === '万亿' ? 1e12 : unit === '亿' ? 1e8 : unit === '万' ? 1e4 : 1
    return n * mult
  }
  return null
}

function compareCells(a: unknown, b: unknown): number {
  if (a == null || a === '') return b == null || b === '' ? 0 : 1
  if (b == null || b === '') return -1
  const na = toNum(a)
  const nb = toNum(b)
  if (na != null && nb != null) return na - nb
  return String(a).localeCompare(String(b), 'zh-Hans-CN', { numeric: true })
}

function toggleSort(col: WencaiColumn) {
  if (sortKey.value === col.key) {
    sortOrder.value = sortOrder.value === 'desc' ? 'asc' : 'desc'
  } else {
    sortKey.value = col.key
    sortOrder.value = 'desc'
  }
}

const sortedRows = computed(() => {
  const rows = result.value?.rows || []
  const key = sortKey.value
  if (!key) return rows
  const dir = sortOrder.value === 'asc' ? 1 : -1
  return rows
    .map((r, i) => ({ r, i }))
    .sort((x, y) => {
      const cmp = compareCells(x.r[key], y.r[key])
      return cmp !== 0 ? cmp * dir : x.i - y.i
    })
    .map((x) => x.r)
})

const errHint = computed(() => {
  const m = err.value
  if (!m) return ''
  if (/WENCAI_COOKIE|访问限制|登录|拒绝/.test(m)) {
    return '问财是网页端接口，长时间或高频查询会要求登录态。请在服务端设置环境变量 WENCAI_COOKIE（从浏览器复制的同花顺 Cookie）或 WENCAI_PROXY_URL 后重启服务；配置后仍受限时请稍等片刻再试。'
  }
  if (/频繁|429/.test(m)) {
    return '已自动限制请求频率；稍等几秒再试即可，不需要反复点击。'
  }
  return ''
})

// ---- 我的收藏 / 策略订阅 ----
const currentQuestionNorm = computed(() => normalizeQuestion(question.value))
const currentActionQuestion = computed(() => stripTopNQuestion(currentQuestionNorm.value))
const currentFav = computed<WencaiFavorite | null>(
  () => favorites.value.find((f) => f.question === currentActionQuestion.value && f.query_type === queryType.value) || null,
)

function setAction(msg: string, isErr = false) {
  actionNote.value = msg
  actionNoteErr.value = isErr
}

async function reloadFavorites(silent = false) {
  if (!silent || !favorites.value.length) favLoading.value = true
  favErr.value = ''
  try {
    favorites.value = await api.wencaiFavorites()
  } catch (e: any) {
    favErr.value = e?.message || '加载收藏失败，请稍后重试'
  } finally {
    favLoading.value = false
  }
}

async function reloadSubCount() {
  try {
    const list = await api.wencaiSubscriptions()
    subCount.value = list.length
  } catch {
    // 角标数量非关键，失败静默；进入订阅页时会再加载并给出错误提示
  }
}

function changeSubTab(t: SubTab) {
  if (subTab.value === t) return
  subTab.value = t
  if (t === 'favorites') void reloadFavorites(true)
  if (t === 'subscriptions') void reloadSubCount()
}

async function toggleFavorite() {
  const q = stripTopNQuestion(currentQuestionNorm.value)
  if (!q) {
    setAction('先输入一个问句，再收藏', true)
    return
  }
  if (q.length > MAX_Q) {
    setAction(`问句过长，请控制在 ${MAX_Q} 字以内`, true)
    return
  }
  if (questionIssues.value.length) {
    setAction(`问句格式有问题：${wencaiRangeIssueMessage(questionIssues.value[0])}`, true)
    return
  }
  if (favBusy.value) return
  favBusy.value = true
  try {
    const existing = currentFav.value
    if (existing) {
      await api.wencaiDeleteFavorite(existing.id)
      favorites.value = favorites.value.filter((f) => f.id !== existing.id)
      setAction('已取消收藏', false)
    } else {
      const item = await api.wencaiAddFavorite({ question: q, query_type: queryType.value })
      favorites.value = [item, ...favorites.value.filter((f) => f.id !== item.id)]
      setAction('已收藏，可在「我的收藏」查看', false)
    }
  } catch (e: any) {
    setAction(e?.message || '收藏操作失败，请稍后重试', true)
  } finally {
    favBusy.value = false
  }
}

async function subscribeCurrent() {
  const q = stripTopNQuestion(currentQuestionNorm.value)
  if (!q) {
    setAction('先输入一个问句，再设为策略订阅', true)
    return
  }
  if (queryType.value !== 'stock') {
    setAction('策略订阅目前仅支持 A 股问句（需要股票列表与日线回测）', true)
    return
  }
  if (questionIssues.value.length) {
    setAction(`问句格式有问题：${wencaiRangeIssueMessage(questionIssues.value[0])}`, true)
    return
  }
  if (subBusy.value) return
  subBusy.value = true
  setAction('正在校验问句结果数量…', false)
  try {
    const res = await api.wencaiCreateSubscription({ question: q, query_type: 'stock' })
    subCount.value += 1
    focusSub.value = { id: res.item.id, warning: res.warning }
    subTab.value = 'subscriptions'
    setAction(res.warning || `已创建策略订阅「${res.item.name}」`, !!res.warning)
  } catch (e: any) {
    const m = e?.message || '创建订阅失败，请稍后重试'
    setAction(m, true)
  } finally {
    subBusy.value = false
  }
}

function runFromFavorite(q: string, t: WencaiQueryType) {
  question.value = q
  queryType.value = t
  subTab.value = 'pick'
  void runSearch()
}

function onFavoriteRemoved(id: number) {
  favorites.value = favorites.value.filter((f) => f.id !== id)
}

function onFavoriteSubscribed(payload: { id: number; warning?: string }) {
  subCount.value += 1
  focusSub.value = payload
  subTab.value = 'subscriptions'
}

function onSubscriptionsCount(n: number) {
  subCount.value = n
}
</script>

<template>
  <div class="wencai">
    <!-- 问财子功能导航 -->
    <div class="wc-subnav" role="tablist" aria-label="问财功能">
      <button
        v-for="t in SUB_TABS"
        :key="t.key"
        type="button"
        role="tab"
        :aria-selected="subTab === t.key"
        :class="{ on: subTab === t.key }"
        @click="changeSubTab(t.key)"
      >
        {{ t.label }}
        <span v-if="t.key === 'favorites' && favorites.length" class="wc-subnav-count">{{ favorites.length }}</span>
        <span v-if="t.key === 'subscriptions' && subCount" class="wc-subnav-count">{{ subCount }}</span>
      </button>
    </div>

    <template v-if="subTab === 'pick'">
    <!-- 提问区 -->
    <div class="panel wc-hero mb16">
      <div class="wc-hero-top">
        <div>
          <div class="wc-title">
            <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z" />
              <path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8L19 15z" />
            </svg>
            <span>用一句话选股</span>
          </div>
          <div class="wc-sub">自然语言描述条件，问财解析为结构化结果 · 支持 A股 / 指数 / 基金</div>
        </div>
        <div class="wc-type" role="tablist" aria-label="查询类型">
          <button
            v-for="t in TYPE_OPTIONS"
            :key="t.value"
            type="button"
            :class="{ on: queryType === t.value }"
            :title="t.hint"
            @click="queryType = t.value"
          >{{ t.label }}</button>
        </div>
      </div>

      <div class="wc-search-row">
        <div class="wc-search-box" :class="{ focus: focused }">
          <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" class="wc-search-icon" aria-hidden="true">
            <circle cx="11" cy="11" r="7" />
            <path d="M20 20l-3.5-3.5" />
          </svg>
          <input
            ref="inputEl"
            v-model="question"
            class="wc-input"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="例如：今日涨停，非ST，封单额大于1亿；或：市盈率小于20，净资产收益率大于15%"
            @focus="focused = true"
            @blur="focused = false"
            @input="topNNote = ''"
            @keydown.enter.prevent="runSearch()"
          />
          <button v-if="question" type="button" class="wc-clear" title="清空问句" @click="question = ''; err = ''; inputEl?.focus()">×</button>
          <span class="wc-counter" :class="{ over: question.length > MAX_Q }">{{ question.length }}/{{ MAX_Q }}</span>
        </div>
        <button class="wc-go" :disabled="loading" @click="runSearch()">
          <span v-if="loading" class="spin" />
          <svg v-else viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
            <path d="M5 12h14M13 6l6 6-6 6" />
          </svg>
          {{ loading ? '解析中…' : '问财一下' }}
        </button>
      </div>

      <div v-if="questionIssues.length" class="wc-format-warn" role="alert">
        <div class="wc-format-head">
          <span class="wc-format-title">问句格式提示</span>
          <button type="button" class="ghost sm wc-format-fix" @click="applyQuestionFix">按建议修正</button>
        </div>
        <div v-for="(it, idx) in questionIssues" :key="idx" class="wc-format-item">
          {{ wencaiRangeIssueMessage(it) }}
        </div>
      </div>

      <div v-if="topNNote" class="wc-topn-note" role="status">{{ topNNote }}</div>

      <div class="wc-quick-row">
        <button
          type="button"
          class="ghost sm wc-fav-toggle"
          :class="{ on: !!currentFav }"
          :disabled="favBusy || !question.trim()"
          :title="currentFav ? '再点一次取消收藏' : '收藏当前问句，方便下次一键重跑'"
          @click="toggleFavorite"
        >
          {{ currentFav ? '★ 已收藏' : '☆ 收藏问句' }}
        </button>
        <button
          type="button"
          class="ghost sm"
          :disabled="subBusy || !question.trim() || queryType !== 'stock'"
          :title="queryType !== 'stock' ? '策略订阅仅支持 A 股问句' : '每个交易日 15:40 后自动运行，结果记录到数据库；单次超过 100 只会提示结果集过大'"
          @click="subscribeCurrent"
        >
          <span v-if="subBusy" class="spin" />
          {{ subBusy ? '校验结果集…' : '＋ 设为策略订阅' }}
        </button>
        <span v-if="actionNote" class="wc-action-note" :class="{ err: actionNoteErr }">{{ actionNote }}</span>
      </div>

      <div class="wc-meta-row">
        <div class="wc-chips">
          <span class="wc-chips-label">试试</span>
          <button
            v-for="s in SUGGESTIONS"
            :key="s.label"
            type="button"
            class="wc-chip"
            :title="s.question"
            :disabled="loading"
            @click="pickSuggestion(s)"
          >{{ s.label }}</button>
        </div>
        <label class="wc-perpage">
          <span>每页</span>
          <select v-model.number="perPage" :disabled="loading" @change="onPerPageChange">
            <option v-for="n in pageSizeOptions" :key="n" :value="n">{{ n }} 条</option>
          </select>
        </label>
      </div>

      <div v-if="history.length" class="wc-history">
        <span class="wc-chips-label">最近</span>
        <button
          v-for="h in history"
          :key="h.t + h.q"
          type="button"
          class="wc-chip wc-chip-history"
          :title="h.q"
          :disabled="loading"
          @click="pickHistory(h)"
        >{{ h.q }}</button>
        <button type="button" class="wc-history-clear" title="清空查询历史" @click="clearHistory">清空</button>
      </div>
    </div>

    <!-- 错误 -->
    <div v-if="err && !(loading && !result)" class="panel wc-error mb16" role="alert">
      <div class="wc-error-head">
        <span class="wc-error-title">查询失败</span>
        <button class="ghost sm" :disabled="loading" @click="active ? fetchResult(page, true) : runSearch()">重试</button>
      </div>
      <div class="wc-error-msg">{{ err }}</div>
      <div v-if="errHint" class="wc-error-tip">{{ errHint }}</div>
    </div>

    <!-- 首次加载 -->
    <div v-if="loading && !result" class="panel wc-loading mb16" aria-live="polite">
      <div class="wc-loading-title"><span class="spin" />正在向问财解析问句…</div>
      <div class="wc-loading-sub">首次查询需要预热会话，通常 1~3 秒；复杂问句可能稍慢</div>
      <div class="wc-skel" style="width: 38%" />
      <div class="wc-skel" style="width: 88%" />
      <div class="wc-skel" style="width: 82%" />
      <div class="wc-skel" style="width: 76%" />
      <div class="wc-skel" style="width: 70%" />
    </div>

    <!-- 结果 -->
    <div v-if="result" class="panel wc-result-panel">
      <div class="wc-result-head">
        <div class="wc-result-title">
          <span class="wc-q" :title="result.question">「{{ result.question }}」</span>
          <span v-if="topNTruncated" class="wc-total">
            <template v-if="active?.topN != null">显示前 <b>{{ active.topN.toLocaleString() }}</b> 条</template>
            <span class="muted">（命中 {{ result.row_count.toLocaleString() }} 条）</span>
          </span>
          <span v-else class="wc-total">共 <b>{{ result.row_count.toLocaleString() }}</b> 条</span>
          <span class="pill">{{ TYPE_LABEL[result.query_type] || result.query_type }}</span>
          <span v-if="result.cached" class="pill accent" title="30 秒内重复查询直接复用结果">缓存命中</span>
          <span class="muted wc-time">{{ loading ? '加载中…' : `数据时间 ${fmtTime(result.fetched_at)}` }}</span>
        </div>
        <div class="wc-result-actions">
          <span v-if="sortKey" class="wc-sort-hint muted">
            本页按「{{ colTitleByKey(sortKey) }}」{{ sortOrder === 'desc' ? '降序' : '升序' }}
            <a @click="sortKey = ''">清除</a>
          </span>
          <button class="ghost sm" :disabled="loading" title="跳过 30 秒缓存，重新向问财查询" @click="fetchResult(page, true)">↻ 强制刷新</button>
        </div>
      </div>

      <div v-if="wlNote" class="wc-note" :class="{ err: wlNoteErr }">{{ wlNote }}</div>

      <div class="wc-limits muted">
        共返回 {{ result.rows.length }} 行（本次抓取 {{ result.pages_fetched || 0 }} 页） · 点击列头对当前页排序 · 点股票名称看东方财富日K，点代码看自绘日K
      </div>

      <div v-if="sortedRows.length" class="table-wrap wc-table-wrap" :class="{ dim: loading }">
        <table class="wc-table" :class="{ 'has-stock': showStockCol }">
          <thead>
            <tr>
              <th class="wc-idx">序号</th>
              <th v-if="showStockCol" class="wc-s1">股票</th>
              <th
                v-for="col in dataColumns"
                :key="col.key"
                class="sortable"
                :class="{ num: numericKeys.has(col.key), sorted: sortKey === col.key }"
                :title="`点击按「${col.title || col.key}」排序当前页`"
                @click="toggleSort(col)"
              >
                <span class="wc-col-name">{{ colDisplay(col).name }}</span>
                <span v-if="colDisplay(col).date" class="wc-col-date">{{ colDisplay(col).date }}</span>
                <span v-if="col.unit" class="wc-unit">{{ col.unit }}</span>
                <span class="wc-arrow">{{ sortKey === col.key ? (sortOrder === 'desc' ? '↓' : '↑') : '↕' }}</span>
              </th>
              <th class="wc-act">自选</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="(row, idx) in sortedRows" :key="idx">
              <td class="wc-idx">{{ (page - 1) * result.per_page + idx + 1 }}</td>
              <td v-if="showStockCol" class="wc-s1 wc-stock-cell">
                <a
                  v-if="isStockRow(row)"
                  class="wc-stock-link"
                  title="查看东方财富日K"
                  @click="openEastmoneyKline(row)"
                >{{ stockName(row) || stockCode(row) }}</a>
                <span v-else>{{ stockName(row) || rawCode(row) || '—' }}</span>
                <a
                  v-if="isStockRow(row)"
                  class="wc-code wc-code-link"
                  title="查看自绘日K"
                  @click="openKline(row)"
                >{{ stockCode(row) }}</a>
                <span v-else-if="stockCode(row)" class="wc-code">{{ rawCode(row) }}</span>
              </td>
              <td
                v-for="col in dataColumns"
                :key="col.key"
                :class="[
                  numericKeys.has(col.key) ? 'num' : '',
                  cellClass(row[col.key], col),
                  detailFields(row[col.key]).length ? 'wc-detail-cell' : '',
                ]"
                :title="detailFields(row[col.key]).length ? undefined : cellTitle(row[col.key], col)"
              >
                <template v-if="detailFields(row[col.key]).length">
                  <div class="wc-detail">
                    <div v-for="f in detailFields(row[col.key])" :key="f.label" class="wc-detail-row">
                      <span class="wc-detail-k">{{ f.label }}</span>
                      <span class="wc-detail-v" :title="f.value">{{ f.value }}</span>
                    </div>
                    <a
                      v-if="detailHref(row[col.key])"
                      class="wc-detail-btn"
                      :href="detailHref(row[col.key])"
                      target="_blank"
                      rel="noopener noreferrer"
                    >查看明细 ↗</a>
                  </div>
                </template>
                <template v-else>{{ fmtCell(row[col.key], col) }}</template>
              </td>
              <td class="wc-act">
                <button
                  v-if="isStockRow(row)"
                  type="button"
                  class="ghost wl-mini"
                  :class="{ on: wl.isAdded(stockCode(row)) }"
                  :disabled="wl.isPending(stockCode(row))"
                  :title="wl.isAdded(stockCode(row)) ? '再点一次移出自选' : '加入自选观察'"
                  @click.stop="wl.toggle(stockCode(row), stockName(row))"
                >{{ wl.labelFor(stockCode(row)) }}</button>
                <span v-else class="muted">—</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <div v-else class="wc-empty">
        <div class="wc-empty-icon">∅</div>
        <div class="wc-empty-title">没有找到符合条件的标的</div>
        <div class="wc-empty-sub">试试放宽条件、去掉过于严格的限定词，或检查问句中的日期与指标名称</div>
      </div>

      <div v-if="shownTotal > 0" class="wc-pager">
        <span class="muted">第 {{ page }} / {{ displayPageCount }} 页 · 每页 {{ result.per_page }} 条</span>
        <div class="wc-pager-btns">
          <button class="ghost sm" :disabled="loading || page <= 1" @click="fetchResult(1)">首页</button>
          <button class="ghost sm" :disabled="loading || page <= 1" @click="fetchResult(page - 1)">上一页</button>
          <button class="ghost sm" :disabled="loading || page >= displayPageCount" @click="fetchResult(page + 1)">下一页</button>
          <button class="ghost sm" :disabled="loading || page >= displayPageCount" @click="fetchResult(displayPageCount)">末页</button>
        </div>
      </div>
    </div>

    <!-- 初始引导（首次进入且没有任何查询） -->
    <div v-if="!result && !loading && !err" class="wc-guide">
      <div class="wc-guide-card">
        <div class="wc-guide-no">1</div>
        <div>
          <div class="wc-guide-title">说出你的条件</div>
          <div class="wc-guide-desc">像平时聊天一样描述，例如「连续3日放量上涨，换手率大于3%」；点上方示例也能直接开始。</div>
        </div>
      </div>
      <div class="wc-guide-card">
        <div class="wc-guide-no">2</div>
        <div>
          <div class="wc-guide-title">动态表格，即点即排</div>
          <div class="wc-guide-desc">列由问财按问句返回，金额自动换算为亿/万、百分比带涨跌色；点击列头即可对当前页排序。</div>
        </div>
      </div>
      <div class="wc-guide-card">
        <div class="wc-guide-no">3</div>
        <div>
          <div class="wc-guide-title">接着做研究</div>
          <div class="wc-guide-desc">点击股票名称查看日 K 线，或一键加入自选观察；结果 30 秒内重复查询直接复用，减少对上游的打扰。</div>
        </div>
      </div>
    </div>

    <KlineModal v-if="modal" :code="modal.code" :name="modal.name" @close="modal = null" />
    </template>

    <WencaiFavorites
      v-else-if="subTab === 'favorites'"
      :items="favorites"
      :loading="favLoading"
      :error="favErr"
      @run="runFromFavorite"
      @removed="onFavoriteRemoved"
      @subscribed="onFavoriteSubscribed"
      @refresh="reloadFavorites()"
    />

    <WencaiSubscriptions
      v-else
      :focus-id="focusSub?.id ?? null"
      :focus-warning="focusSub?.warning || ''"
      @count="onSubscriptionsCount"
      @run-question="runFromFavorite"
      @focus-consumed="focusSub = null"
    />
  </div>
</template>

<style scoped>
.wc-subnav {
  display: flex;
  align-items: center;
  gap: 4px;
  margin-bottom: 14px;
  padding: 4px;
  width: fit-content;
  max-width: 100%;
  overflow-x: auto;
  border: 1px solid var(--border);
  border-radius: 12px;
  background: var(--panel);
}
.wc-subnav button {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 7px 14px;
  border-radius: 9px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--text-dim);
  font-size: 13px;
  font-weight: 600;
  white-space: nowrap;
}
.wc-subnav button:hover {
  color: var(--text);
}
.wc-subnav button.on {
  color: var(--accent);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}
.wc-subnav-count {
  min-width: 17px;
  padding: 0 5px;
  border-radius: 999px;
  font-size: 10.5px;
  line-height: 17px;
  text-align: center;
  background: color-mix(in srgb, var(--accent) 16%, transparent);
  color: var(--accent);
  font-weight: 600;
}
.wc-format-warn {
  margin-top: 10px;
  padding: 10px 12px;
  border-radius: 10px;
  border: 1px solid color-mix(in srgb, #d99a1f 50%, var(--border));
  background: color-mix(in srgb, #d99a1f 8%, transparent);
  color: #e7ba66;
  font-size: 12.5px;
  line-height: 1.6;
}
.wc-format-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 4px;
}
.wc-format-title {
  font-weight: 600;
  color: #e5b45a;
}
.wc-format-fix {
  flex-shrink: 0;
  padding: 3px 9px;
  font-size: 12px;
}
.wc-format-item {
  overflow-wrap: anywhere;
}
.wc-format-item + .wc-format-item {
  margin-top: 3px;
}
.wc-topn-note {
  margin-top: 10px;
  padding: 8px 12px;
  border-radius: 10px;
  border: 1px solid color-mix(in srgb, var(--accent) 35%, var(--border));
  background: color-mix(in srgb, var(--accent) 8%, transparent);
  color: var(--text-dim);
  font-size: 12.5px;
  line-height: 1.6;
  overflow-wrap: anywhere;
}
.wc-quick-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin-top: 10px;
}
.wc-quick-row .sm {
  font-size: 12px;
  padding: 5px 10px;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  white-space: nowrap;
}
.wc-fav-toggle.on {
  color: #e5b45a !important;
  border-color: color-mix(in srgb, #d99a1f 55%, var(--border)) !important;
  background: color-mix(in srgb, #d99a1f 10%, transparent);
}
.wc-action-note {
  font-size: 12px;
  color: var(--text-dim);
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.wc-action-note.err {
  color: var(--down);
}
.wc-hero {
  position: relative;
  overflow: hidden;
  background:
    radial-gradient(1200px 220px at 0% 0%, color-mix(in srgb, var(--accent) 11%, transparent), transparent 70%),
    var(--panel);
}
.wc-hero-top {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}
.wc-title {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 15px;
  font-weight: 700;
  color: var(--text);
}
.wc-title svg {
  color: var(--accent);
}
.wc-sub {
  margin-top: 4px;
  font-size: 12px;
  color: var(--text-dim);
}

.wc-type {
  display: inline-flex;
  gap: 2px;
  padding: 3px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--bg);
}
.wc-type button {
  background: transparent;
  border: 1px solid transparent;
  color: var(--text-dim);
  padding: 4px 12px;
  border-radius: 7px;
  font-size: 12px;
  font-weight: 600;
}
.wc-type button:hover {
  color: var(--text);
  filter: none;
}
.wc-type button.on {
  color: var(--accent);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 12%, transparent);
}

.wc-search-row {
  display: flex;
  gap: 10px;
  margin-top: 14px;
  align-items: stretch;
}
.wc-search-box {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 0 12px;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 12px;
  transition: border-color 0.15s, box-shadow 0.15s;
}
.wc-search-box.focus {
  border-color: var(--accent);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 16%, transparent);
}
.wc-search-icon {
  color: var(--text-dim);
  flex: none;
}
.wc-search-box.focus .wc-search-icon {
  color: var(--accent);
}
.wc-input {
  flex: 1;
  min-width: 0;
  border: none;
  background: transparent;
  padding: 12px 0;
  font-size: 14px;
  color: var(--text);
  border-radius: 0;
}
.wc-input:focus {
  border: none;
  box-shadow: none;
}
.wc-clear {
  flex: none;
  background: transparent;
  border: none;
  color: var(--text-dim);
  font-size: 18px;
  line-height: 1;
  padding: 2px 5px;
  border-radius: 6px;
}
.wc-clear:hover {
  color: var(--text);
  filter: none;
}
.wc-counter {
  flex: none;
  font-size: 11px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
  user-select: none;
}
.wc-counter.over {
  color: var(--up);
  font-weight: 600;
}
.wc-go {
  flex: none;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 0 20px;
  border-radius: 12px;
  font-size: 13.5px;
  white-space: nowrap;
}
.wc-go .spin {
  margin-right: 0;
}

.wc-meta-row {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
  margin-top: 11px;
  flex-wrap: wrap;
}
.wc-chips {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  flex: 1;
  min-width: 0;
}
.wc-chips-label {
  font-size: 11px;
  color: var(--text-dim);
  letter-spacing: 0.5px;
  flex: none;
}
.wc-chip {
  background: transparent;
  border: 1px solid var(--border);
  color: var(--text-dim);
  font-size: 12px;
  font-weight: 500;
  padding: 3px 10px;
  border-radius: 999px;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wc-chip:hover {
  color: var(--accent);
  border-color: var(--accent);
  filter: none;
}
.wc-perpage {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--text-dim);
  flex: none;
}
.wc-perpage select {
  padding: 4px 8px;
  font-size: 12px;
  border-radius: 7px;
}

.wc-history {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  margin-top: 10px;
  padding-top: 10px;
  border-top: 1px dashed var(--border);
}
.wc-chip-history {
  max-width: 240px;
  border-style: dashed;
  color: var(--text-dim);
}
.wc-history-clear {
  background: transparent;
  border: none;
  padding: 2px 6px;
  font-size: 11px;
  color: var(--text-dim);
  font-weight: 500;
}
.wc-history-clear:hover {
  color: var(--up);
  filter: none;
}

.wc-error {
  border-color: color-mix(in srgb, var(--up) 45%, var(--border));
}
.wc-error-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.wc-error-title {
  color: var(--up);
  font-size: 13px;
  font-weight: 700;
}
.wc-error-msg {
  margin-top: 8px;
  font-size: 13px;
  line-height: 1.6;
  word-break: break-word;
}
.wc-error-tip {
  margin-top: 10px;
  padding: 9px 11px;
  font-size: 12px;
  line-height: 1.65;
  color: var(--text-dim);
  border: 1px solid color-mix(in srgb, var(--gold) 35%, var(--border));
  border-radius: 8px;
  background: color-mix(in srgb, var(--gold) 9%, transparent);
}

.wc-loading-title {
  display: flex;
  align-items: center;
  font-size: 13px;
  font-weight: 600;
}
.wc-loading-sub {
  margin: 6px 0 16px;
  font-size: 12px;
  color: var(--text-dim);
}
.wc-skel {
  height: 13px;
  border-radius: 4px;
  margin-bottom: 10px;
  background: linear-gradient(90deg, var(--bg-soft) 0%, var(--panel-2) 40%, var(--bg-soft) 80%);
  background-size: 200% 100%;
  animation: wc-shimmer 1.4s ease-in-out infinite;
}
@keyframes wc-shimmer {
  0% { background-position: 100% 0; }
  100% { background-position: -100% 0; }
}

.wc-result-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.wc-result-title {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  min-width: 0;
}
.wc-q {
  font-size: 13.5px;
  font-weight: 600;
  max-width: 520px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wc-total {
  font-size: 12.5px;
  color: var(--text-dim);
}
.wc-total b {
  color: var(--text);
  font-variant-numeric: tabular-nums;
}
.wc-result-title .pill {
  font-size: 11px;
  padding: 1px 8px;
}
.wc-result-title .pill.accent {
  color: var(--accent);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}
.wc-time {
  font-size: 12px;
}
.wc-result-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}
.wc-sort-hint {
  font-size: 12px;
}
.wc-sort-hint a {
  color: var(--accent);
  cursor: pointer;
  margin-left: 4px;
}
.wc-note {
  margin-top: 10px;
  font-size: 12px;
  color: var(--down);
}
.wc-note.err {
  color: var(--up);
}
.wc-limits {
  margin-top: 8px;
  font-size: 11.5px;
}

.wc-table-wrap {
  margin-top: 10px;
  max-height: 640px;
  transition: opacity 0.15s;
}
.wc-table-wrap.dim {
  opacity: 0.55;
}
.wc-table {
  font-size: 12.5px;
}
.wc-table th {
  padding: 8px 10px;
  border-bottom: 1px solid var(--border);
  background: var(--panel);
  color: var(--text-dim);
  font-weight: 600;
  vertical-align: bottom;
}
.wc-table th.sortable {
  cursor: pointer;
  user-select: none;
}
.wc-table th.sortable:hover {
  color: var(--text);
}
.wc-table th.sorted {
  color: var(--accent);
}
.wc-col-name {
  white-space: nowrap;
}
.wc-col-date {
  margin-left: 4px;
  font-size: 10.5px;
  font-weight: 500;
  color: var(--text-dim);
  opacity: 0.8;
}
.wc-unit {
  margin-left: 3px;
  font-size: 10.5px;
  font-weight: 500;
  color: var(--text-dim);
  opacity: 0.75;
}
.wc-arrow {
  margin-left: 4px;
  font-size: 10px;
  opacity: 0.35;
}
.wc-table th.sorted .wc-arrow {
  opacity: 1;
}
.wc-table td {
  padding: 7px 10px;
  border-bottom: 1px solid var(--border);
  white-space: nowrap;
  max-width: 260px;
  overflow: hidden;
  text-overflow: ellipsis;
  font-variant-numeric: tabular-nums;
}
.wc-table td.num,
.wc-table th.num {
  text-align: right;
}
.wc-table td.wc-detail-cell {
  white-space: normal;
  max-width: 300px;
  min-width: 188px;
  overflow: visible;
  text-overflow: clip;
  line-height: 1.5;
}
.wc-detail-row {
  display: flex;
  gap: 6px;
  align-items: baseline;
}
.wc-detail-k {
  flex: none;
  font-size: 11px;
  color: var(--text-dim);
}
.wc-detail-v {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 250px;
}
.wc-detail-btn {
  display: inline-block;
  margin-top: 5px;
  padding: 2px 9px;
  font-size: 11.5px;
  color: var(--accent);
  border: 1px solid color-mix(in srgb, var(--accent) 40%, var(--border));
  border-radius: 999px;
  text-decoration: none;
  white-space: nowrap;
}
.wc-detail-btn:hover {
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-color: var(--accent);
}
.wc-table tbody tr:hover td {
  background: var(--bg-soft);
}
.wc-table th.wc-s1,
.wc-table td.wc-s1 {
  position: sticky;
  left: 0;
  z-index: 2;
  background: var(--panel);
  min-width: 128px;
}
.wc-table th.wc-idx,
.wc-table td.wc-idx {
  width: 48px;
  min-width: 48px;
  text-align: right;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.wc-table th.wc-act,
.wc-table td.wc-act {
  width: 78px;
  min-width: 78px;
  text-align: center;
}
.wc-table.has-stock td.wc-s1,
.wc-table.has-stock th.wc-s1 {
  min-width: 132px;
  width: 132px;
  max-width: 132px;
}
.wc-table th.wc-s1 {
  z-index: 4;
  top: 0;
}
.wc-stock-cell {
  line-height: 1.35;
}
.wc-stock-link {
  display: block;
  color: var(--accent);
  font-weight: 600;
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wc-stock-link:hover {
  text-decoration: underline;
}
.wc-code {
  display: block;
  font-size: 11px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.wc-code-link {
  cursor: pointer;
  text-decoration: none;
}
.wc-code-link:hover {
  color: var(--accent);
  text-decoration: underline;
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
  color: var(--accent);
  border-color: color-mix(in srgb, var(--accent) 45%, transparent);
  background: color-mix(in srgb, var(--accent) 10%, transparent);
}

.wc-empty {
  padding: 46px 16px;
  text-align: center;
}
.wc-empty-icon {
  width: 44px;
  height: 44px;
  line-height: 42px;
  margin: 0 auto 10px;
  border-radius: 50%;
  border: 1px dashed var(--border);
  color: var(--text-dim);
  font-size: 18px;
}
.wc-empty-title {
  font-size: 13.5px;
  font-weight: 600;
}
.wc-empty-sub {
  margin-top: 6px;
  font-size: 12px;
  color: var(--text-dim);
}

.wc-pager {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  margin-top: 12px;
  font-size: 12px;
}
.wc-pager-btns {
  display: flex;
  gap: 6px;
}
.wc-pager-btns button.sm,
.wc-result-actions button.sm,
.wc-error button.sm {
  padding: 4px 10px;
  font-size: 12px;
}

.wc-guide {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  gap: 12px;
}
.wc-guide-card {
  display: flex;
  gap: 12px;
  padding: 14px;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
}
.wc-guide-no {
  flex: none;
  width: 24px;
  height: 24px;
  line-height: 24px;
  text-align: center;
  border-radius: 50%;
  font-size: 12px;
  font-weight: 700;
  color: var(--accent);
  background: color-mix(in srgb, var(--accent) 12%, transparent);
  border: 1px solid color-mix(in srgb, var(--accent) 35%, transparent);
}
.wc-guide-title {
  font-size: 13px;
  font-weight: 600;
}
.wc-guide-desc {
  margin-top: 5px;
  font-size: 12px;
  line-height: 1.65;
  color: var(--text-dim);
}

@media (max-width: 720px) {
  .wc-search-row {
    flex-direction: column;
  }
  .wc-go {
    padding: 10px 16px;
    justify-content: center;
  }
}
</style>