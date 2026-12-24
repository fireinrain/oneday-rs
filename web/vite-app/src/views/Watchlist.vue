<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, type StockSearchHit, type WatchlistGroup, type WatchlistItem } from '../api'
import { usePoll } from '../composables/usePoll'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import ZengZhangTing from './ZengZhangTing.vue'
import CbVolume from './CbVolume.vue'
import Auction from './Auction.vue'
import UsMarket from './UsMarket.vue'
import CryptoMarket from './CryptoMarket.vue'
import {
  addRule,
  clearRulesForCode,
  deleteRule,
  eventsForCode,
  groupMode,
  isDuplicate,
  repeatLabel,
  ruleLabel,
  rules as alertRules,
  scan,
  setGroupMode,
  todayEventCount,
  updateRule,
  type AlertRule,
  type RepeatMode,
  type RuleType,
} from '../alerts/localAlerts'



// ---- 自选列表 ----
const watchlist = ref<WatchlistItem[]>([])
const watchlistLoading = ref(false)
const wlMarketStatus = ref<'open' | 'lunch' | 'closed'>('closed')
// 行情停更提示：接口失败时必须让用户知道屏幕上的价格不是实时的。
const wlPollErr = ref('')
const lastWlOk = ref(Date.now())
const wlOpErr = ref('')

// ---- 分组 ----
const groups = ref<WatchlistGroup[]>([])
const groupsLoading = ref(false)
const selectedGroupId = ref<number | 'default'>('default')
const showGroupCreate = ref(false)
const groupCreateName = ref('')
const groupCreateLoading = ref(false)
const editingGroupId = ref<number | null>(null)
const editingGroupName = ref('')
const selectedIds = ref<Set<number>>(new Set())
const batchTargetGroup = ref<number | ''>('')
const confirmBatchDelete = ref(false)
const batchDeleting = ref(false)

const unassignedItems = computed(() => {
  const inAny = new Set<number>()
  for (const g of groups.value) {
    for (const it of g.items || []) inAny.add(Number(it.watchlist_id))
  }
  return watchlist.value.filter((w) => !inAny.has(w.id))
})

const unassignedAvgPct = computed<number | null>(() => {
  const items = unassignedItems.value
  if (!items.length) return null
  const vals: number[] = []
  for (const w of items) {
    if (w.quote && typeof w.quote.pct === 'number' && !isNaN(w.quote.pct)) vals.push(w.quote.pct)
  }
  if (!vals.length) return null
  const sum = vals.reduce((a, b) => a + b, 0)
  return sum / vals.length
})

// ---- 标签页切换 ----
// tab 写进 query，方便从旧 /auction 书签跳转过来时直接落到竞价页签
type WlTab = 'watchlist' | 'zengzt' | 'cbvolume' | 'auction' | 'us' | 'crypto'
const WL_TABS: WlTab[] = ['watchlist', 'zengzt', 'cbvolume', 'auction', 'us', 'crypto']
const route = useRoute()
const router = useRouter()
const tab = ref<WlTab>(
  typeof route.query.tab === 'string' && WL_TABS.includes(route.query.tab as WlTab)
    ? route.query.tab as WlTab
    : 'watchlist',
)
watch(tab, (t) => {
  void router.replace({ query: { ...route.query, tab: t === 'watchlist' ? undefined : t } })
})

const groupMap = computed(() => {
  const m = new Map<number, Set<number>>()
  for (const g of groups.value) {
    const s = new Set<number>()
    for (const it of g.items || []) s.add(Number(it.watchlist_id))
    m.set(g.id, s)
  }
  return m
})

function groupAvgPct(g: WatchlistGroup): number | null {
  const ids = new Set((g.items || []).map((x) => Number(x.watchlist_id)))
  const pcts: number[] = []
  for (const w of watchlist.value) {
    if (!ids.has(w.id)) continue
    const p = w.quote?.pct
    if (typeof p === 'number' && !Number.isNaN(p)) pcts.push(p)
  }
  if (!pcts.length) return null
  const sum = pcts.reduce((a, b) => a + b, 0)
  return sum / pcts.length
}

const displayList = computed(() => {
  if (selectedGroupId.value === 'default') {
    // 默认自选：不属于任何分组的项
    const inAny = new Set<number>()
    for (const g of groups.value) {
      for (const it of g.items || []) inAny.add(Number(it.watchlist_id))
    }
    return watchlist.value.filter((w) => !inAny.has(w.id))
  }
  const gid = selectedGroupId.value as number
  const ids = groupMap.value.get(gid)
  if (!ids) return []
  return watchlist.value.filter((w) => ids.has(w.id))
})

// 全选只作用于当前可见列表；跨分组切换会清空选择，避免删掉看不见的票
const allSelected = computed(() =>
  displayList.value.length > 0 && displayList.value.every((it) => selectedIds.value.has(it.id)))
const someSelected = computed(() =>
  displayList.value.some((it) => selectedIds.value.has(it.id)) && !allSelected.value)

// ---- 行情弹窗 ----
const modal = ref<{ code: string; name: string } | null>(null)
const klineModal = ref<{ code: string; name: string } | null>(null)

// ---- 添加自选 ----
const wlSearchOpen = ref(false)
const wlSearchQ = ref('')
const wlSearchItems = ref<StockSearchHit[]>([])
const wlSearchLoading = ref(false)
let wlSearchTimer: ReturnType<typeof setTimeout> | null = null

// 添加弹窗三种方式：搜索单只 / 批量输入 / 导入 JSON
type WlAddTab = 'search' | 'manual' | 'import'
const wlAddTab = ref<WlAddTab>('search')
const wlManualText = ref('')
const wlManualItems = ref<Array<{ code: string; name: string; ok: boolean; reason: string }>>([])
const wlManualBusy = ref(false)
const wlManualMsg = ref('')
const wlManualValidCount = computed(() => wlManualItems.value.filter((x) => x.ok).length)
// JSON 导入预览：sector 模板映射为 groups，纯数组映射为 rows
const wlImportPreview = ref<{
  groups: Array<{ name: string; stocks: Array<{ code: string; name: string }> }>
  rows: Array<{ code: string; name: string }>
} | null>(null)
const wlImportFileName = ref('')
const wlImportMsg = ref('')
const wlImportBusy = ref(false)
const wlFileInput = ref<HTMLInputElement | null>(null)
const wlImportTotalCount = computed(() =>
  (wlImportPreview.value?.groups || []).reduce((n, g) => n + g.stocks.length, 0) +
  (wlImportPreview.value?.rows || []).length,
)

// ---- 预警规则（纯前端：规则存本机浏览器，页面打开时每 6s 判定）----
// 每只票可以挂多条条件；判定口径、重复策略、存储都在 src/alerts/localAlerts.ts。
// 触发记录与未读红点在右下角「预警中心」（App.vue 的 AlertCenter）。
const wlAlertModal = ref<WatchlistItem | null>(null)
const wlRuleErr = ref('')
const wlRuleSaving = ref(false)
const wlScanNote = ref('')

/** 规则草稿（还没绑定到具体股票，添加时才带上 code / name） */
interface RuleDraft {
  rule_type: RuleType
  threshold: number | null
  period: number | null
  direction: 'up' | 'down' | 'both' | null
  repeat_mode: RepeatMode
  cooldown_sec: number
}

const wlRuleForm = ref<RuleDraft>({
  rule_type: 'pct_up',
  threshold: 5,
  period: null,
  direction: null,
  repeat_mode: 'rearm',
  cooldown_sec: 300,
})

const RULE_TYPES: Array<{ value: RuleType; label: string; unit: string; needPeriod?: boolean; needThreshold?: boolean }> = [
  { value: 'pct_up', label: '涨幅 ≥', unit: '%', needThreshold: true },
  { value: 'pct_down', label: '跌幅 ≥', unit: '%', needThreshold: true },
  { value: 'price_up', label: '现价 ≥', unit: '元', needThreshold: true },
  { value: 'price_down', label: '现价 ≤', unit: '元', needThreshold: true },
  { value: 'ma_cross', label: '均线穿越', unit: '', needPeriod: true },
  { value: 'speed_up', label: '5 分钟涨速 ≥', unit: '%', needThreshold: true },
  { value: 'speed_down', label: '5 分钟跌速 ≥', unit: '%', needThreshold: true },
  { value: 'amount_up', label: '成交额 ≥', unit: '亿元', needThreshold: true },
  { value: 'turnover_up', label: '换手率 ≥', unit: '%', needThreshold: true },
  { value: 'limit_up', label: '涨停', unit: '' },
  { value: 'limit_down', label: '跌停', unit: '' },
  { value: 'break_high', label: '突破 N 日新高', unit: '', needPeriod: true },
  { value: 'break_low', label: '跌破 N 日新低', unit: '', needPeriod: true },
]

