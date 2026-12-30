<script setup lang="ts">
/**
 * 每日报告：浏览 stock-report/ 下的复盘 Markdown。
 *
 * 交互约定：
 * - 左栏分两段：「最近 N 个交易日」平铺（不折叠）+「归档」段（年层 + 按月折叠）。
 *   **归档段必须排除最近 N 天**，否则同一天会出现两行、active 高亮重复。
 * - 年层**按需启用**：只有 ≥2 个年份才渲染年节点（只有一年时年节点是纯噪声）。
 *   年折叠时它的月节点**根本不进 DOM**，不是 v-show 藏起来。
 * - 折叠默认只展开当前选中日期所在年 + 所在月，其余折叠；状态存 localStorage。
 *   切日期（← / →、搜索命中、URL 直达）时自动展开目标年和月，并把该行滚进左栏可视区。
 * - 带筛选框 + 全文检索（≥2 字触发服务端搜索）；搜索时强制全展开、隐藏最近段。
 * - 右栏是当天多份报告的 tab（涨停情绪 / 5% 强标 / 龙头战法），
 *   正文右侧在大屏上额外给一份 TOC。
 * - 选中状态写进 query（?date=&name=），可直接分享/收藏某一份报告；
 *   浏览器前进后退也能正确还原。
 * - 键盘 ← / → 切换上/下一交易日。
 *
 * 安全说明：`v-html` 渲染的是本仓库 `stock-report/` 里我们自己写的
 * 报告文件（仅管理员可访问），不接受任意外部输入，故不额外挂 sanitizer。
 */
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { marked } from 'marked'
import { api, type ReportCompleteness, type ReportContent, type ReportDay, type ReportFile, type ReportIncompleteDay, type ReportMissingDay, type ReportSearchHit } from '../api'

marked.setOptions({ gfm: true, breaks: false })

const route = useRoute()
const router = useRouter()

const days = ref<ReportDay[]>([])
const totalReports = ref(0)
const listLoading = ref(false)
const listErr = ref('')
// 缺报提示：复盘是人工写的，漏一天页面只是「跳过了那天」，看不出来
const missing = ref<ReportMissingDay[]>([])
const incomplete = ref<ReportIncompleteDay[]>([])
const completeness = ref<ReportCompleteness | null>(null)

const activeDate = ref('')
const reports = ref<ReportFile[]>([])
const activeName = ref('')
const content = ref<ReportContent | null>(null)
const loading = ref(false)
const err = ref('')

const q = ref('')
const hits = ref<ReportSearchHit[]>([])
const searchTotal = ref(0)
const searching = ref(false)
/**
 * 全文命中的日期 → 该日期命中份数。
 * 与 `hits` 分开存：`hits` 只回前 30 条（给检索结果列表用），
 * 而左栏「按日期筛选」需要**完整**日期集合，否则搜「跌停」时
 * 只有前 30 条覆盖到的日期出现在日期段里。
 */
const hitDates = ref<Record<string, number>>({})

const collapsed = ref<Set<string>>(new Set())
const bodyEl = ref<HTMLElement | null>(null)
const railListEl = ref<HTMLElement | null>(null)

const COLLAPSE_KEY = 'ffs-report-collapsed'
/** 左栏顶部平铺的「最近 N 个交易日」，归档段从第 N+1 天开始，两段不重叠 */
const RECENT_N = 10
/** 折叠状态只在首屏初始化一次；不放在 setup 顶层算，因为依赖 activeDate */
let collapseInited = false

const docHeadEl = ref<HTMLElement | null>(null)
const toc = ref<{ id: string; text: string; level: number }[]>([])
const showSource = ref(false)
const toast = ref('')

const fontSize = ref(Number(localStorage.getItem('ffs-report-font') || 15))

let requestSeq = 0
let searchTimer: ReturnType<typeof setTimeout> | null = null
let toastTimer: ReturnType<typeof setTimeout> | null = null

/* ---------------- 日期 / 报告加载 ---------------- */

/** 有输入就走筛选模式：强制全展开、隐藏「最近 N 天」段 */
const searchMode = computed(() => q.value.trim().length > 0)

/**
 * 日期段的筛选：本地能判的（日期本身、策略名/标题）**或**全文检索命中的日期。
 *
 * 全文那一路必须并进来，否则搜「跌停」时正文命中 74 条躺在检索区、
 * 而下面「按日期筛选」段是空的，看着像功能坏了。
 */
const filteredDays = computed(() => {
  const kw = q.value.trim().toLowerCase()
  if (!kw) return days.value
  return days.value.filter(
    (d) =>
      d.date.includes(kw) ||
      hitDates.value[d.date] != null ||
      d.kinds.some(
        (k) =>
          k.label.toLowerCase().includes(kw) ||
          k.title.toLowerCase().includes(kw) ||
          k.name.toLowerCase().includes(kw),
      ),
  )
})

const recentDays = computed(() => (searchMode.value ? [] : days.value.slice(0, RECENT_N)))

/** 按月分组。归档段排除最近 N 天（`days` 已按日期倒序） */
const groups = computed(() => {
  const source = searchMode.value ? filteredDays.value : days.value.slice(RECENT_N)
  const map = new Map<string, ReportDay[]>()
  for (const d of source) {
    const key = d.date.slice(0, 7)
    const arr = map.get(key)
    if (arr) arr.push(d)
    else map.set(key, [d])
  }
  return [...map.entries()].map(([key, list]) => ({
    key,
    days: list,
    count: list.reduce((n, d) => n + d.count, 0),
  }))
})

const monthKeys = computed(() => {
  const keys = new Set<string>()
  for (const d of days.value) keys.add(d.date.slice(0, 7))
  return [...keys]
})

/** 后端 missing 只覆盖最近 7 个交易日，用于月头挂警示点（不是全月审计） */
const missingByMonth = computed(() => {
  const out: Record<string, string[]> = {}
  for (const m of missing.value) {
    const key = m.date.slice(0, 7)
    if (out[key]) out[key].push(m.date)
    else out[key] = [m.date]
  }
  return out
})

/** 出现过的年份（`days` 已倒序，故天然新→旧且不重复） */
const yearKeys = computed(() => {
  const keys: string[] = []
  for (const d of days.value) {
    const y = d.date.slice(0, 4)
    if (keys[keys.length - 1] !== y) keys.push(y)
  }
  return keys
})

/**
 * 年层**按需启用**：只有 ≥2 个年份才渲染年节点。
 * 只有一年数据时，年节点是纯噪声（每个月的标签里本来就带年份），
 * 而且会白白多一层点击才能看到月份。
 */
const yearMode = computed(() => yearKeys.value.length >= 2)

interface RailSection {
  key: string
  kind: 'recent' | 'year' | 'month'
  label: string
  days: ReportDay[]
  /** 报告份数 */
  count: number
  /** 交易天数（year 段 = 该年归档天数合计） */
  dayCount: number
  /** 月份数（只有 year 段有值） */
  monthCount: number
  /** 该段是否是归档段的第一个（用于渲染「归档」小标题） */
  first: boolean
  /** 月份是否挂在年节点下面（缩进 + 去掉重复年份） */
  nested: boolean
}

/**
 * 左栏渲染用的扁平段列表：recent 段 + （年节点 +）按月段，一个 v-for 渲染完。
 *
 * 折叠中的年**不会把它的月节点塞进列表**——不是靠 v-show 藏起来。
 * 这样 3 年数据、12 个月全折叠时，DOM 里只有 3 个年按钮，
 * 而不是 36 个月按钮 + 700 多个日期按钮。
 */
const sections = computed(() => {
  const out: RailSection[] = []
  if (recentDays.value.length) {
    out.push({
      key: '__recent',
      kind: 'recent',
      label: `最近 ${recentDays.value.length} 个交易日`,
      days: recentDays.value,
      count: recentDays.value.reduce((n, d) => n + d.count, 0),
      dayCount: recentDays.value.length,
      monthCount: 0,
      first: false,
      nested: false,
    })
  }

  let firstArchive = true
  const pushMonth = (key: string, list: ReportDay[], count: number, nested: boolean) => {
    out.push({
      key,
      // 单年模式标签带年份；年层模式下年份由父节点表达，月份只写「10 月」
      label: nested ? `${key.slice(5, 7)} 月` : `${key.replace('-', ' 年 ')} 月`,
      kind: 'month',
      days: list,
      count,
      dayCount: list.length,
      monthCount: 0,
      first: firstArchive,
      nested,
    })
    firstArchive = false
  }

  if (!yearMode.value) {
    for (const g of groups.value) pushMonth(g.key, g.days, g.count, false)
    return out
  }

  // 年层模式：先按年聚合月分组，年折叠时整段月节点都不进列表
  const byYear = new Map<string, { key: string; days: ReportDay[]; count: number }[]>()
  for (const g of groups.value) {
    const y = g.key.slice(0, 4)
    const arr = byYear.get(y)
    if (arr) arr.push(g)
    else byYear.set(y, [g])
  }
  for (const [year, months] of byYear) {
    out.push({
      key: year,
      kind: 'year',
      label: `${year} 年`,
      days: [],
      count: months.reduce((n, g) => n + g.count, 0),
      dayCount: months.reduce((n, g) => n + g.days.length, 0),
      monthCount: months.length,
      first: firstArchive,
      nested: false,
    })
    firstArchive = false
    if (isCollapsed(year)) continue
    for (const g of months) pushMonth(g.key, g.days, g.count, true)
  }
  return out
})

function isCollapsed(key: string) {
  return !searchMode.value && collapsed.value.has(key)
}

function readCollapsed(): string[] | null {
  try {
    const raw = localStorage.getItem(COLLAPSE_KEY)
    if (!raw) return null
    const arr = JSON.parse(raw)
    return Array.isArray(arr) ? arr.filter((x): x is string => typeof x === 'string') : null
  } catch {
    return null
  }
}

function persistCollapsed() {
  try {
    localStorage.setItem(COLLAPSE_KEY, JSON.stringify([...collapsed.value]))
  } catch {
    /* 隐私模式下写不进去就算了，不影响功能 */
  }
}

/**
 * 目标月（以及它所在的年）必须展开，否则切日期后左栏看不到选中行。
 * 年层模式下只展开月不展开年，日期行仍然不在 DOM 里。
 */
function ensureMonthOpen(date: string) {
  const month = date.slice(0, 7)
  const year = date.slice(0, 4)
  if (!month) return
  const next = new Set(collapsed.value)
  // Set.delete 返回「是否真的删掉了」，用它判断要不要落盘
  const changed = [next.delete(month), yearMode.value && next.delete(year)].some(Boolean)
  if (!changed) return
  collapsed.value = next
  // 同步落盘：否则 UI 已展开而 localStorage 仍记着「折叠」，
  // 下次刷新会莫名其妙地又折回去（用户刚手动展开过的月尤其明显）
  persistCollapsed()
}

/**
 * 只在首屏初始化一次：无存档 → 只展开当前月（年层模式下还有当前年）；
 * 有存档 → 沿用，但仍保证当前月与当前年展开。
 */
function initCollapsedOnce() {
  if (collapseInited) return
  collapseInited = true
  const activeMonth = activeDate.value.slice(0, 7)
  const activeYear = activeDate.value.slice(0, 4)
  const saved = readCollapsed()
  const next = saved
    ? new Set(saved)
    : new Set(monthKeys.value.filter((k) => k !== activeMonth))
  if (yearMode.value) {
    // 存档里一个年 key 都没有 → 说明是年层上线前存的旧状态（或从没点过年节点），
    // 此时按默认规则补一遍，免得 3 个年份全部展开、36 个月头一次铺满左栏
    if (!yearKeys.value.some((y) => next.has(y))) {
      for (const y of yearKeys.value) if (y !== activeYear) next.add(y)
    }
  }
  collapsed.value = next
  if (activeDate.value) ensureMonthOpen(activeDate.value)
  persistCollapsed()
}