const MA_PERIODS = [5, 10, 20, 60]
const BREAK_PERIODS = [5, 10, 20, 30, 60, 120]

const RULE_TEMPLATES: Array<{ label: string; body: Partial<RuleDraft> & { rule_type: RuleType } }> = [
  { label: '涨 5%', body: { rule_type: 'pct_up', threshold: 5 } },
  { label: '跌 3%', body: { rule_type: 'pct_down', threshold: 3 } },
  { label: '涨停', body: { rule_type: 'limit_up' } },
  { label: '跌停', body: { rule_type: 'limit_down' } },
  { label: '突破 20 日新高', body: { rule_type: 'break_high', period: 20 } },
  { label: '跌破 20 日新低', body: { rule_type: 'break_low', period: 20 } },
  { label: '上穿 MA5', body: { rule_type: 'ma_cross', period: 5, direction: 'up' } },
  { label: '下穿 MA20', body: { rule_type: 'ma_cross', period: 20, direction: 'down' } },
  { label: '5 分钟涨速 ≥2%', body: { rule_type: 'speed_up', threshold: 2, repeat_mode: 'cooldown', cooldown_sec: 300 } },
  { label: '成交额 ≥5 亿', body: { rule_type: 'amount_up', threshold: 5, repeat_mode: 'cooldown', cooldown_sec: 600 } },
  { label: '换手率 ≥10%', body: { rule_type: 'turnover_up', threshold: 10, repeat_mode: 'cooldown', cooldown_sec: 600 } },
]

/** 弹窗里当前股票的规则 / 最近触发 / 组合方式（读的是本地响应式状态） */
const wlRules = computed<AlertRule[]>(() =>
  wlAlertModal.value ? alertRules.value.filter((r) => r.code === wlAlertModal.value!.code) : [],
)
const wlRecentEvents = computed(() =>
  wlAlertModal.value ? eventsForCode(wlAlertModal.value.code, 5) : [],
)
const wlGroupMode = computed<'any' | 'and'>(() =>
  wlAlertModal.value ? groupMode.value[wlAlertModal.value.code] || 'any' : 'any',
)

const statusLabel = {
  open: '盘中实时',
  lunch: '午间休市',
  closed: '收盘',
} as const

const fmtPct = (v: number | null): string => {
  if (v == null) return '—'
  return `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
}

const fmtPct2 = (v: number | null | undefined): string => {
  if (v == null) return '—'
  return `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
}

function pctClass(v: number | null | undefined): string {
  if (v == null) return ''
  return v >= 0 ? 'up' : 'down'
}



async function loadWatchlist() {
  if (!watchlist.value.length) watchlistLoading.value = true
  try {
    const r = await api.watchlistGet()
    watchlist.value = r.items
    wlMarketStatus.value = r.market_status
    lastWlOk.value = Date.now()
    wlPollErr.value = ''
  } catch (e: any) {
    // 这里原来完全静默：接口挂了以后界面照常显示上一次的报价，看起来
    // 「像实时行情」——用户会拿几分钟前的价格做决策。必须明确告知已停更，
    // 并给出这份数据是什么时候的。
    wlPollErr.value =
      '行情更新失败，当前显示的是 ' + fmtClock(lastWlOk.value) + ' 的数据：' +
      (e?.response?.data?.detail || e.message)
  } finally {
    watchlistLoading.value = false
  }
}

// 5s 轮询**只打** `/api/watchlist/quote`（后端有 @cached(ttl=5)），不再每 5s
// 重拉整份 `/api/watchlist`：整份会顺带算每票的区间涨幅/MA（本地没日K还要走
// 网络补一段），等于每小时 720 次重活；而 quote 只取实时价，缓存命中率更高。
// 整份列表仍然在挂载、增删改提醒后拉（那里本来就要拿最新的 alert 配置）。
async function loadQuotes() {
  const codes = watchlist.value.map((i) => i.code)
  if (!codes.length) return
  try {
    const r = await api.watchlistQuote(codes)
    lastWlOk.value = Date.now()
    wlPollErr.value = ''
    wlMarketStatus.value = r.market_status
    for (const it of watchlist.value) {
      const q = r.quotes[it.code]
      if (q) it.quote = q
    }
  } catch (e: any) {
    wlPollErr.value =
      '行情更新失败，当前显示的是 ' + fmtClock(lastWlOk.value) + ' 的数据：' +
      (e?.response?.data?.detail || e.message)
  }
}

async function loadGroups() {
  groupsLoading.value = true
  try {
    const r = await api.watchlistGroupsGet()
    groups.value = r.groups || []
  } catch (e: any) {
    wlOpErr.value = '加载分组失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    groupsLoading.value = false
  }
}

async function createGroup() {
  const name = groupCreateName.value.trim()
  if (!name) return
  groupCreateLoading.value = true
  try {
    await api.watchlistGroupCreate(name)
    groupCreateName.value = ''
    showGroupCreate.value = false
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '创建分组失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    groupCreateLoading.value = false
  }
}

async function deleteGroup(gid: number) {
  if (!confirm('确定删除该分组？分组内的关联将被移除（自选条目不会删除）')) return
  try {
    await api.watchlistGroupDelete(gid)
    if (selectedGroupId.value === gid) {
      selectedGroupId.value = 'default'
    }
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '删除分组失败：' + (e?.response?.data?.detail || e.message)
  }
}

function startEditGroup(g: WatchlistGroup) {
  editingGroupId.value = g.id
  editingGroupName.value = g.name
}

function cancelEditGroup() {
  editingGroupId.value = null
  editingGroupName.value = ''
}

async function saveEditGroup(gid: number) {
  const name = editingGroupName.value.trim()
  if (!name) {
    cancelEditGroup()
    return
  }
  try {
    await api.watchlistGroupUpdate(gid, { name })
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '重命名分组失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    cancelEditGroup()
  }
}

async function moveGroup(gid: number, dir: -1 | 1) {
  const idx = groups.value.findIndex((g) => g.id === gid)
  if (idx < 0) return
  const swapIdx = idx + dir
  if (swapIdx < 0 || swapIdx >= groups.value.length) return
  const a = groups.value[idx]
  const b = groups.value[swapIdx]
  try {
    await Promise.all([
      api.watchlistGroupUpdate(a.id, { sort_order: b.sort_order }),
      api.watchlistGroupUpdate(b.id, { sort_order: a.sort_order }),
    ])
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '调整分组顺序失败：' + (e?.response?.data?.detail || e.message)
  }
}

function toggleSelect(id: number) {
  if (selectedIds.value.has(id)) {
    selectedIds.value.delete(id)
  } else {
    selectedIds.value.add(id)
  }
  selectedIds.value = new Set(selectedIds.value)
}

function toggleAll(ev: Event) {
  const checked = (ev.target as HTMLInputElement).checked
  const next = new Set(selectedIds.value)
  for (const it of displayList.value) {
    if (checked) next.add(it.id)
    else next.delete(it.id)
  }
  selectedIds.value = next
}

// 切换分组时清空选择：批量删除作用于 selectedIds 而非可见行，
// 不清空会把上个分组勾选的票一起删掉（用户完全看不见，纯误伤）。
function switchGroup(gid: number | 'default') {
  selectedGroupId.value = gid
  clearSelection()
}

function clearSelection() {
  selectedIds.value = new Set()
  batchTargetGroup.value = ''
  confirmBatchDelete.value = false
}

async function batchAddToGroup() {
  if (!batchTargetGroup.value || selectedIds.value.size === 0) return
  const gid = Number(batchTargetGroup.value)
  try {
    for (const wid of selectedIds.value) {
      await api.watchlistGroupAddItem(gid, wid)
    }
    await loadGroups()
    clearSelection()
  } catch (e: any) {
    wlOpErr.value = '批量加入分组失败：' + (e?.response?.data?.detail || e.message)
  }
}

async function batchRemoveFromCurrentGroup() {
  if (selectedGroupId.value === 'default' || selectedIds.value.size === 0) return
  const gid = selectedGroupId.value as number
  try {
    for (const wid of selectedIds.value) {
      await api.watchlistGroupRemoveItem(gid, wid)
    }
    await loadGroups()
    clearSelection()
  } catch (e: any) {
    wlOpErr.value = '批量移出分组失败：' + (e?.response?.data?.detail || e.message)
  }
}

async function batchDeleteSelected() {
  if (!selectedIds.value.size || batchDeleting.value) return
  batchDeleting.value = true
  wlOpErr.value = ''
  try {
    const r = await api.watchlistRemoveBatch([...selectedIds.value])
    // 只移除后端确认删掉的 id（批量上限 500 时，多出的部分没被删，不能从界面消失）
    const gone = new Set<number>(r.ids?.length ? r.ids : [...selectedIds.value])
    watchlist.value = watchlist.value.filter((i) => !gone.has(i.id))
    await loadGroups()
    clearSelection()
  } catch (e: any) {
    wlOpErr.value = '批量删除失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    batchDeleting.value = false
  }
}

async function addToGroup(gid: number, wid: number) {
  try {
    await api.watchlistGroupAddItem(gid, wid)
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '添加到分组失败：' + (e?.response?.data?.detail || e.message)
  }
}

async function removeFromGroup(gid: number, wid: number) {
  try {
    await api.watchlistGroupRemoveItem(gid, wid)
    await loadGroups()
  } catch (e: any) {
    wlOpErr.value = '从分组移除失败：' + (e?.response?.data?.detail || e.message)
  }
}

// 自选行情 5s 一轮（后端 @cached(ttl=5)）。预警判定已经搬到服务端，
// 这里只负责把最新价格画到屏幕上，不再在浏览器里算触发。
usePoll(loadQuotes, { interval: 5000, mode: 'interval' })

async function removeWatchlist(wid: number) {
  wlOpErr.value = ''
  try {
    await api.watchlistRemove(wid)
    watchlist.value = watchlist.value.filter((i) => i.id !== wid)
    await loadGroups()
  } catch (e: any) {
    // 原来静默：列表没变化但用户毫无反馈，只会以为「删不掉」反复点。
    wlOpErr.value = '删除失败：' + (e?.response?.data?.detail || e.message)
  }
}

function openWlSearch() {
  wlSearchOpen.value = true
  wlAddTab.value = 'search'
  wlSearchQ.value = ''
  wlSearchItems.value = []
  wlManualText.value = ''
  wlManualItems.value = []
  wlManualMsg.value = ''
  wlImportPreview.value = null
  wlImportFileName.value = ''
  wlImportMsg.value = ''
}

function onWlSearchInput() {
  if (wlSearchTimer) clearTimeout(wlSearchTimer)
  const q = wlSearchQ.value.trim()
  if (!q) {
    wlSearchItems.value = []
    return
  }
  wlSearchTimer = setTimeout(async () => {
    wlSearchLoading.value = true
    try {
      const r = await api.portfolioSearch(q)
      wlSearchItems.value = r.items
    } catch {
      wlSearchItems.value = []
    } finally {
      wlSearchLoading.value = false
    }
  }, 250)
}

async function addWl(code: string, name: string) {
  let addedId: number | null = null
  try {
    const res: any = await api.watchlistAdd(code, name)
    if (res && typeof res.id === 'number') addedId = res.id
    else if (res && res.data && typeof res.data.id === 'number') addedId = res.data.id
  } catch {
    // ignore
  }
  // 不再加完即关：支持连续搜索添加单只；点「关闭」才收起弹窗
  wlSearchQ.value = ''
  wlSearchItems.value = []
  await loadWatchlist()
  await loadGroups()
  if (selectedGroupId.value !== 'default' && addedId) {
    try {
      await api.watchlistGroupAddItem(selectedGroupId.value as number, addedId)
      await loadGroups()
    } catch {
      // ignore
    }
  }
}

/** 解析批量输入：逗号/空格/换行/顿号/分号分隔；支持「代码 名称」与「名称(代码)」 */
function parseWlManual(text: string): Array<{ code: string; name: string; ok: boolean; reason: string }> {
  const out: Array<{ code: string; name: string; ok: boolean; reason: string }> = []
  const seen = new Set<string>()
  for (const raw of text.replace(/[,，;；\t]+/g, '\n').split(/\r?\n/)) {
    const s = raw.trim()
    if (!s) continue
    let code = ''
    let name = ''
    const paren = s.match(/^(.*?)[（(](\d{6})[)）]$/)
    if (paren) {
      name = paren[1].trim()
      code = paren[2]
    } else {
      const m = s.match(/\d{6}/)
      if (m) {
        code = m[0]
        name = s.replace(m[0], ' ').replace(/[\s\-—_:：]+/g, ' ').trim()
      } else {
        code = s // 交给校验判为无效
      }
    }
    if (seen.has(code)) continue
    seen.add(code)
    const ok = /^\d{6}$/.test(code)
    out.push({ code, name, ok, reason: ok ? '' : '代码须为 6 位数字' })
  }
  return out
}

function onWlManualInput() {
  wlManualItems.value = parseWlManual(wlManualText.value)
  wlManualMsg.value = ''
}

async function addManualBatch() {
  if (!wlManualValidCount.value || wlManualBusy.value) return
  wlManualBusy.value = true
  wlManualMsg.value = ''
  try {
    const gid = selectedGroupId.value === 'default' ? null : (selectedGroupId.value as number)
    const res = await api.watchlistImport(
      [],
      wlManualItems.value.filter((x) => x.ok).map((x) => ({ code: x.code, name: x.name })),
      gid,
    )
    await loadWatchlist()
    await loadGroups()
    wlManualMsg.value = `已加入 ${res.imported} 只` +
      (gid ? '（当前分组）' : '') +
      (res.skipped ? `，跳过 ${res.skipped} 个无效代码` : '')
  } catch (e: any) {
    wlManualMsg.value = '导入失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    wlManualBusy.value = false
  }
}

function triggerWlImportFile() {
  wlFileInput.value?.click()
}

/** 读 JSON：兼容板块模板(sectors)、纯数组、{rows}、{stocks}、{groups} 五种结构 */
async function onWlImportFile(e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = '' // 允许重复选同一文件
  if (!file) return
  wlImportMsg.value = ''
  let text: string
  try {
    text = await file.text()
  } catch (err: any) {
    wlImportMsg.value = '读取文件失败：' + (err?.message || err)
    return
  }
  let j: any
  try {
    j = JSON.parse(text)
  } catch (err: any) {
    wlImportMsg.value = 'JSON 解析失败：' + (err?.message || err)
    return
  }
  try {
    const toStock = (x: any) => ({
      code: String(x?.code ?? '').trim(),
      name: String(x?.name ?? '').trim(),
    })
    const groups: Array<{ name: string; stocks: Array<{ code: string; name: string }> }> = []
    const rows: Array<{ code: string; name: string }> = []
    if (Array.isArray(j)) {
      rows.push(...j.map(toStock))
    } else if (Array.isArray(j?.sectors)) {
      for (const sec of j.sectors) {
        groups.push({
          name: String(sec?.name ?? '').trim(),
          stocks: Array.isArray(sec?.stocks) ? sec.stocks.map(toStock) : [],
        })
      }
    } else if (Array.isArray(j?.groups)) {
      for (const g of j.groups) {
        groups.push({
          name: String(g?.name ?? '').trim(),
          stocks: Array.isArray(g?.stocks) ? g.stocks.map(toStock) : [],
        })
      }
    } else if (Array.isArray(j?.rows)) {
      rows.push(...j.rows.map(toStock))
    } else if (Array.isArray(j?.stocks)) {
      rows.push(...j.stocks.map(toStock))
    } else {
      throw new Error('无法识别的 JSON 结构（需为 sectors / groups / rows / stocks 数组）')
    }
    if (!groups.length && !rows.length) throw new Error('文件里没有可导入的股票')
    wlImportPreview.value = { groups, rows }
    wlImportFileName.value = file.name
  } catch (err: any) {
    wlImportPreview.value = null
    wlImportMsg.value = err?.message || '文件格式不正确'
  }
}

async function confirmWlImport() {
  const p = wlImportPreview.value
  if (!p || wlImportBusy.value) return
  wlImportBusy.value = true
  wlImportMsg.value = ''
  try {
    const res = await api.watchlistImport(p.groups, p.rows)
    await loadWatchlist()
    await loadGroups()
    const parts = [`成功导入 ${res.imported} 只`]
    if (res.groups_created) parts.push(`新建 ${res.groups_created} 个分组`)
    if (res.groups_reused) parts.push(`复用 ${res.groups_reused} 个已有分组`)
    if (res.skipped) parts.push(`跳过 ${res.skipped} 个无效代码`)
    wlImportMsg.value = parts.join('，')
  } catch (e: any) {
    wlImportMsg.value = '导入失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    wlImportBusy.value = false
  }
}

function downloadThemeTemplate() {
  const a = document.createElement('a')
  a.href = '/watchlist-themes-2026.json'
  a.download = 'watchlist-themes-2026.json'
  a.click()
}

function enabledRuleCountOf(code: string): number {
  return alertRules.value.filter((r) => r.code === code && r.enabled).length
}