/** 年节点与月节点共用：key 是 `YYYY` 或 `YYYY-MM`，两种形态不会撞 */
function toggleSection(key: string) {
  const next = new Set(collapsed.value)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  collapsed.value = next
  persistCollapsed()
}

/**
 * 把选中行滚进左栏可视区。**不用 `scrollIntoView`**：`.main` 有
 * `overflow-x: hidden`，它会被当成最近的「可滚动祖先」而滚错容器
 * （同 `jumpTo` 的注释）。这里直接算 rect 差值改 `.rail-list` 的 scrollTop，
 * 只影响左栏，不会带动整页。也不用 `behavior: 'smooth'`：后台标签页 rAF
 * 被节流时会卡住不动。
 */
async function scrollActiveIntoView() {
  await nextTick()
  const box = railListEl.value
  if (!box || !activeDate.value) return
  const row = box.querySelector<HTMLElement>(`.day-row[data-date="${activeDate.value}"]`)
  if (!row) return
  const boxRect = box.getBoundingClientRect()
  const rowRect = row.getBoundingClientRect()
  if (rowRect.top >= boxRect.top && rowRect.bottom <= boxRect.bottom) return
  box.scrollTop += rowRect.top - boxRect.top - 24
}


const WEEK = ['周日', '周一', '周二', '周三', '周四', '周五', '周六']

function weekday(date: string) {
  const d = new Date(`${date}T00:00:00`)
  return Number.isNaN(d.getTime()) ? '' : WEEK[d.getDay()]
}

const dayIndex = computed(() => days.value.findIndex((d) => d.date === activeDate.value))
const olderDay = computed(() => (dayIndex.value >= 0 ? days.value[dayIndex.value + 1] : undefined))
const newerDay = computed(() =>
  dayIndex.value > 0 ? days.value[dayIndex.value - 1] : undefined,
)

function syncQuery() {
  const query: Record<string, string> = { ...(route.query as Record<string, string>) }
  if (activeDate.value) query.date = activeDate.value
  else delete query.date
  if (activeName.value) query.name = activeName.value
  else delete query.name
  if (query.date !== route.query.date || query.name !== route.query.name) {
    router.replace({ query })
  }
}

async function loadContent(date: string, name: string, seq: number) {
  toc.value = []
  content.value = null
  try {
    const r = await api.reportContent(date, name)
    if (seq !== requestSeq) return
    content.value = r
    await nextTick()
    buildToc()
  } catch (e: any) {
    if (seq === requestSeq) err.value = e?.message || '报告加载失败'
  }
}

async function selectReport(name: string) {
  if (!reports.value.some((r) => r.name === name)) {
    if (activeDate.value) selectDate(activeDate.value, name)
    return
  }
  activeName.value = name
  const seq = ++requestSeq
  loading.value = true
  err.value = ''
  try {
    await loadContent(activeDate.value, name, seq)
    if (seq === requestSeq) syncQuery()
  } finally {
    if (seq === requestSeq) loading.value = false
  }
}

async function selectDate(date: string, name?: string, scrollTop = true) {
  activeDate.value = date
  ensureMonthOpen(date)
  activeName.value = ''
  reports.value = []
  content.value = null
  toc.value = []
  err.value = ''
  const seq = ++requestSeq
  loading.value = true
  if (scrollTop) {
    // 移动端左栏在正文上方，滚到顶只会看到日期列表，得直接定位到报告头。
    if (window.innerWidth <= 900) {
      const el = docHeadEl.value
      if (el) window.scrollTo({ top: el.getBoundingClientRect().top + window.scrollY - 12 })
    } else {
      window.scrollTo({ top: 0 })
    }
  }
  try {
    const r = await api.reportsDay(date)
    if (seq !== requestSeq) return
    reports.value = r.reports
    const target = (name && r.reports.find((x) => x.name === name)) || r.reports[0]
    activeName.value = target?.name || ''
    if (target) await loadContent(date, target.name, seq)
    if (seq === requestSeq) {
      syncQuery()
      scrollActiveIntoView()
    }
  } catch (e: any) {
    if (seq === requestSeq) err.value = e?.message || '报告列表加载失败'
  } finally {
    if (seq === requestSeq) loading.value = false
  }
}

async function loadDays() {
  listLoading.value = true
  listErr.value = ''
  try {
    const r = await api.reportsDays()
    days.value = r.days
    totalReports.value = r.total_reports
    missing.value = r.missing || []
    incomplete.value = r.incomplete || []
    completeness.value = r.completeness || null
    const wantDate = typeof route.query.date === 'string' ? route.query.date : ''
    const wantName = typeof route.query.name === 'string' ? route.query.name : ''
    if (wantDate && r.days.some((d) => d.date === wantDate)) {
      await selectDate(wantDate, wantName || undefined, false)
    } else if (r.latest) {
      await selectDate(r.latest, undefined, false)
    }
    // 折叠状态依赖 activeDate，必须在首次 selectDate 之后初始化
    initCollapsedOnce()
    scrollActiveIntoView()
  } catch (e: any) {
    listErr.value = e?.message || '报告目录加载失败'
  } finally {
    listLoading.value = false
  }
}

function goOlder() {
  if (olderDay.value) selectDate(olderDay.value.date)
}

function goNewer() {
  if (newerDay.value) selectDate(newerDay.value.date)
}

/* ---------------- Markdown 渲染 ---------------- */

const html = computed(() => {
  if (!content.value) return ''
  return marked.parse(content.value.content, { async: false }) as string
})

/**
 * 渲染后处理：给标题挂 id（TOC 锚点）、给表格套横向滚动容器、
 * 外链统一新窗口打开。必须在 `v-html` 更新后的 nextTick 里跑。
 */
function buildToc() {
  const el = bodyEl.value
  if (!el) return
  const heads = Array.from(el.querySelectorAll<HTMLElement>('h1, h2, h3'))
  toc.value = heads
    .filter((h) => (h.textContent || '').trim().length > 0)
    .map((h, i) => {
      const id = `rep-h-${i}`
      h.id = id
      return { id, text: (h.textContent || '').trim(), level: Number(h.tagName[1]) }
    })
  el.querySelectorAll('table').forEach((table) => {
    if (table.parentElement?.classList.contains('table-wrap')) return
    const wrap = document.createElement('div')
    wrap.className = 'table-wrap'
    table.parentNode?.insertBefore(wrap, table)
    wrap.appendChild(table)
  })
  el.querySelectorAll('a[href]').forEach((a) => {
    a.setAttribute('target', '_blank')
    a.setAttribute('rel', 'noopener noreferrer')
  })
}

/**
 * 用 `window.scrollTo` 而不是 `scrollIntoView`：`.main` 有 `overflow-x: hidden`，
 * 该属性会让 `.main` 变成最近的「可滚动祖先」，`scrollIntoView` 可能滚错容器。
 * 偏移量里减掉吸顶标题栏的高度。**不用 `behavior: 'smooth'`**：headless /
 * 后台标签页里 rAF 被节流，平滑滚动会一直停在原地（实测 scrollY 恒为 0），
 * 文档目录跳转用瞬时定位更稳。
 */
async function jumpTo(id: string) {
  await nextTick()
  const el = document.getElementById(id)
  if (!el) return
  window.scrollTo({ top: Math.max(0, el.getBoundingClientRect().top + window.scrollY - 84) })
}

/* ---------------- 全文检索 ---------------- */

watch(q, (raw) => {
  if (searchTimer) clearTimeout(searchTimer)
  const kw = raw.trim()
  if (kw.length < 2) {
    hits.value = []
    searchTotal.value = 0
    hitDates.value = {}
    searching.value = false
    return
  }
  searching.value = true
  searchTimer = setTimeout(async () => {
    try {
      const r = await api.reportsSearch(kw)
      if (q.value.trim() !== kw) return
      hits.value = r.items
      searchTotal.value = r.total
      hitDates.value = r.date_hits || {}
    } catch {
      if (q.value.trim() === kw) {
        hits.value = []
        searchTotal.value = 0
        hitDates.value = {}
      }
    } finally {
      if (q.value.trim() === kw) searching.value = false
    }
  }, 320)
})

function openHit(hit: ReportSearchHit) {
  selectDate(hit.date, hit.name)
}

/* ---------------- 阅读设置 / 小工具 ---------------- */

function setFont(delta: number) {
  fontSize.value = Math.min(19, Math.max(13, fontSize.value + delta))
  localStorage.setItem('ffs-report-font', String(fontSize.value))
}

async function copyLink() {
  try {
    await navigator.clipboard.writeText(window.location.href)
    flash('链接已复制')
  } catch {
    flash('复制失败，请手动复制地址栏')
  }
}

function flash(text: string) {
  toast.value = text
  if (toastTimer) clearTimeout(toastTimer)
  toastTimer = setTimeout(() => (toast.value = ''), 1800)
}

function fmtSize(n: number) {
  if (!n) return '—'
  return n >= 1024 ? `${(n / 1024).toFixed(1)} KB` : `${n} B`
}

function onKey(e: KeyboardEvent) {
  const t = e.target as HTMLElement | null
  if (t && ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName)) return
  if (e.metaKey || e.ctrlKey || e.altKey) return
  if (e.key === 'ArrowLeft') {
    e.preventDefault()
    goOlder()
  } else if (e.key === 'ArrowRight') {
    e.preventDefault()
    goNewer()
  }
}

/* ---------------- 生命周期 ---------------- */

watch(
  () => [route.query.date, route.query.name] as const,
  ([date, name]) => {
    if (typeof date !== 'string' || !date) return
    if (date !== activeDate.value) {
      selectDate(date, typeof name === 'string' ? name : undefined, false)
    } else if (typeof name === 'string' && name && name !== activeName.value) {
      selectReport(name)
    }
  },
)

// 「源码」切回渲染时 DOM 是重建的，标题 id / 表格容器都要重新处理一遍。
watch(showSource, (src) => {
  if (!src) nextTick(buildToc)
})

// 退出搜索（清空输入）后「最近 N 天」段重新出现，整列 DOM 结构变了，
// 选中行会被顶出可视区，必须重新滚一次
watch(searchMode, (on) => {
  if (!on) scrollActiveIntoView()
})

onMounted(() => {
  loadDays()
  window.addEventListener('keydown', onKey)
})

onUnmounted(() => {
  window.removeEventListener('keydown', onKey)
  if (searchTimer) clearTimeout(searchTimer)
  if (toastTimer) clearTimeout(toastTimer)
})
</script>