function ruleCountOf(code: string): number {
  return alertRules.value.filter((r) => r.code === code).length
}

function alertFiredToday(it: WatchlistItem): boolean {
  // 「今日已触发」也来自本机记录，口径与预警中心一致（北京时间自然日）
  return todayEventCount(it.code) > 0
}

function fmtClock(ts: number): string {
  const d = new Date(ts)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

const ruleTypeMeta = (t: string) => RULE_TYPES.find((x) => x.value === t) || RULE_TYPES[0]

function openWlAlerts(it: WatchlistItem) {
  wlAlertModal.value = it
  wlRuleErr.value = ''
  wlScanNote.value = ''
}

function addWlRule(body: Partial<RuleDraft> & { rule_type: RuleType }) {
  const it = wlAlertModal.value
  if (!it) return
  wlRuleErr.value = ''
  const input = {
    code: it.code,
    name: it.name || it.code,
    rule_type: body.rule_type,
    threshold: body.threshold ?? null,
    period: body.period ?? null,
    direction: body.direction ?? null,
    repeat_mode: body.repeat_mode ?? 'rearm',
    cooldown_sec: body.cooldown_sec ?? 300,
    enabled: 1,
  }
  // 同一条条件（类型/阈值/周期/方向都相同）不允许重复添加
  if (isDuplicate(input)) {
    wlRuleErr.value = '已存在相同条件，无需重复添加'
    return
  }
  wlRuleSaving.value = true
  addRule(input)
  wlRuleSaving.value = false
}

function toggleWlRule(r: AlertRule) {
  updateRule(r.id, { enabled: r.enabled ? 0 : 1 })
}

function deleteWlRule(r: AlertRule) {
  deleteRule(r.id)
}

function clearWlRules() {
  const it = wlAlertModal.value
  if (!it) return
  if (!window.confirm(`清空 ${it.name || it.code} 的全部预警条件？`)) return
  clearRulesForCode(it.code)
}

function setWlGroupMode(mode: 'any' | 'and') {
  const it = wlAlertModal.value
  if (it) setGroupMode(it.code, mode)
}

async function runWlScan() {
  wlScanNote.value = '检测中…'
  const r = await scan(true)
  wlScanNote.value = r.skipped
    ? '未判定：没有启用条件，或行情/日线数据不可用'
    : `已检查 ${r.checked} 只，触发 ${r.fired} 条`
}

function onRuleTypeChange() {
  const t = wlRuleForm.value.rule_type
  const meta = ruleTypeMeta(t)
  if (meta.needThreshold) {
    if (t === 'price_up' || t === 'price_down') {
      const p = wlAlertModal.value?.quote?.price
      wlRuleForm.value.threshold = p ? Number(p.toFixed(2)) : 10
    } else {
      wlRuleForm.value.threshold = t === 'pct_up' ? 5 : t === 'pct_down' ? 3 : 2
    }
  } else {
    wlRuleForm.value.threshold = null
  }
  wlRuleForm.value.period = meta.needPeriod ? (t.startsWith('break') ? 20 : 5) : null
  wlRuleForm.value.direction = t === 'ma_cross' ? 'both' : null
  if (t === 'speed_up' || t === 'speed_down' || t === 'amount_up' || t === 'turnover_up') {
    wlRuleForm.value.repeat_mode = 'cooldown'
    wlRuleForm.value.cooldown_sec = 600
  } else {
    wlRuleForm.value.repeat_mode = 'rearm'
    wlRuleForm.value.cooldown_sec = 300
  }
}

function addCustomWlRule() {
  const f = wlRuleForm.value
  const meta = ruleTypeMeta(f.rule_type)
  addWlRule({
    rule_type: f.rule_type,
    threshold: meta.needThreshold ? Number(f.threshold) : null,
    period: meta.needPeriod
      ? Number(f.period ?? (f.rule_type.startsWith('break') ? 20 : 5))
      : null,
    direction: f.rule_type === 'ma_cross' ? (f.direction ?? 'both') : null,
    repeat_mode: f.repeat_mode ?? 'rearm',
    cooldown_sec: f.cooldown_sec ?? 300,
  })
}

function onCooldownInput(e: Event) {
  const v = Number((e.target as HTMLInputElement).value)
  wlRuleForm.value.cooldown_sec = Math.max(1, v || 1) * 60
}

onMounted(() => {
  // 整份列表只在挂载时拉一次：5s 轮询已经改成只打 /api/watchlist/quote。
  // 以前这里不用拉——usePoll 的 immediate 首拉顺带拉了整份；改成只拉报价后
  // 那个首拉就没有代码列表可传，必须显式补上，否则页面永远是空表。
  void loadWatchlist()
  void loadGroups()
})
</script>

<template>
  <div>
    <!-- 标题常驻：切到子页签时不隐藏，避免页面高度突变导致画面跳跃 -->
    <div class="flex between center wrap">
      <div>
        <h1 class="page-title">自选观察</h1>
        <div class="page-sub">自选实时行情 · 曾涨停观察 · 可转债观察 · 集合竞价快照 · 本机浏览器盯盘</div>
      </div>
      <div class="toolbar" style="margin: 0">
        <span class="tag" :class="wlMarketStatus === 'open' ? 'tag-live' : ''">{{ statusLabel[wlMarketStatus] }}</span>
        <button class="ghost" @click="openWlSearch">＋ 添加自选</button>
      </div>
    </div>

    <div class="main-tabs mb16">
      <button :class="{ on: tab === 'watchlist' }" @click="tab = 'watchlist'">自选观察</button>
      <button :class="{ on: tab === 'zengzt' }" @click="tab = 'zengzt'">曾涨停观察</button>
      <button :class="{ on: tab === 'cbvolume' }" @click="tab = 'cbvolume'">可转债观察</button>
      <button :class="{ on: tab === 'auction' }" @click="tab = 'auction'">集合竞价</button>
      <button :class="{ on: tab === 'us' }" @click="tab = 'us'">美股观察</button>
      <button :class="{ on: tab === 'crypto' }" @click="tab = 'crypto'">加密观察</button>
    </div>

    <template v-if="tab === 'watchlist'">
    <div v-if="wlPollErr" class="wl-stale">⚠ {{ wlPollErr }}</div>
    <div v-if="wlOpErr" class="wl-stale">{{ wlOpErr }}</div>

    <div class="wl-layout">
      <aside class="wl-sidebar panel">
        <div class="wl-sidebar-head">
          <span>分组管理</span>
          <button class="ghost wl-mini" @click="showGroupCreate = !showGroupCreate">+ 新建分组</button>
        </div>
        <div v-if="showGroupCreate" class="wl-group-create">
          <input v-model="groupCreateName" class="wl-group-input" placeholder="分组名称" @keyup.enter="createGroup" />
          <div class="flex" style="gap: 6px">
            <button class="primary wl-mini" :disabled="groupCreateLoading" @click="createGroup">添加</button>
            <button class="ghost wl-mini" @click="showGroupCreate = false; groupCreateName = ''">取消</button>
          </div>
        </div>
        <div class="wl-group-list">
          <div class="wl-group-item" :class="{ active: selectedGroupId === 'default' }" @click="switchGroup('default')">
            <div class="wl-group-row">
              <div style="flex: 1">
                <div class="wl-group-name">自选</div>
                <div class="wl-group-meta">
                  <span class="muted" style="font-size: 11px">{{ unassignedItems.length }}只</span>
                  <span :class="(unassignedAvgPct ?? 0) >= 0 ? 'up' : 'down'" style="font-size: 11px">{{ unassignedAvgPct == null ? '—' : fmtPct(unassignedAvgPct) }}</span>
                </div>
              </div>
            </div>
          </div>
          <div v-for="g in groups" :key="g.id" class="wl-group-item" :class="{ active: selectedGroupId === g.id }" @click="switchGroup(g.id)">
            <div class="wl-group-row">
              <div style="flex: 1; min-width: 0">
                <div v-if="editingGroupId === g.id" class="wl-group-edit" @click.stop>
                  <input v-model="editingGroupName" class="wl-group-input" @keyup.enter="saveEditGroup(g.id)" @keyup.esc="cancelEditGroup" />
                  <div class="flex" style="gap: 4px">
                    <button class="primary wl-mini" @click.stop="saveEditGroup(g.id)">保存</button>
                    <button class="ghost wl-mini" @click.stop="cancelEditGroup">取消</button>
                  </div>
                </div>
                <template v-else>
                  <div class="wl-group-name">{{ g.name }}</div>
                  <div class="wl-group-meta">
                    <span class="muted" style="font-size: 11px">{{ (g.items || []).length }}只</span>
                    <span :class="(groupAvgPct(g) ?? 0) >= 0 ? 'up' : 'down'" style="font-size: 11px">{{ groupAvgPct(g) == null ? '—' : fmtPct(groupAvgPct(g) as number) }}</span>
                  </div>
                </template>
              </div>
              <div class="wl-group-actions" @click.stop>
                <button class="wl-icon-btn" title="重命名" @click="startEditGroup(g)">✎</button>
                <button class="wl-icon-btn wl-rm" title="删除" @click="deleteGroup(g.id)">×</button>
              </div>
            </div>
          </div>
        </div>
      </aside>

      <section class="wl-main">
        <div v-if="watchlistLoading && !watchlist.length" class="empty"><span class="spin" />加载中…</div>
        <div v-else-if="selectedGroupId === 'default' && !displayList.length && watchlist.length === 0" class="panel">
          <p class="muted" style="padding: 16px 0; text-align: center">
            暂无自选。<br />点击「＋ 添加自选」搜索加入，或在「全网热榜」页面点击股票旁的「＋关注」快速添加。
          </p>
        </div>
        <div v-else-if="!displayList.length" class="panel">
          <p class="muted" style="padding: 16px 0; text-align: center">
            {{ selectedGroupId === 'default' ? '暂无未分组自选' : '该分组暂无股票。可从左侧或下方将自选加入此分组。' }}
          </p>
        </div>
        <div v-else class="panel">
          <div v-if="selectedIds.size > 0" class="wl-batch-bar">
            <span class="muted">已选择 {{ selectedIds.size }} 项</span>
            <div class="flex" style="gap: 6px; flex-wrap: wrap">
              <template v-if="!confirmBatchDelete">
                <select v-model="batchTargetGroup" class="wl-batch-select">
                  <option value="">选择分组...</option>
                  <option v-for="g in groups" :key="g.id" :value="g.id">{{ g.name }}</option>
                </select>
                <button class="primary wl-mini" :disabled="!batchTargetGroup" @click="batchAddToGroup">批量加入分组</button>
                <button v-if="selectedGroupId !== 'default'" class="ghost wl-mini" @click="batchRemoveFromCurrentGroup">批量移出当前分组</button>
                <button class="ghost wl-mini wl-rm" @click="confirmBatchDelete = true">批量删除自选</button>
                <button class="ghost wl-mini" @click="clearSelection">取消选择</button>
              </template>
              <template v-else>
                <span class="wl-rm">确认从自选彻底删除这 {{ selectedIds.size }} 只？所有分组关联会一并移除。</span>
                <button class="ghost wl-mini wl-rm" :disabled="batchDeleting" @click="batchDeleteSelected">
                  {{ batchDeleting ? '删除中…' : '确认删除' }}
                </button>
                <button class="ghost wl-mini" :disabled="batchDeleting" @click="confirmBatchDelete = false">取消</button>
              </template>
            </div>
          </div>
          <div class="wl-table">
            <div class="wl-head">
              <span class="wl-c-chk">
                <input
                  type="checkbox"
                  :checked="allSelected"
                  :indeterminate="someSelected"
                  title="全选 / 取消全选（仅当前列表）"
                  @change="toggleAll"
                />
              </span>
              <span class="wl-c-name">股票</span>
              <span class="wl-c-num">现价 / 涨跌</span>
              <span class="wl-c-high">当日最高/最高价</span>
              <span class="wl-c-pct">5日</span>
              <span class="wl-c-pct">10日</span>
              <span class="wl-c-pct">30日</span>
              <span class="wl-c-pct">60日</span>
              <span class="wl-c-date">自选日期</span>
              <span class="wl-c-since">自选涨幅</span>
              <span class="wl-c-op">操作</span>
            </div>
            <div
              v-for="it in displayList"
              :key="it.id"
              class="wl-row clickable-row"
              @click="modal = { code: it.code, name: it.name }"
            >
              <div class="wl-c-chk" @click.stop>
                <input type="checkbox" :checked="selectedIds.has(it.id)" @change="toggleSelect(it.id)" />
              </div>
              <div class="wl-c-name">
                <div class="wl-name">
                  <!-- 股票名称：点击打开东方财富 K 线（整行点击也走东财） -->
                  <span>{{ it.name || it.code }}</span>
                  <span class="muted wl-dot">·</span>
                  <!-- 股票代码：点击打开自绘日 K -->
                  <span
                    class="muted wl-code"
                    style="cursor: pointer"
                    @click.stop="klineModal = { code: it.code, name: it.name || '' }"
                  >{{ it.code }}</span>
                  <span v-if="enabledRuleCountOf(it.code) > 0" class="hr-delta hr-up" style="margin-left: 6px" :title="`${enabledRuleCountOf(it.code)} 条启用中的预警条件（本机浏览器）`">
                    预警 {{ enabledRuleCountOf(it.code) }}
                  </span>
                </div>
              </div>
              <div class="wl-c-num">
                <span v-if="it.quote" style="font-size: 14px">{{ it.quote.price.toFixed(2) }}</span>
                <span v-else class="muted" style="font-size: 13px">—</span>
                <span :class="(it.quote?.pct ?? 0) >= 0 ? 'up' : 'down'" style="font-size: 12px">
                  {{ it.quote ? fmtPct(it.quote.pct) : '—' }}
                </span>
              </div>
              <div class="wl-c-high">
                <template v-if="it.quote && it.quote.yc != null && it.quote.high != null">
                  <span :class="(it.quote.high / it.quote.yc - 1) * 100 >= 0 ? 'up' : 'down'" style="font-size: 12px">
                    {{ fmtPct((it.quote.high / it.quote.yc - 1) * 100) }}
                  </span>
                  <span class="muted" style="font-size: 12px">/ {{ it.quote.high.toFixed(2) }}</span>
                </template>
                <template v-else-if="it.quote && it.quote.high != null">
                  <span class="muted" style="font-size: 12px">{{ it.quote.high.toFixed(2) }}</span>
                </template>
                <span v-else class="muted" style="font-size: 13px">—</span>
              </div>
              <span class="wl-c-pct" :class="pctClass(it.pct_5)">{{ fmtPct2(it.pct_5) }}</span>
              <span class="wl-c-pct" :class="pctClass(it.pct_10)">{{ fmtPct2(it.pct_10) }}</span>
              <span class="wl-c-pct" :class="pctClass(it.pct_30)">{{ fmtPct2(it.pct_30) }}</span>
              <span class="wl-c-pct" :class="pctClass(it.pct_60)">{{ fmtPct2(it.pct_60) }}</span>
              <span class="wl-c-date muted" style="font-size: 12px">{{ it.created_at ? it.created_at.slice(0, 10) : '—' }}</span>
              <span class="wl-c-since" :class="(it.quote && it.add_price && it.quote.price != null) ? ((it.quote.price / it.add_price - 1) * 100 >= 0 ? 'up' : 'down') : ''" style="font-size: 12px">
                {{ (it.quote && it.add_price && it.quote.price != null) ? fmtPct((it.quote.price / it.add_price - 1) * 100) : '—' }}
              </span>
              <div class="wl-c-op">
                <button class="ghost wl-mini" @click.stop="openWlAlerts(it)">
                  预警{{ ruleCountOf(it.code) ? ` (${ruleCountOf(it.code)})` : '' }}
                </button>
                <span v-if="alertFiredToday(it)" class="wl-fired" title="今天已触发，详情见右下角预警中心">
                  <span class="muted" style="font-size: 11px">今日已触发</span>
                </span>
                <details class="wl-action-menu" @click.stop>
                  <summary class="ghost wl-mini">更多</summary>
                  <div class="wl-action-menu-list">
                    <button class="ghost wl-mini" @click.stop="klineModal = { code: it.code, name: it.name || '' }">分时K线</button>
                    <template v-if="selectedGroupId !== 'default'">
                      <button class="ghost wl-mini" @click.stop="removeFromGroup(selectedGroupId as number, it.id)">从当前分组移除</button>
                    </template>
                    <template v-else>
                      <button class="ghost wl-mini wl-rm" @click.stop="removeWatchlist(it.id)">从自选删除</button>
                    </template>
                    <div v-if="groups.length" class="wl-action-sep"></div>
                    <div v-if="groups.length" class="muted" style="font-size: 11px; padding: 2px 4px">加入分组</div>
                    <button v-for="g in groups" :key="g.id" class="ghost wl-mini" @click.stop="addToGroup(g.id, it.id)">→ {{ g.name }}</button>
                  </div>
                </details>
              </div>
            </div>
          </div>
          <p class="muted" style="font-size: 11px; margin-top: 8px">区间涨幅 = 最近收盘相对 N 个交易日前收盘 · 单击行查看东方财富分时/K线</p>
          <div v-if="selectedGroupId !== 'default' && groups.length" class="wl-quick-add">
            <div class="flex between center mb8">
              <span style="font-weight: 600">快速添加未分组股票到当前分组</span>
            </div>
            <div class="wl-quick-list">
              <template v-for="w in watchlist" :key="w.id">
                <button v-if="!groupMap.get(selectedGroupId as number)?.has(w.id)" class="ghost wl-mini" @click="addToGroup(selectedGroupId as number, w.id)">{{ w.name || w.code }}</button>
              </template>
            </div>
          </div>
        </div>
      </section>
    </div>

    <KlineModal
      v-if="klineModal"
      :code="klineModal.code"
      :name="klineModal.name"
      @close="klineModal = null"
    />
    <EmChartModal :show="!!modal" :code="modal?.code ?? ''" :name="modal?.name" wide @close="modal = null" />

    <div v-if="wlSearchOpen" class="kline-modal" @click.self="wlSearchOpen = false">
      <div class="kline-box wl-box wl-add-box">
        <div class="flex between center mb16">
          <h3 style="margin: 0">添加自选</h3>
          <button class="ghost" @click="wlSearchOpen = false">关闭</button>
        </div>

        <div class="wl-add-tabs">
          <button :class="{ on: wlAddTab === 'search' }" @click="wlAddTab = 'search'">搜索添加</button>
          <button :class="{ on: wlAddTab === 'manual' }" @click="wlAddTab = 'manual'">批量输入</button>
          <button :class="{ on: wlAddTab === 'import' }" @click="wlAddTab = 'import'">导入 JSON</button>
        </div>

        <!-- 方式一：搜索单只（点选可连续添加，不再加完即关） -->
        <template v-if="wlAddTab === 'search'">
          <input
            v-model="wlSearchQ"
            class="wl-search-input"
            placeholder="输入拼音 / 名称 / 代码搜索股票或基金"
            @input="onWlSearchInput"
          />
          <div v-if="wlSearchLoading" class="empty" style="padding: 16px 0"><span class="spin" />搜索中…</div>
          <div v-else-if="!wlSearchItems.length" class="muted" style="padding: 12px 0; font-size: 12px">
            {{ wlSearchQ ? '无匹配结果' : '输入关键词开始搜索' }}
          </div>
          <div v-else class="wl-search-list">
            <div
              v-for="hit in wlSearchItems"
              :key="hit.code"
              class="hr-row clickable-row wl-hit"
              @click="addWl(hit.code, hit.name)"
            >
              <span style="flex: 1">{{ hit.name }}</span>
              <span class="muted" style="font-size: 12px">{{ hit.code }}</span>
            </div>
          </div>
          <div class="muted" style="font-size: 12px; padding-top: 8px">
            点选即加入{{ selectedGroupId !== 'default' ? '当前分组' : '默认自选' }}，可继续搜索，关闭弹窗即完成。
          </div>
        </template>

        <!-- 方式二：批量输入多个 -->
        <template v-else-if="wlAddTab === 'manual'">
          <div class="muted mb12" style="font-size: 12px">
            多个代码用逗号 / 空格 / 换行分隔，支持「代码 名称」或「名称(代码)」，可直接粘贴；重复代码自动去重。
          </div>
          <textarea
            v-model="wlManualText"
            class="wl-search-input wl-manual-input"
            rows="6"
            placeholder="000001, 600519, 300308&#10;000002 万  科Ａ&#10;平安银行(000001)"
            @input="onWlManualInput"
          />
          <div class="wl-parse-preview mt12">
            <div class="flex between center mb8">
              <span class="muted" style="font-size: 12px">
                识别 {{ wlManualValidCount }} 只
                <template v-if="wlManualItems.length - wlManualValidCount">
                  · 无效 {{ wlManualItems.length - wlManualValidCount }} 个
                </template>
              </span>
              <button class="primary" :disabled="!wlManualValidCount || wlManualBusy" @click="addManualBatch">
                {{ wlManualBusy ? '添加中…' : '加入自选' }}
              </button>
            </div>
            <div v-if="wlManualItems.length" class="wl-parse-list">
              <div v-for="(it, i) in wlManualItems" :key="i" class="hr-row" :class="it.ok ? '' : 'up'" style="font-size: 12px">
                <span style="flex: 1; font-variant-numeric: tabular-nums">{{ it.code }}</span>
                <span class="muted" style="flex: 1">{{ it.name || '-' }}</span>
                <span v-if="!it.ok" class="up" style="font-size: 11px">{{ it.reason }}</span>
              </div>
            </div>
            <div v-else class="muted" style="font-size: 12px; padding: 8px 0">在上方输入代码后，这里会实时预览识别结果</div>
          </div>
          <div v-if="wlManualMsg" class="mt8" :class="wlManualMsg.includes('失败') ? 'up' : 'accent'" style="font-size: 12px">
            {{ wlManualMsg }}
          </div>
        </template>

        <!-- 方式三：导入自选 JSON（含板块模板） -->
        <template v-else>
          <div class="muted mb12" style="font-size: 12px">
            导入股票池 JSON，自动按板块建分组。兼容本项目「2026 主线板块」模板，也支持纯数组 / {rows} / {stocks} / {groups} 格式。
          </div>
          <div class="toolbar" style="margin-bottom: 0">
            <button class="ghost" @click="triggerWlImportFile">选择 JSON 文件</button>
            <button class="ghost" @click="downloadThemeTemplate">下载全年板块图谱</button>
          </div>
          <input ref="wlFileInput" type="file" accept=".json,application/json" hidden @change="onWlImportFile" />
          <div v-if="wlImportPreview" class="wl-parse-preview mt12">
            <div class="muted mb8" style="font-size: 12px">
              {{ wlImportFileName }} · 共 {{ wlImportTotalCount }} 只
              <template v-if="wlImportPreview.groups.length"> / {{ wlImportPreview.groups.length }} 个分组</template>
            </div>
            <div v-for="g in wlImportPreview.groups" :key="g.name" class="hr-row" style="font-size: 12px">
              <span style="flex: 1">{{ g.name }}</span>
              <span class="muted">{{ g.stocks.length }} 只</span>
            </div>
            <div v-if="wlImportPreview.rows.length" class="hr-row" style="font-size: 12px">
              <span style="flex: 1">未分组散票</span>
              <span class="muted">{{ wlImportPreview.rows.length }} 只</span>
            </div>
            <button class="primary mt12" :disabled="wlImportBusy" @click="confirmWlImport">
              {{ wlImportBusy ? '导入中…' : '确认导入' }}
            </button>
          </div>
          <div v-else class="muted mt12" style="font-size: 12px">选择文件后会先预览，确认无误再导入。</div>
          <div
            v-if="wlImportMsg"
            class="mt8"
            :class="wlImportMsg.includes('失败') || wlImportMsg.includes('解析') ? 'up' : 'accent'"
            style="font-size: 12px"
          >{{ wlImportMsg }}</div>
        </template>
      </div>
    </div>

    <div v-if="wlAlertModal" class="kline-modal" @click.self="wlAlertModal = null">
      <div class="kline-box wl-box wl-alert-box">
        <div class="flex between center mb16">
          <h3 style="margin: 0">
            {{ wlAlertModal.name || wlAlertModal.code }}
            <span class="muted">{{ wlAlertModal.code }}</span>
            <span class="muted" style="font-size: 12px; margin-left: 8px">本机浏览器盯盘 · 页面打开时每 6s 判定</span>
          </h3>
          <button class="ghost" @click="wlAlertModal = null">关闭</button>
        </div>
        <div class="wl-alert-fields">
          <div class="wl-alert-sep">已有条件</div>
          <div v-if="!wlRules.length" class="muted" style="font-size: 12px; padding: 4px 0">
            还没有预警条件，点下面的模板快速添加
          </div>
          <template v-else>
            <div class="wl-group-mode">
              <span class="muted" style="font-size: 11px">多条件组合</span>
              <button class="ghost wl-mini" :class="{ on: wlGroupMode === 'any' }" @click="setWlGroupMode('any')">
                任一满足
              </button>
              <button class="ghost wl-mini" :class="{ on: wlGroupMode === 'and' }" @click="setWlGroupMode('and')">
                全部满足
              </button>
              <span class="muted" style="font-size: 11px">
                {{ wlGroupMode === 'and' ? '所有条件同时满足才提醒（可能很久不触发）' : '任一条件满足就提醒' }}
              </span>
            </div>
            <div class="wl-rule-list">
              <div v-for="r in wlRules" :key="r.id" class="wl-rule" :class="{ off: !r.enabled }">
                <div class="wl-rule-main">
                  <span class="wl-rule-label">{{ ruleLabel(r) }}</span>
                  <span class="muted wl-rule-meta">
                    {{ repeatLabel(r) }}
                    <template v-if="r.last_fired_at"> · 上次 {{ r.last_fired_at.slice(5, 16) }}</template>
                  </span>
                </div>
                <div class="wl-rule-ops">
                  <button class="ghost wl-mini" @click="toggleWlRule(r)">{{ r.enabled ? '停用' : '启用' }}</button>
                  <button class="ghost wl-mini wl-rm" @click="deleteWlRule(r)">删除</button>
                </div>
              </div>
            </div>
            <div class="flex between center" style="gap: 8px">
              <span class="muted" style="font-size: 11px">规则与触发记录只存在这台设备的浏览器</span>
              <button class="ghost wl-mini" @click="clearWlRules">清空该票条件</button>
            </div>
          </template>

          <div class="wl-alert-sep">快速模板</div>
          <div class="wl-template-list">
            <button
              v-for="t in RULE_TEMPLATES"
              :key="t.label"
              class="ghost wl-mini"
              :disabled="wlRuleSaving"
              @click="addWlRule(t.body)"
            >{{ t.label }}</button>
          </div>

          <div class="wl-alert-sep">自定义条件</div>
          <div class="wl-custom-grid">
            <label class="wla-field">
              <span>类型</span>
              <select v-model="wlRuleForm.rule_type" @change="onRuleTypeChange">
                <option v-for="t in RULE_TYPES" :key="t.value" :value="t.value">
                  {{ t.label }}{{ t.unit ? `（${t.unit}）` : '' }}
                </option>
              </select>
            </label>
            <label v-if="ruleTypeMeta(wlRuleForm.rule_type).needThreshold" class="wla-field">
              <span>阈值{{ ruleTypeMeta(wlRuleForm.rule_type).unit ? `（${ruleTypeMeta(wlRuleForm.rule_type).unit}）` : '' }}</span>
              <input v-model.number="wlRuleForm.threshold" type="number" step="0.01" />
            </label>
            <label v-if="ruleTypeMeta(wlRuleForm.rule_type).needPeriod" class="wla-field">
              <span>{{ wlRuleForm.rule_type === 'ma_cross' ? '均线周期' : '统计天数' }}</span>
              <select v-model.number="wlRuleForm.period">
                <option
                  v-for="n in (wlRuleForm.rule_type === 'ma_cross' ? MA_PERIODS : BREAK_PERIODS)"
                  :key="n"
                  :value="n"
                >{{ wlRuleForm.rule_type === 'ma_cross' ? `MA${n}` : `${n} 日` }}</option>
              </select>
            </label>
            <label v-if="wlRuleForm.rule_type === 'ma_cross'" class="wla-field">
              <span>方向</span>
              <select v-model="wlRuleForm.direction">
                <option value="up">上穿</option>
                <option value="down">下穿</option>
                <option value="both">双向</option>
              </select>
            </label>
            <label class="wla-field">
              <span>重复提醒</span>
              <select v-model="wlRuleForm.repeat_mode">
                <option value="rearm">回落重置（推荐）</option>
                <option value="cooldown">冷却后重复</option>
                <option value="once">每天一次</option>
              </select>
            </label>
            <label v-if="wlRuleForm.repeat_mode === 'cooldown'" class="wla-field">
              <span>冷却（分钟）</span>
              <input
                :value="Math.round((wlRuleForm.cooldown_sec ?? 300) / 60)"
                type="number"
                min="1"
                step="1"
                @input="onCooldownInput"
              />
            </label>
          </div>
          <div class="flex between center" style="gap: 8px; margin-top: 8px">
            <span v-if="wlRuleErr" class="down" style="font-size: 11px">{{ wlRuleErr }}</span>
            <div class="flex" style="gap: 6px">
              <button class="ghost wl-mini" @click="runWlScan">立即检测</button>
              <button class="primary" :disabled="wlRuleSaving" @click="addCustomWlRule">
                {{ wlRuleSaving ? '添加中…' : '添加条件' }}
              </button>
            </div>
          </div>
          <div v-if="wlScanNote" class="muted" style="font-size: 11px">{{ wlScanNote }}</div>

          <template v-if="wlRecentEvents.length">
            <div class="wl-alert-sep">最近触发（本机记录）</div>
            <div class="wl-recent">
              <div v-for="e in wlRecentEvents" :key="e.id" class="wl-recent-item">
                <span class="muted">{{ e.fired_at.slice(5, 16) }}</span>
                <span>{{ e.message }}</span>
                <span v-if="e.price != null" class="muted">{{ e.price.toFixed(2) }}</span>
              </div>
            </div>
          </template>

          <p class="muted" style="font-size: 11px; margin-top: 8px">
            判定在浏览器里跑：页面打开时每 6 秒一次，切到后台标签页会被浏览器降到约 1 分钟。
            关闭页面或关掉浏览器就不再提醒；规则、触发记录、提示音、语音播报与桌面通知都由右下角「🔔 预警中心」管理。
            均线与 N 日新高新低用日线接口在本地计算，休市调规则可点「立即检测」。
          </p>
        </div>
      </div>
    </div>

    </template>
    <ZengZhangTing v-else-if="tab === 'zengzt'" />
    <CbVolume v-else-if="tab === 'cbvolume'" />
    <UsMarket v-else-if="tab === 'us'" />
    <CryptoMarket v-else-if="tab === 'crypto'" />
    <Auction v-else @watchlist-changed="loadWatchlist" />
  </div>
</template>

<style scoped>
.clickable-row {
  cursor: pointer;
}
.clickable-row:hover {
  background: var(--bg-soft);
}
.tag-live {
  color: var(--up, #f85149);
  background: color-mix(in srgb, var(--up, #f85149) 15%, transparent);
}
.wl-table {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.wl-head,
.wl-row {
  display: grid;
  grid-template-columns: 24px minmax(150px, 2fr) minmax(110px, 1.4fr) minmax(110px, 1.2fr) 1fr 1fr 1fr 1fr 90px 90px 110px;
  align-items: center;
  gap: 8px;
  padding: 5px 10px;
}
.wl-head {
  font-size: 11px;
  color: var(--muted, #8b949e);
}
.wl-row {
  border-radius: 6px;
  line-height: 1.25;
}
@media (max-width: 768px) {
  .wl-table {
    overflow-x: auto;
    -webkit-overflow-scrolling: touch;
  }
  .wl-head,
  .wl-row {
    min-width: 1080px;
  }
}
.wl-c-name {
  min-width: 0;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.wl-c-num {
  display: flex;
  flex-direction: column;
  line-height: 1.3;
}
.wl-c-high {
  display: flex;
  flex-direction: column;
  line-height: 1.3;
  font-variant-numeric: tabular-nums;
}
.wl-c-chk {
  display: flex;
  align-items: center;
  justify-content: center;
}

.wl-c-date,
.wl-c-since {
  font-size: 12px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}
.wl-c-pct {
  font-size: 12px;
  text-align: center;
  font-variant-numeric: tabular-nums;
}
.wl-c-op {
  display: flex;
  gap: 6px;
  justify-content: flex-end;
}
.wl-name {
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.wl-dot {
  margin: 0 4px;
}
.wl-mini {
  font-size: 11px;
  padding: 2px 8px;
}
.wl-rm {
  color: var(--danger);
  border-color: color-mix(in srgb, var(--danger) 40%, transparent);
}
.hr-delta {
  font-size: 11px;
  padding: 1px 6px;
  border-radius: 4px;
  display: inline-block;
  white-space: nowrap;
}
.hr-up {
  color: var(--up, #f85149);
  background: color-mix(in srgb, var(--up, #f85149) 15%, transparent);
}
.wl-box {
  width: min(520px, 92vw);
  max-width: none;
}
.wl-search-input {
  width: 100%;
  box-sizing: border-box;
  padding: 8px 12px;
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  background: var(--bg-soft, #161b22);
  color: var(--text);
  font-size: 13px;
}
.wl-search-input:focus {
  outline: none;
  border-color: var(--accent, #58a6ff);
}
.wl-search-list {
  max-height: 320px;
  overflow: auto;
  margin-top: 6px;
}
.wl-hit {
  padding: 6px 10px;
}
/* 添加自选弹窗：三页签 + 批量预览 */
.wl-add-box {
  max-height: 86vh;
  overflow: auto;
}
.wl-add-tabs {
  display: flex;
  gap: 6px;
  border-bottom: 1px solid var(--border, #30363d);
  margin-bottom: 14px;
}
.wl-add-tabs button {
  background: transparent;
  border: 0;
  border-bottom: 2px solid transparent;
  color: var(--text-dim);
  padding: 8px 14px;
  font-size: 13px;
  cursor: pointer;
}
.wl-add-tabs button.on {
  color: var(--accent, #58a6ff);
  border-bottom-color: var(--accent, #58a6ff);
  font-weight: 600;
}
.wl-manual-input {
  resize: vertical;
  font-family: inherit;
  line-height: 1.6;
}
.wl-parse-preview {
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  padding: 10px 12px;
  background: var(--bg-soft, #161b22);
}
.wl-parse-list {
  max-height: 180px;
  overflow: auto;
}
.mb8 { margin-bottom: 8px; }
.mt8 { margin-top: 8px; }
.mt12 { margin-top: 12px; }
.mb12 { margin-bottom: 12px; }
.primary {
  background: var(--accent, #58a6ff);
  color: #fff;
  border: 1px solid var(--accent, #58a6ff);
  border-radius: 6px;
  padding: 6px 14px;
  font-size: 12px;
  cursor: pointer;
}
.primary:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.wl-alert-sep {
  font-size: 11px;
  color: var(--accent, #58a6ff);
  border-bottom: 1px solid var(--border, #30363d);
  padding-bottom: 2px;
  margin-top: 2px;
}
.wl-alert-fields {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.wl-group-mode {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px;
}
.wl-group-mode .wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.wla-field {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.wla-field > span {
  font-size: 12px;
  color: var(--muted, #8b949e);
}
.wla-field input,
.wla-field select {
  width: 100%;
  box-sizing: border-box;
  padding: 8px 12px;
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  background: var(--bg-soft, #161b22);
  color: var(--text);
  font-size: 13px;
}
.wla-field input:focus,
.wla-field select:focus {
  outline: none;
  border-color: var(--accent, #58a6ff);
}
.wla-field select:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.wl-select {
  appearance: none;
  padding: 8px 12px;
}
.wl-fired {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--warning);
}

/* ---- 多规则预警弹窗（弹窗本体复用 .kline-box，这里只管内部布局） ---- */
.wl-alert-box {
  max-height: 86vh;
  overflow-y: auto;
}
.wl-rule-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  max-height: 240px;
  overflow-y: auto;
}
.wl-rule {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 7px 9px;
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  background: var(--bg-soft, #161b22);
}
.wl-rule.off {
  opacity: 0.5;
}
.wl-rule-main {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.wl-rule-label {
  font-size: 13px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wl-rule-meta {
  font-size: 11px;
}
.wl-rule-ops {
  display: flex;
  gap: 4px;
  flex: 0 0 auto;
}
.wl-template-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.wl-template-list button {
  cursor: pointer;
}
.wl-template-list button:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}
.wl-custom-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(140px, 1fr));
  gap: 8px;
}
.wl-recent {
  display: flex;
  flex-direction: column;
  gap: 4px;
  max-height: 140px;
  overflow-y: auto;
}
.wl-recent-item {
  display: flex;
  align-items: baseline;
  gap: 8px;
  font-size: 12px;
  padding: 4px 8px;
  border-radius: 6px;
  background: var(--bg-soft, #161b22);
}
.wl-recent-item > :last-child {
  margin-left: auto;
  font-variant-numeric: tabular-nums;
}

.wl-stale {
  padding: 8px 12px;
  margin-bottom: 10px;
  font-size: 13px;
  border: 1px solid color-mix(in srgb, var(--warning) 55%, transparent);
  background: color-mix(in srgb, var(--warning) 12%, transparent);
  color: var(--text);
  border-radius: 8px;
}
@media (max-width: 768px) {
  .wl-alert-box {
    width: 96vw;
    max-height: 90vh;
  }
  .wl-custom-grid {
    grid-template-columns: 1fr;
  }
}

.main-tabs {
  display: flex;
  gap: 6px;
  border-bottom: 1px solid var(--border);
  padding-bottom: 8px;
  overflow-x: auto;
  -webkit-overflow-scrolling: touch;
  scrollbar-width: thin;
}
.main-tabs button {
  flex: 0 0 auto;
  white-space: nowrap;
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

.wl-layout {
  display: grid;
  grid-template-columns: 240px 1fr;
  gap: 12px;
  align-items: start;
}

.wl-sidebar {
  padding: 10px;
}

.wl-sidebar-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 8px;
  font-weight: 600;
}

.wl-group-create {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-bottom: 8px;
}

.wl-group-input {
  width: 100%;
  box-sizing: border-box;
  padding: 6px 8px;
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  background: var(--bg-soft, #161b22);
  color: var(--text);
  font-size: 12px;
}

.wl-group-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.wl-group-section-title {
  font-size: 11px;
  padding: 6px 4px 2px 4px;
}

.wl-group-actions {
  position: absolute;
  right: 4px;
  top: 4px;
  display: flex;
  align-items: center;
  gap: 2px;
  opacity: 0.4;
}

.wl-group-item:hover .wl-group-actions {
  opacity: 1;
}

.wl-icon-btn {
  border: none;
  background: transparent;
  color: var(--muted);
  cursor: pointer;
  padding: 0 4px;
  font-size: 12px;
  line-height: 1;
}

.wl-icon-btn:hover {
  color: var(--text);
}

.wl-icon-btn.wl-rm:hover {
  color: var(--danger);
}

.wl-group-item {
  padding: 6px 8px 16px 8px;
  border-radius: 6px;
  cursor: pointer;
  border: 1px solid transparent;
  position: relative;
  min-height: 42px;
}

.wl-group-item:hover {
  background: var(--bg-soft);
}

.wl-group-item.active {
  border-color: var(--accent, #58a6ff);
  background: color-mix(in srgb, var(--accent, #58a6ff) 12%, transparent);
}

.wl-group-row {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  min-height: 20px;
}

.wl-group-name {
  font-size: 13px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.wl-group-meta {
  position: absolute;
  right: 6px;
  bottom: 4px;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
}

.wl-group-edit {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.wl-group-more {
  position: relative;
}

.wl-group-more summary {
  list-style: none;
}

.wl-group-more summary::-webkit-details-marker {
  display: none;
}

.wl-more {
  font-size: 12px;
  color: var(--muted);
  cursor: pointer;
  padding: 0 4px;
}

.wl-group-menu {
  position: absolute;
  right: 0;
  top: 120%;
  display: flex;
  flex-direction: column;
  gap: 4px;
  background: var(--bg-card);
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  padding: 6px;
  z-index: 20;
  min-width: 100px;
}

.wl-group-total {
  margin-top: 6px;
  padding-top: 6px;
  border-top: 1px solid var(--border, #30363d);
}

.wl-main {
  min-width: 0;
}

.wl-add-group {
  position: relative;
}

.wl-add-group summary {
  list-style: none;
  cursor: pointer;
}

.wl-add-group summary::-webkit-details-marker {
  display: none;
}

.wl-add-group-menu {
  position: absolute;
  right: 0;
  top: 120%;
  display: flex;
  flex-direction: column;
  gap: 4px;
  background: var(--bg-card);
  border: 1px solid var(--border, #30363d);
  border-radius: 6px;
  padding: 6px;
  z-index: 10;
  min-width: 120px;
}

.wl-action-menu {
  position: relative;
}

.wl-action-menu summary {
  list-style: none;
}

.wl-action-menu summary::-webkit-details-marker {
  display: none;
}

.wl-action-menu-list {
  position: absolute;
  right: 0;
  top: 120%;
  display: flex;
  flex-direction: column;
  gap: 2px;
  background: var(--bg-card);
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  padding: 6px;
  z-index: 30;
  min-width: 140px;
  box-shadow: 0 10px 30px rgba(0,0,0,0.4);
}

.wl-action-sep {
  height: 1px;
  background: var(--border, #30363d);
  margin: 4px 0;
}

.wl-quick-add {
  margin-top: 12px;
  padding: 10px 12px;
  border: 1px dashed var(--border, #30363d);
  border-radius: 8px;
  background: color-mix(in srgb, var(--bg-soft) 40%, transparent);
}

.wl-quick-list {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.wl-batch-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
  padding: 8px 10px;
  margin-bottom: 8px;
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  background: color-mix(in srgb, var(--accent, #58a6ff) 8%, transparent);
}

.wl-batch-select {
  padding: 4px 8px;
  border-radius: 6px;
  border: 1px solid var(--border, #30363d);
  background: var(--bg-soft, #161b22);
  color: var(--text);
  font-size: 12px;
}

@media (max-width: 900px) {
  .wl-layout {
    grid-template-columns: 1fr;
  }
}
</style>