<template>
  <div class="reports-page">
    <h1 class="page-title">每日报告</h1>
    <div class="page-sub">收盘复盘归档 · 涨停情绪 / 5% 强标 / 龙头战法</div>

    <div v-if="missing.length || incomplete.length || completeness" class="miss-banner">
      <span class="miss-icon">⚠</span>
      <div class="miss-body">
        <b>
          有 {{ missing.length }} 个交易日没有复盘报告<template v-if="incomplete.length">，{{ incomplete.length }} 个交易日报告不完整</template>
        </b>
        <div v-if="completeness" class="miss-hint">
          历史完整度：{{ completeness.start }} ~ {{ completeness.end }}，应有 {{ completeness.expected_days }} 个交易日，
          已覆盖 {{ completeness.covered_days }} 天（完整 {{ completeness.complete_days }} 天、残缺 {{ completeness.incomplete_days }} 天），
          缺失 {{ completeness.missing_days }} 天。
        </div>
        <div v-if="missing.length" class="miss-days">
          <span v-for="m in missing" :key="m.date" class="miss-day" :title="m.dir">
            {{ m.date }} <span class="miss-wd">{{ m.weekday }}</span>
          </span>
        </div>
        <div v-if="incomplete.length" class="miss-days">
          <span v-for="m in incomplete" :key="m.date" class="miss-day" :title="m.dir">
            {{ m.date }} <span class="miss-wd">{{ m.weekday }} 缺{{ m.missing_kinds.map(k => k.label).join('/') }}</span>
          </span>
        </div>
        <div v-if="missing.length" class="miss-hint">
          报告按 <code>{{ missing[0].dir }}</code> 归档，补齐后提交（或放到容器的 stock-report 目录）再刷新本页。
        </div>
      </div>
    </div>
    <div class="rep-layout">
      <!-- 左栏：日期 + 检索 -->
      <aside class="panel rail">
        <div class="rail-search">
          <span class="rail-search-icon">⌕</span>
          <input
            v-model="q"
            type="search"
            placeholder="筛选日期 / 全文检索"
            aria-label="筛选日期或全文检索"
          />
          <button v-if="q" class="rail-clear" title="清空" @click="q = ''">×</button>
        </div>
        <div class="rail-stats">
          <span>{{ days.length }} 个交易日</span>
          <span class="dot-sep">·</span>
          <span>{{ totalReports }} 份报告</span>
        </div>

        <div v-if="listErr" class="down rail-msg">{{ listErr }}</div>
        <div v-else-if="listLoading && !days.length" class="muted rail-msg">加载中…</div>

        <div ref="railListEl" class="rail-list">
          <!-- 全文检索结果 -->
          <div v-if="q.trim().length >= 2" class="search-block">
            <div class="search-head">
              <span>全文命中</span>
              <b v-if="!searching">{{ searchTotal }}</b>
              <span v-else class="muted">检索中…</span>
            </div>
            <div class="hit-list">
              <button
                v-for="hit in hits"
                :key="hit.date + hit.name"
                class="hit-row"
                :class="{ active: hit.date === activeDate && hit.name === activeName }"
                @click="openHit(hit)"
              >
                <span class="hit-meta">
                  <span class="hit-date">{{ hit.date.slice(5) }}</span>
                  <span class="kind-pill" :class="`kind-${hit.kind}`">{{ hit.kind_label }}</span>
                </span>
                <span class="hit-title">{{ hit.title }}</span>
                <span class="hit-snippet">{{ hit.snippet }}</span>
              </button>
            </div>
            <div v-if="!searching && !hits.length" class="muted rail-msg">没有匹配内容</div>
            <div class="search-divider">按日期筛选</div>
          </div>

          <!-- 最近 N 个交易日（平铺）+ 归档段（年层按需 + 按月折叠） -->
          <template v-for="s in sections" :key="s.key">
            <div v-if="s.first && !searchMode && recentDays.length" class="archive-head">归档</div>

            <!-- 年节点：只在 ≥2 个年份时出现；折叠时它的月节点根本不进列表 -->
            <button
              v-if="s.kind === 'year'"
              class="year-row"
              @click="toggleSection(s.key)"
            >
              <span class="month-chev">{{ isCollapsed(s.key) ? '▸' : '▾' }}</span>
              <span class="month-label">{{ s.label }}</span>
              <span class="month-meta"
                >{{ s.monthCount }}个月 · {{ s.dayCount }}天 · {{ s.count }}份</span
              >
            </button>

            <button
              v-else-if="s.kind === 'month'"
              class="month-row"
              :class="{ nested: s.nested }"
              @click="toggleSection(s.key)"
            >
              <span class="month-chev">{{ isCollapsed(s.key) ? '▸' : '▾' }}</span>
              <span class="month-label">{{ s.label }}</span>
              <span class="month-meta">{{ s.dayCount }}天 · {{ s.count }}份</span>
              <span
                v-if="missingByMonth[s.key]"
                class="month-warn"
                :title="`${missingByMonth[s.key].join('、')} 缺报告`"
                >⚠</span
              >
            </button>

            <div v-else class="recent-head">
              <span class="recent-label">{{ s.label }}</span>
              <span class="month-count">{{ s.count }}</span>
            </div>

            <div v-if="s.kind !== 'year' && (s.kind === 'recent' || !isCollapsed(s.key))">
              <button
                v-for="d in s.days"
                :key="d.date"
                class="day-row"
                :class="{ active: d.date === activeDate, nested: s.nested }"
                :data-date="d.date"
                @click="selectDate(d.date)"
              >
                <span class="day-date">{{ d.date.slice(5) }}</span>
                <span class="day-week">{{ weekday(d.date) }}</span>
                <span v-if="searchMode && hitDates[d.date]" class="day-hit"
                  >{{ hitDates[d.date] }}份</span
                >
                <span class="day-kinds">
                  <i
                    v-for="k in d.kinds"
                    :key="k.name"
                    :class="`kind-dot kind-${k.kind}`"
                    :title="k.label"
                  ></i>
                </span>
              </button>
            </div>
          </template>

          <div v-if="!listLoading && !sections.length" class="muted rail-msg">没有匹配的日期</div>
        </div>
      </aside>

      <!-- 右栏：报告正文 -->
      <section class="doc-col">
        <div v-if="err" class="panel doc-error down">{{ err }}</div>

        <div ref="docHeadEl" class="doc-head">
          <div class="doc-head-top">
            <div class="doc-date">
              <template v-if="activeDate">
                <b>{{ activeDate }}</b>
                <span class="muted">{{ weekday(activeDate) }}</span>
                <span v-if="reports.length" class="muted">· {{ reports.length }} 份</span>
              </template>
              <span v-else class="muted">选择左侧日期查看报告</span>
            </div>
            <div class="doc-tools">
              <button class="ghost tool-btn" :disabled="!olderDay" :title="olderDay ? `上一交易日 ${olderDay.date}` : '没有更早的报告'" @click="goOlder">← 上一日</button>
              <button class="ghost tool-btn" :disabled="!newerDay" :title="newerDay ? `下一交易日 ${newerDay.date}` : '已经是最新'" @click="goNewer">下一日 →</button>
              <span class="tool-sep"></span>
              <button class="ghost tool-btn" title="缩小字号" @click="setFont(-1)">A−</button>
              <button class="ghost tool-btn" title="放大字号" @click="setFont(1)">A+</button>
              <button class="ghost tool-btn" :class="{ on: showSource }" title="切换源码/渲染" @click="showSource = !showSource">{{ showSource ? '渲染' : '源码' }}</button>
              <button class="ghost tool-btn" title="复制当前报告链接" @click="copyLink">复制链接</button>
            </div>
          </div>

          <div v-if="reports.length" class="doc-tabs">
            <button
              v-for="r in reports"
              :key="r.name"
              class="doc-tab"
              :class="[{ active: r.name === activeName }, `kind-${r.kind}`]"
              :title="r.name"
              @click="selectReport(r.name)"
            >
              <span class="doc-tab-label">{{ r.kind_label }}</span>
              <span class="doc-tab-time">{{ r.generated_at.slice(5) }}</span>
            </button>
          </div>
        </div>

        <div v-if="loading && !content" class="panel doc-loading muted">加载中…</div>

        <div v-if="content" class="doc-grid" :class="{ 'has-toc': toc.length > 1 }">
          <article class="panel doc-card">
            <header class="doc-meta">
              <h2 class="doc-title">{{ content.title }}</h2>
              <div class="doc-meta-line">
                <span class="kind-pill" :class="`kind-${content.kind}`">{{ content.kind_label }}</span>
                <span class="muted">生成于 {{ content.generated_at }}</span>
                <span class="muted">{{ content.chars.toLocaleString() }} 字</span>
                <span class="muted">{{ content.lines }} 行</span>
                <span class="muted">{{ fmtSize(content.size) }}</span>
                <span class="muted doc-file" :title="content.name">{{ content.name }}</span>
              </div>
            </header>

            <pre v-if="showSource" class="doc-source">{{ content.content }}</pre>
            <div v-else ref="bodyEl" class="md-body" :style="{ fontSize: `${fontSize}px` }" v-html="html"></div>
          </article>

          <nav v-if="toc.length > 1" class="toc-card" aria-label="目录">
            <div class="toc-head">目录</div>
            <button
              v-for="item in toc"
              :key="item.id"
              class="toc-item"
              :class="{ sub: item.level >= 3 }"
              :title="item.text"
              @click="jumpTo(item.id)"
            >
              {{ item.text }}
            </button>
          </nav>
        </div>

        <div v-else-if="!loading && !err && activeDate" class="panel muted doc-loading">当天没有可展示的报告</div>
        <div v-else-if="!activeDate && !listLoading" class="panel muted doc-loading">
          {{ listErr ? '' : 'stock-report 目录下还没有报告' }}
        </div>
      </section>
    </div>

    <transition name="fade">
      <div v-if="toast" class="rep-toast">{{ toast }}</div>
    </transition>
  </div>
</template>

<style scoped>
/* 缺报提示：默认收起在页面顶部，只有真的缺日期才出现 */
.miss-banner {
  display: flex;
  gap: 10px;
  align-items: flex-start;
  margin-bottom: 14px;
  padding: 10px 14px;
  border: 1px solid var(--gold, #d29922);
  border-left-width: 3px;
  border-radius: 8px;
  background: color-mix(in srgb, var(--gold, #d29922) 10%, transparent);
  font-size: 13px;
}
.miss-icon {
  color: var(--gold, #d29922);
  font-size: 15px;
  line-height: 1.3;
}
.miss-body {
  min-width: 0;
}
.miss-days {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin: 6px 0;
}
.miss-day {
  padding: 1px 8px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--gold, #d29922) 18%, transparent);
  color: var(--gold, #d29922);
  font-variant-numeric: tabular-nums;
  font-size: 12px;
}
.miss-wd {
  opacity: 0.75;
}
.miss-hint {
  color: var(--text-dim);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.miss-hint code {
  background: var(--bg);
  padding: 1px 5px;
  border-radius: 4px;
}

.rep-layout {
  display: grid;
  grid-template-columns: 250px minmax(0, 1fr);
  gap: 18px;
  align-items: start;
}

/* ---------- 左栏 ---------- */
.rail {
  position: sticky;
  top: 12px;
  padding: 12px;
  max-height: calc(100vh - 32px);
  display: flex;
  flex-direction: column;
}
.rail-search {
  position: relative;
  display: flex;
  align-items: center;
}
.rail-search input {
  width: 100%;
  padding: 8px 26px 8px 28px;
  border-radius: 8px;
  border: 1px solid var(--border);
  background: var(--bg);
  color: var(--text);
  font-size: 13px;
  outline: none;
}
.rail-search input:focus {
  border-color: var(--accent);
}
.rail-search input::-webkit-search-cancel-button {
  display: none;
}
.rail-search-icon {
  position: absolute;
  left: 9px;
  color: var(--text-dim);
  font-size: 14px;
  pointer-events: none;
}
.rail-clear {
  position: absolute;
  right: 4px;
  background: transparent;
  color: var(--text-dim);
  border: none;
  padding: 2px 6px;
  font-size: 15px;
  line-height: 1;
}
.rail-stats {
  margin: 8px 2px 4px;
  font-size: 11px;
  color: var(--text-dim);
  display: flex;
  gap: 5px;
}
.rail-msg {
  font-size: 12px;
  padding: 6px 2px;
}
.rail-list {
  overflow-y: auto;
  min-height: 0;
  padding-right: 2px;
  margin-top: 4px;
}
.month-row {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  background: transparent;
  border: none;
  color: var(--text-dim);
  font-size: 12px;
  font-weight: 600;
  padding: 8px 6px 4px;
  border-radius: 6px;
  text-align: left;
}
.month-row:hover {
  background: var(--panel-2);
  color: var(--text);
  filter: none;
}
/* 年节点：比月头重一档，作为真正的「归档分区」；只有 ≥2 个年份时才出现 */
.year-row {
  display: flex;
  align-items: center;
  gap: 6px;
  width: 100%;
  background: transparent;
  border: none;
  color: var(--text);
  font-size: 12px;
  font-weight: 700;
  padding: 10px 6px 5px;
  border-radius: 6px;
  text-align: left;
  letter-spacing: 0.02em;
}
.year-row:hover {
  background: var(--panel-2);
  filter: none;
}
/* 挂在年节点下面的月：缩进一级，颜色退一档，让层级一眼可辨 */
.month-row.nested {
  padding-left: 18px;
  font-weight: 500;
}
.day-row.nested {
  padding-left: 20px;
}
.month-chev {
  width: 10px;
  font-size: 10px;
}
.month-label {
  flex: 1;
}
.month-count {
  font-weight: 400;
  background: var(--panel-2);
  border-radius: 999px;
  padding: 0 7px;
  font-size: 11px;
}
.month-meta {
  font-weight: 400;
  font-size: 11px;
  color: var(--text-dim);
  white-space: nowrap;
}
.month-warn {
  font-size: 11px;
  color: #d29922;
  flex: 0 0 auto;
}
/* 最近 N 个交易日：不折叠、置顶，颜色比归档段的月头更亮一档 */
.recent-head {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 8px 6px 4px;
  font-size: 12px;
  font-weight: 600;
  color: var(--accent);
}
.recent-label {
  flex: 1;
}
.archive-head {
  margin: 10px 6px 0;
  padding-top: 8px;
  border-top: 1px solid var(--border);
  font-size: 11px;
  letter-spacing: 0.06em;
  color: var(--text-dim);
}
.day-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 6px 8px;
  background: transparent;
  border: none;
  border-radius: 7px;
  color: var(--text);
  font-weight: 400;
  font-size: 13px;
  text-align: left;
}
.day-row:hover {
  background: var(--panel-2);
  filter: none;
}
.day-row.active {
  background: rgba(88, 166, 255, 0.16);
  color: var(--accent);
}
.day-date {
  font-variant-numeric: tabular-nums;
  font-weight: 600;
}
.day-week {
  color: var(--text-dim);
  font-size: 11px;
}
/* 搜索模式下：该日期有几份报告命中关键词（不是「有几天」） */
.day-hit {
  font-size: 10px;
  color: var(--accent);
  background: rgba(88, 166, 255, 0.14);
  border-radius: 999px;
  padding: 0 5px;
  line-height: 15px;
}
.day-kinds {
  margin-left: auto;
  display: flex;
  gap: 3px;
}
.kind-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  display: inline-block;
  background: var(--text-dim);
}
.kind-dot.kind-stock-skill {
  background: var(--up);
}
.kind-dot.kind-closing-5pct {
  background: var(--gold);
}
.kind-dot.kind-long-kong-long {
  background: var(--purple);
}

/* 全文命中 */
.search-head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--text-dim);
  padding: 6px;
}
.search-head b {
  color: var(--accent);
}
/* 检索结果自己滚：30 条命中会把「按日期筛选」整段顶到屏幕外，
   而日期段才是左栏的主职（跳日期）。限高后两者都能一眼看到。 */
.hit-list {
  max-height: 40vh;
  overflow-y: auto;
}
.hit-row {
  display: flex;
  flex-direction: column;
  gap: 2px;
  width: 100%;
  text-align: left;
  background: transparent;
  border: none;
  border-left: 2px solid transparent;
  border-radius: 6px;
  padding: 6px 8px;
  color: var(--text);
  font-weight: 400;
}
.hit-row:hover {
  background: var(--panel-2);
  filter: none;
}
.hit-row.active {
  border-left-color: var(--accent);
  background: rgba(88, 166, 255, 0.1);
}
.hit-meta {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--text-dim);
}
.hit-date {
  font-variant-numeric: tabular-nums;
}
.hit-title {
  font-size: 12px;
  font-weight: 600;
}
.hit-snippet {
  font-size: 11px;
  color: var(--text-dim);
  line-height: 1.4;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.search-divider {
  font-size: 11px;
  color: var(--text-dim);
  border-top: 1px solid var(--border);
  margin: 8px 2px 2px;
  padding-top: 8px;
}

.kind-pill {
  font-size: 11px;
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--panel-2);
  color: var(--text-dim);
  white-space: nowrap;
}
.kind-pill.kind-stock-skill {
  color: var(--up);
  background: color-mix(in srgb, var(--up) 14%, transparent);
}
.kind-pill.kind-closing-5pct {
  color: var(--gold);
  background: color-mix(in srgb, var(--gold) 14%, transparent);
}
.kind-pill.kind-long-kong-long {
  color: var(--purple);
  background: color-mix(in srgb, var(--purple) 14%, transparent);
}

/* ---------- 右栏 ---------- */
.doc-col {
  min-width: 0;
}
.doc-head {
  position: sticky;
  top: 0;
  z-index: 6;
  background: var(--bg);
  border-bottom: 1px solid var(--border);
  padding: 2px 0 10px;
  margin-bottom: 14px;
}
.doc-head-top {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
  min-height: 32px;
}
.doc-date {
  display: flex;
  align-items: baseline;
  gap: 8px;
  font-size: 15px;
}
.doc-date b {
  font-size: 17px;
  font-variant-numeric: tabular-nums;
}
.doc-date .muted {
  font-size: 12px;
}
.doc-tools {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.tool-btn {
  padding: 4px 9px;
  font-size: 12px;
  font-weight: 500;
  border-radius: 6px;
}
.tool-btn.on {
  border-color: var(--accent);
  color: var(--accent);
}
.tool-sep {
  width: 1px;
  height: 16px;
  background: var(--border);
  margin: 0 2px;
}
.doc-tabs {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  margin-top: 10px;
}
.doc-tab {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 5px 12px;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 8px;
  color: var(--text-dim);
  font-size: 13px;
  font-weight: 500;
}
.doc-tab:hover {
  border-color: var(--accent);
  color: var(--text);
  filter: none;
}
.doc-tab.active {
  color: var(--text);
  border-color: var(--accent);
  background: rgba(88, 166, 255, 0.12);
}
.doc-tab-time {
  font-size: 11px;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.doc-loading {
  padding: 30px;
  text-align: center;
  font-size: 13px;
}
.doc-error {
  border-color: var(--up);
  color: var(--up);
  font-size: 13px;
  margin-bottom: 12px;
}

.doc-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 18px;
  align-items: start;
}
@media (min-width: 1360px) {
  .doc-grid.has-toc {
    grid-template-columns: minmax(0, 1fr) 204px;
  }
}
.doc-card {
  padding: 20px 26px 30px;
  min-width: 0;
}
.doc-meta {
  border-bottom: 1px solid var(--border);
  padding-bottom: 12px;
  margin-bottom: 8px;
}
.doc-title {
  margin: 0 0 8px;
  font-size: 20px;
  font-weight: 700;
}
.doc-meta-line {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  font-size: 12px;
}
.doc-file {
  margin-left: auto;
  max-width: 320px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
}
.doc-source {
  margin: 0;
  white-space: pre-wrap;
  word-break: break-word;
  font-size: 12px;
  line-height: 1.6;
  color: var(--text-dim);
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}

/* 目录 */
.toc-card {
  position: sticky;
  top: 96px;
  max-height: calc(100vh - 120px);
  overflow-y: auto;
  padding: 10px 8px;
  border-left: 1px solid var(--border);
}
.toc-head {
  font-size: 12px;
  font-weight: 600;
  color: var(--text-dim);
  padding: 0 8px 6px;
}
.toc-item {
  display: block;
  width: 100%;
  text-align: left;
  background: transparent;
  border: none;
  color: var(--text-dim);
  font-size: 12px;
  font-weight: 400;
  line-height: 1.4;
  padding: 4px 8px;
  border-radius: 5px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.toc-item:hover {
  background: var(--panel-2);
  color: var(--text);
  filter: none;
}
.toc-item.sub {
  padding-left: 20px;
  font-size: 11px;
}

/* Markdown 正文 */
.md-body {
  line-height: 1.75;
  color: var(--text);
  word-break: break-word;
}
.md-body :deep(h1) {
  font-size: 1.5em;
  margin: 1.2em 0 0.6em;
  padding-bottom: 0.25em;
  border-bottom: 1px solid var(--border);
  scroll-margin-top: 96px;
}
.md-body :deep(h2) {
  font-size: 1.24em;
  margin: 1.6em 0 0.55em;
  padding-bottom: 0.2em;
  border-bottom: 1px solid var(--border);
  scroll-margin-top: 96px;
}
.md-body :deep(h3) {
  font-size: 1.08em;
  margin: 1.3em 0 0.45em;
  scroll-margin-top: 96px;
}
.md-body :deep(h4) {
  font-size: 1em;
  margin: 1.1em 0 0.4em;
}
.md-body :deep(p) {
  margin: 0.55em 0;
}
.md-body :deep(ul),
.md-body :deep(ol) {
  padding-left: 1.5em;
  margin: 0.5em 0;
}
.md-body :deep(li) {
  margin: 0.2em 0;
}
.md-body :deep(blockquote) {
  margin: 0.8em 0;
  padding: 0.5em 1em;
  border-left: 3px solid var(--accent);
  background: var(--bg-soft);
  border-radius: 0 6px 6px 0;
  color: var(--text-dim);
}
.md-body :deep(blockquote p) {
  margin: 0.2em 0;
}
.md-body :deep(code) {
  background: var(--bg-soft);
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 0 4px;
  font-size: 0.88em;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}
.md-body :deep(pre) {
  background: var(--bg-soft);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 12px 14px;
  overflow-x: auto;
  line-height: 1.55;
}
.md-body :deep(pre code) {
  background: none;
  border: none;
  padding: 0;
  font-size: 0.85em;
}
.md-body :deep(a) {
  color: var(--accent);
  text-decoration: none;
}
.md-body :deep(a:hover) {
  text-decoration: underline;
}
.md-body :deep(hr) {
  border: none;
  border-top: 1px solid var(--border);
  margin: 1.8em 0;
}
.md-body :deep(img) {
  max-width: 100%;
  border-radius: 6px;
}
.md-body :deep(.table-wrap) {
  overflow-x: auto;
  margin: 0.9em 0;
  border: 1px solid var(--border);
  border-radius: 8px;
}
.md-body :deep(table) {
  width: 100%;
  border-collapse: collapse;
  margin: 0;
  font-size: 0.88em;
  min-width: 480px;
}
.md-body :deep(th) {
  background: var(--bg-soft);
  color: var(--text-dim);
  font-weight: 600;
  text-align: left;
  white-space: nowrap;
}
.md-body :deep(th),
.md-body :deep(td) {
  border-bottom: 1px solid var(--border);
  border-right: 1px solid var(--border);
  padding: 6px 10px;
  vertical-align: top;
}
.md-body :deep(th:last-child),
.md-body :deep(td:last-child) {
  border-right: none;
}
.md-body :deep(tr:last-child td) {
  border-bottom: none;
}
.md-body :deep(tr:hover td) {
  background: color-mix(in srgb, var(--accent) 6%, transparent);
}

/* 提示 */
.rep-toast {
  position: fixed;
  left: 50%;
  bottom: 34px;
  transform: translateX(-50%);
  background: var(--panel-2);
  border: 1px solid var(--border);
  color: var(--text);
  padding: 8px 16px;
  border-radius: 999px;
  font-size: 13px;
  box-shadow: 0 6px 24px rgba(0, 0, 0, 0.35);
  z-index: 100;
}
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.2s;
}
.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

@media (max-width: 900px) {
  .rep-layout {
    grid-template-columns: minmax(0, 1fr);
    gap: 10px;
  }
  .rail {
    position: static;
    max-height: none;
  }
  .rail-list {
    max-height: 40vh;
  }
  .doc-head-top {
    gap: 8px;
  }
  .doc-tools {
    margin-left: 0;
    width: 100%;
  }
  .doc-card {
    padding: 14px 14px 22px;
  }
  .doc-file {
    display: none;
  }
  /* 手机上正文是单列，目录排在文末没有意义（左栏已经能跳日期，正文有 tab） */
  .toc-card {
    display: none;
  }
}
</style>
