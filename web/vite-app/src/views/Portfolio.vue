<script setup lang="ts">
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import { api, type PortfolioDetail, type PortfolioListItem, type PortfolioPosition, type StockSearchHit } from '../api'
import EChart from '../components/EChart.vue'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import { usePalette } from '../theme'
import { useLatest } from '../composables/useLatest'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'

const loading = ref(false)
const err = ref('')
const saving = ref(false)
const wl = useWatchlistToggle()
const list = ref<PortfolioListItem[]>([])
const curId = ref<number | null>(null)
const detailReq = useLatest()
const detail = ref<PortfolioDetail | null>(null)
const confirmingDelete = ref<number | null>(null)

// 改名：只在抽屉标题上编辑
const renaming = ref(false)
const renameName = ref('')
const renameSaving = ref(false)
const NAME_MAX = 30

// 分页
const page = ref(1)
const pageSize = 10
const total = ref(0)
const pages = ref(1)

// 新建
const newName = ref('我的组合')
const newCapital = ref(200000)

// 抽屉
const drawerOpen = ref(false)

// 交易
const side = ref<'buy' | 'sell'>('buy')
const tCode = ref('')
const tDate = ref('')
const tPrice = ref('')
const tShares = ref('')
const tAmount = ref('')
const lastTrade = ref('')
const selling = ref<PortfolioPosition | null>(null)
const sellShares = ref('')

// 股票搜索
const searchQ = ref('')
const searchResults = ref<StockSearchHit[]>([])

// K线
const klineCode = ref('')
const klineName = ref('')

function showKline(code: string, name: string) {
  klineCode.value = code
  klineName.value = name
}
const emChart = ref<{ code: string; name: string } | null>(null)
const searchFocused = ref(false)
const searchIdx = ref(-1)
let searchTimer: ReturnType<typeof setTimeout> | null = null

onMounted(() => loadList())

const palette = usePalette()

async function loadList() {
  const res = await api.portfolioList(page.value, pageSize)
  list.value = res.items
  total.value = res.pagination.total
  pages.value = res.pagination.pages
}

async function goPage(p: number) {
  if (p < 1 || p > pages.value || p === page.value) return
  page.value = p
  await loadList()
}

async function loadDetail(id: number) {
  curId.value = id
  cancelRename()
  // 连点不同持仓时，先发的请求后到会打开成另一个持仓的详情。
  const ticket = detailReq.begin()
  loading.value = true
  err.value = ''
  try {
    const d = await api.portfolioDetail(id)
    if (!detailReq.isCurrent(ticket)) return
    detail.value = d
    drawerOpen.value = true
  } catch (e: any) {
    if (detailReq.isCurrent(ticket)) err.value = e?.message
  } finally {
    if (detailReq.isCurrent(ticket)) loading.value = false
  }
}

function closeDrawer() {
  cancelRename()
  drawerOpen.value = false
  setTimeout(() => {
    if (!drawerOpen.value) {
      detail.value = null
      curId.value = null
    }
  }, 300)
}

async function openDetail(id: number) {
  if (curId.value === id && drawerOpen.value) return
  await loadDetail(id)
}

async function create() {
  saving.value = true
  err.value = ''
  try {
    const d = await api.portfolioNew({ name: newName.value, capital: newCapital.value })
    await loadList()
    curId.value = d.portfolio.id
    detail.value = d
    drawerOpen.value = true
  } catch (e: any) {
    err.value = e?.message
  } finally {
    saving.value = false
  }
}

async function del(id: number) {
  err.value = ''
  try {
    await api.portfolioDelete(id)
    if (curId.value === id) {
      curId.value = null
      detail.value = null
      drawerOpen.value = false
    }
    confirmingDelete.value = null
    await loadList()
  } catch (e: any) {
    err.value = e?.message
  }
}

function startRename(name: string) {
  renaming.value = true
  renameName.value = name
}

function cancelRename() {
  renaming.value = false
  renameName.value = ''
}

async function saveRename() {
  const id = detail.value?.portfolio.id
  if (!id) return
  const name = renameName.value.trim().slice(0, NAME_MAX)
  if (!name) {
    err.value = '组合名称不能为空'
    return
  }
  renameSaving.value = true
  err.value = ''
  try {
    await api.portfolioRename(id, name)
    // 就地更新，不重新拉列表/详情：改名不影响净值，重拉列表会顺带算一遍收益
    const it = list.value.find((x) => x.id === id)
    if (it) it.name = name
    if (detail.value) detail.value.portfolio.name = name
    cancelRename()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    renameSaving.value = false
  }
}

async function doTrade() {
  const id = curId.value
  if (!id) return
  saving.value = true
  err.value = ''
  lastTrade.value = ''
  try {
    const body: any = {
      side: side.value,
      code: tCode.value.trim(),
      date: tDate.value.trim() || undefined,
      price: tPrice.value.trim() ? Number(tPrice.value) : undefined,
    }
    if (side.value === 'buy') {
      if (tAmount.value.trim()) body.amount = Number(tAmount.value)
      if (tShares.value.trim()) body.shares = Number(tShares.value)
    } else {
      body.shares = Number(tShares.value)
    }
    detail.value = await api.portfolioTrade(id, body)
    lastTrade.value = side.value === 'buy' ? '买入' : '卖出'
    clearTradeForm()
    await loadList()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    saving.value = false
  }
}

async function doSell(pos: PortfolioPosition) {
  const id = curId.value
  if (!id) return
  saving.value = true
  err.value = ''
  try {
    detail.value = await api.portfolioTrade(id, {
      side: 'sell', code: pos.code, shares: Number(sellShares.value),
    })
    lastTrade.value = `卖出 ${pos.name}`
    selling.value = null
    sellShares.value = ''
    await loadList()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    saving.value = false
  }
}

async function refresh() {
  const id = curId.value
  if (!id) return
  loading.value = true
  err.value = ''
  try {
    detail.value = await api.portfolioRefresh(id)
    await loadList()
  } catch (e: any) {
    err.value = e?.message
  } finally {
    loading.value = false
  }
}

function clearTradeForm() {
  tCode.value = ''
  tDate.value = ''
  tPrice.value = ''
  tShares.value = ''
  tAmount.value = ''
  searchQ.value = ''
  searchResults.value = []
  searchIdx.value = -1
}

function useTradeSide(s: 'buy' | 'sell', code?: string) {
  side.value = s
  tCode.value = code ?? ''
  tDate.value = ''
  tPrice.value = ''
  tShares.value = ''
  tAmount.value = ''
}

function quickSell(pos: PortfolioPosition) {
  selling.value = selling.value?.code === pos.code ? null : pos
  sellShares.value = String(pos.shares)
}

// 股票搜索
function onSearchInput() {
  const q = searchQ.value.trim()
  if (!q) {
    searchResults.value = []
    searchIdx.value = -1
    return
  }
  if (searchTimer) clearTimeout(searchTimer)
  searchTimer = setTimeout(async () => {
    try {
      const res = await api.portfolioSearch(searchQ.value.trim())
      searchResults.value = res.items
      searchIdx.value = -1
    } catch {
      searchResults.value = []
    }
  }, 180)
}

function selectSearch(hit: StockSearchHit) {
  searchQ.value = `${hit.code} ${hit.name}`
  tCode.value = hit.code
  searchResults.value = []
  searchIdx.value = -1
}

function onSearchKeydown(e: KeyboardEvent) {
  if (!searchResults.value.length) return
  if (e.key === 'ArrowDown') {
    e.preventDefault()
    searchIdx.value = Math.min(searchIdx.value + 1, searchResults.value.length - 1)
  } else if (e.key === 'ArrowUp') {
    e.preventDefault()
    searchIdx.value = Math.max(searchIdx.value - 1, -1)
  } else if (e.key === 'Enter' && searchIdx.value >= 0) {
    e.preventDefault()
    selectSearch(searchResults.value[searchIdx.value])
  } else if (e.key === 'Escape') {
    searchResults.value = []
    searchIdx.value = -1
  }
}

function onSearchBlur() {
  setTimeout(() => {
    searchFocused.value = false
  }, 150)
}

const p = computed(() => detail.value?.portfolio)
const positions = computed(() => detail.value?.positions ?? [])
const trades = computed(() => detail.value?.trades ?? [])

const fmtPct = (v: number | null | undefined) => (v == null ? '-' : v.toFixed(2) + '%')
const fmtMoney = (v: number | null | undefined) =>
  v == null ? '-' : (v >= 0 ? '+' : '') + v.toLocaleString('zh-CN', { maximumFractionDigits: 2 })
const fmtSum = (v: number | null | undefined) =>
  v == null ? '-' : v.toLocaleString('zh-CN', { maximumFractionDigits: 2 })
const fmtDate = (d: string | null | undefined) => {
  if (!d) return '-'
  return d.length >= 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}` : d
}

const retCls = (v: number | null | undefined) => ((v ?? 0) >= 0 ? 'up' : 'down')

// 净值曲线
const navCurveOption = computed(() => {
  const pts = detail.value?.nav_curve ?? []
  if (!pts.length) return null
  const capital = detail.value?.capital ?? 0
  const labels = pts.map((pt) => fmtDate(pt.date))
  const navs = pts.map((pt) => pt.nav)
  const last = navs[navs.length - 1] ?? capital
  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: { left: 62, right: 20, top: 24, bottom: 28 },
    tooltip: {
      trigger: 'axis',
      formatter: (ps: any[]) => {
        const i = ps[0].dataIndex as number
        const r = (navs[i] / capital - 1) * 100
        return `${labels[i]}<br/>净值：${fmtSum(navs[i])}<br/>累计收益：${fmtPct(r)}`
      },
    },
    legend: {
      top: 0, right: 6,
      textStyle: { color: palette.text, fontSize: 11 },
      data: ['组合净值', '本金'],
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
        type: 'line', name: '组合净值', data: navs,
        showSymbol: false,
        lineStyle: { color: last >= capital ? palette.up : palette.down, width: 1.6 },
        areaStyle: { opacity: 0.08 },
      },
      {
        type: 'line', name: '本金', data: navs.map(() => capital),
        showSymbol: false, lineStyle: { color: palette.text, width: 1, type: 'dashed' },
      },
    ],
  }
})

// 仓位权重饼图
const pieOption = computed(() => {
  const ps = positions.value
  if (!ps.length) return null
  const data = ps.map((x, i) => ({
    name: `${x.name || x.code} ${fmtPct(x.weight_pct)}`,
    value: x.weight_pct,
    itemStyle: { color: `hsl(${(i * 47 + 210) % 360} 60% 55%)` },
  }))
  const cash = (p.value?.cash ?? 0)
  const navTotal = p.value?.nav || 0
  if (cash > 0 && navTotal > 0) {
    data.push({
      name: `现金 ${fmtPct((cash / navTotal) * 100)}`,
      value: (cash / navTotal) * 100,
      itemStyle: { color: palette.line },
    })
  }
  return {
    backgroundColor: 'transparent',
    animation: false,
    tooltip: { trigger: 'item', formatter: '{b}<br/>占用：{c}%' },
    legend: {
      type: 'scroll', bottom: 0, left: 0,
      textStyle: { color: palette.text, fontSize: 11 },
    },
    series: [
      {
        type: 'pie', radius: ['42%', '68%'], center: ['50%', '44%'],
        data,
        label: { show: false },
        itemStyle: { borderColor: 'transparent', borderWidth: 0 },
        emphasis: { scaleSize: 4 },
      },
    ],
  }
})

// 监听 ESC 关闭抽屉
function onKeydown(e: KeyboardEvent) {
  if (e.key === 'Escape' && drawerOpen.value) {
    closeDrawer()
  }
}
watch(drawerOpen, (val) => {
  if (val) {
    nextTick(() => window.addEventListener('keydown', onKeydown))
  } else {
    window.removeEventListener('keydown', onKeydown)
  }
})

const pageNumbers = computed(() => {
  const pgs: number[] = []
  for (let i = 1; i <= pages.value; i++) pgs.push(i)
  return pgs
})
</script>

<template>
  <div>
    <h1 class="page-title">组合模拟</h1>
    <div class="page-sub">
      一篮子股票 / 场内基金(ETF、LOF)持仓跟踪：按真实K线成交价记账，佣金万2.5双向、印花税仅股票卖出征收
    </div>

    <!-- 错误提示 -->
    <div v-if="err.trim()" class="panel mb16" style="border-color: #f85149">
      <span class="up">错误：</span>{{ err }}
    </div>

    <!-- 新建组合 -->
    <div class="panel mb16">
      <h3>新建组合</h3>
      <div class="toolbar" style="margin-bottom: 0; align-items: flex-end; gap: 12px; flex-wrap: wrap">
        <label class="field" style="flex: 0 0 180px">
          <span>组合名称</span>
          <input v-model="newName" placeholder="如：核心池" />
        </label>
        <label class="field">
          <span>初始资金</span>
          <select v-model.number="newCapital">
            <option :value="100000">10 万</option>
            <option :value="200000">20 万</option>
            <option :value="500000">50 万</option>
            <option :value="1000000">100 万</option>
          </select>
        </label>
        <button :disabled="saving" @click="create">
          <span v-if="saving" class="spin" />
          {{ saving ? '创建中…' : '创建组合' }}
        </button>
      </div>
    </div>

    <!-- 组合列表 -->
    <div class="panel">
      <h3>我的组合 <span class="tag">共 {{ total }} 个</span></h3>
      <div v-if="!list.length" class="empty" style="padding: 24px 0">暂无组合，用上方表单「创建组合」</div>
      <div v-else class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>ID</th><th>名称</th><th>本金</th><th>净值</th><th>收益</th>
              <th>持仓数</th><th>最大回撤</th><th>创建时间</th><th style="width: 130px">操作</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="it in list" :key="it.id">
              <td class="muted">#{{ it.id }}</td>
              <td class="fw500">{{ it.name }}</td>
              <td>{{ fmtSum(it.capital) }}</td>
              <td :class="{ accent: (it.nav ?? 0) > (it.capital ?? 0) }">{{ fmtSum(it.nav) }}</td>
              <td :class="retCls(it.total_pnl)">{{ fmtMoney(it.total_pnl) }} ({{ fmtPct(it.ret_pct) }})</td>
              <td>{{ it.position_count }}</td>
              <td :class="{ down: (it.max_drawdown ?? 0) > 0 }">{{ fmtPct(it.max_drawdown) }}</td>
              <td class="muted" style="font-size: 11px">{{ it.created_at?.slice(0, 16)?.replace('T', ' ') }}</td>
              <td>
                <div class="flex gap6">
                  <button class="ghost" style="padding: 3px 10px" @click="openDetail(it.id)">
                    详情
                  </button>
                  <button
                    class="ghost down" style="padding: 3px 8px"
                    @click="confirmingDelete = confirmingDelete === it.id ? null : it.id"
                  >
                    删除
                  </button>
                </div>
                <div v-if="confirmingDelete === it.id" class="flex gap6 mt4" style="font-size: 12px">
                  <span class="muted">确认删除？</span>
                  <button class="ghost down" style="padding: 2px 8px" @click="del(it.id)">是</button>
                  <button class="ghost" style="padding: 2px 8px" @click="confirmingDelete = null">否</button>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <!-- 分页 -->
      <div v-if="pages > 1" class="pagination">
        <button class="ghost" :disabled="page <= 1" @click="goPage(1)">首页</button>
        <button class="ghost" :disabled="page <= 1" @click="goPage(page - 1)">上一页</button>
        <template v-for="p in pageNumbers" :key="p">
          <button
            v-if="p === 1 || p === pages || Math.abs(p - page) <= 2"
            class="ghost"
            :class="{ active: p === page }"
            @click="goPage(p)"
          >
            {{ p }}
          </button>
          <span v-else-if="Math.abs(p - page) === 3" class="muted">…</span>
        </template>
        <button class="ghost" :disabled="page >= pages" @click="goPage(page + 1)">下一页</button>
        <button class="ghost" :disabled="page >= pages" @click="goPage(pages)">末页</button>
        <span class="muted" style="font-size: 12px; margin-left: 8px">第 {{ page }}/{{ pages }} 页</span>
      </div>
    </div>

    <!-- ======================== 右侧抽屉 ======================== -->
    <Teleport to="body">
      <div v-if="drawerOpen || (detail && !drawerOpen)" class="drawer-overlay" :class="{ show: drawerOpen }" @click.self="closeDrawer">
        <div class="drawer-panel" :class="{ show: drawerOpen }">
          <!-- 抽屉头部 -->
          <div class="drawer-header">
            <div style="min-width: 0">
              <template v-if="p && renaming">
                <input
                  v-model="renameName"
                  :maxlength="NAME_MAX"
                  :disabled="renameSaving"
                  placeholder="组合名称"
                  style="width: min(260px, 100%)"
                  @keyup.enter="saveRename()"
                  @keyup.esc="cancelRename"
                />
                <div class="flex gap6 mt4" style="font-size: 12px">
                  <button class="ghost" style="padding: 2px 10px" :disabled="renameSaving" @click="saveRename()">
                    {{ renameSaving ? '保存中…' : '保存' }}
                  </button>
                  <button class="ghost" style="padding: 2px 10px" :disabled="renameSaving" @click="cancelRename">取消</button>
                </div>
              </template>
              <h2 v-else style="margin: 0">
                {{ p?.name ?? '组合详情' }}
                <button
                  v-if="p"
                  class="ghost"
                  title="修改组合名称"
                  style="font-size: 13px; padding: 0 6px; margin-left: 6px; vertical-align: middle"
                  @click="startRename(p.name)"
                >
                  ✎
                </button>
              </h2>
              <span class="muted" style="font-size: 12px">#{{ curId }}</span>
            </div>
            <div class="flex gap8 center">
              <button class="ghost" :disabled="loading" @click="refresh">
                <span v-if="loading" class="spin" />
                刷新
              </button>
              <button class="ghost" style="font-size: 20px; line-height: 1; padding: 0 8px" @click="closeDrawer">
                ✕
              </button>
            </div>
          </div>

          <div v-if="!detail" class="empty" style="padding: 60px 0">加载中…</div>
          <template v-else>
            <!-- 指标行 -->
            <div class="metric-row mb16">
              <div class="metric">
                <div class="label">当前净值</div>
                <div class="value">
                  {{ fmtSum(p!.nav) }}
                  <span class="muted" style="font-size: 12px">本金 {{ fmtSum(p!.capital) }}</span>
                </div>
              </div>
              <div class="metric">
                <div class="label">总盈亏 / 收益率</div>
                <div class="value" :class="retCls(p!.total_pnl)">
                  {{ fmtMoney(p!.total_pnl) }}
                  <span class="muted" style="font-size: 12px">({{ fmtPct(p!.ret_pct) }})</span>
                </div>
              </div>
              <div class="metric">
                <div class="label">已实现 / 浮动</div>
                <div class="value" :class="retCls(p!.total_pnl)">
                  {{ fmtMoney(p!.realized) }}
                  <span class="muted" style="font-size: 12px">/ {{ fmtMoney(p!.unrealized) }}</span>
                </div>
              </div>
              <div class="metric">
                <div class="label">持仓市值 / 现金</div>
                <div class="value">{{ fmtSum(p!.position_value) }} <span class="muted" style="font-size: 12px">/ {{ fmtSum(p!.cash) }}</span></div>
              </div>
              <div class="metric">
                <div class="label">最大回撤</div>
                <div class="value down">{{ fmtPct(p!.max_drawdown) }}</div>
              </div>
              <div class="metric">
                <div class="label">卖出胜率</div>
                <div class="value" :class="retCls(p!.win_rate)">
                  {{ p!.win_rate == null ? '-' : fmtPct(p!.win_rate) }}
                  <span class="muted" style="font-size: 12px" v-if="p!.sell_count">({{ p!.win_sells }}/{{ p!.sell_count }})</span>
                </div>
              </div>
              <div class="metric">
                <div class="label">持仓标的</div>
                <div class="value accent">{{ p!.position_count }} 个</div>
              </div>
            </div>

            <!-- 净值曲线 + 权重饼图 -->
            <div class="panel mb16">
              <h3 style="margin-top: 0">净值走势</h3>
              <div class="flex" style="gap: 16px; flex-wrap: wrap">
                <div style="flex: 1 1 420px; min-width: 300px">
                  <EChart v-if="navCurveOption" :option="navCurveOption" height="260px" />
                  <div v-else class="empty">暂无净值数据，完成一笔交易后生成曲线</div>
                </div>
                <div style="flex: 0 0 320px">
                  <EChart v-if="pieOption" :option="pieOption" height="260px" />
                  <div v-else class="empty">暂无持仓</div>
                </div>
              </div>
            </div>

            <!-- 交易操作 -->
            <div class="panel mb16">
              <h3 style="margin-top: 0">交易 <span class="tag">{{ side === 'buy' ? '买入 / 加仓' : '卖出 / 减仓' }}</span></h3>
              <div class="toolbar" style="margin-bottom: 0; align-items: flex-end; gap: 12px; flex-wrap: wrap">
                <button class="ghost" :class="{ active: side === 'buy' }" @click="side = 'buy'">买入</button>
                <button class="ghost" :class="{ active: side === 'sell' }" @click="side = 'sell'">卖出</button>
                <!-- 股票搜索 -->
                <label class="field" style="flex: 0 0 220px; position: relative">
                  <span>搜索股票（代码/名称/拼音）</span>
                  <input
                    v-model="searchQ"
                    placeholder="如 600519 / 贵州茅台 / gzmt"
                    @input="onSearchInput"
                    @keydown="onSearchKeydown"
                    @focus="searchFocused = true"
                    @blur="onSearchBlur"
                    autocomplete="off"
                  />
                  <div v-if="searchResults.length && searchFocused" class="search-dropdown">
                    <div
                      v-for="(hit, i) in searchResults"
                      :key="hit.code"
                      class="search-item"
                      :class="{ active: i === searchIdx }"
                      @mousedown.prevent="selectSearch(hit)"
                    >
                      <span class="fw500">{{ hit.code }}</span>
                      <span style="margin-left: 8px">{{ hit.name }}</span>
                      <span class="pill" style="margin-left: auto; font-size: 11px">{{ hit.kind === 'fund' ? '基金' : '股票' }}</span>
                    </div>
                  </div>
                </label>
                <label class="field" style="flex: 0 0 140px">
                  <span>成交日(选填)</span>
                  <input v-model="tDate" placeholder="YYYYMMDD 默认最新收盘" />
                </label>
                <label class="field" style="flex: 0 0 120px">
                  <span>价格(选填)</span>
                  <input v-model="tPrice" placeholder="默认按当日收盘" />
                </label>
                <template v-if="side === 'buy'">
                  <label class="field">
                    <span>金额(买入)</span>
                    <input v-model="tAmount" placeholder="按金额，自动折算整手" />
                  </label>
                  <label class="field">
                    <span>或 股数</span>
                    <input v-model="tShares" placeholder="100 整数倍" />
                  </label>
                </template>
                <template v-else>
                  <label class="field">
                    <span>股数</span>
                    <input v-model="tShares" placeholder="100 整数倍" />
                  </label>
                </template>
                <button :disabled="saving" @click="doTrade">
                  <span v-if="saving" class="spin" />
                  提交
                </button>
              </div>
              <div v-if="lastTrade" class="muted mt8" style="font-size: 12px">
                <span class="accent">· 已完成 {{ lastTrade }}</span>
              </div>
            </div>

            <!-- 持仓 -->
            <div class="panel mb16">
              <h3 style="margin-top: 0">当前持仓 <span class="tag">股票 / 场内基金 · 现金 {{ fmtSum(p!.cash) }}</span></h3>
              <div v-if="!positions.length" class="empty" style="padding: 24px 0">暂无持仓，用上方表单买入</div>
              <div v-else class="table-wrap" style="max-height: 420px">
                <table>
                  <thead>
                    <tr>
                      <th>代码</th><th>名称</th><th>类型</th><th>持仓</th><th>成本价</th><th>现价</th>
                      <th>市值</th><th>浮动盈亏</th><th>收益率</th><th>仓位</th><th>操作</th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr v-for="pos in positions" :key="pos.code" :class="{ 'row-sell': selling?.code === pos.code }">
                      <td><a class="code-link" href="#" @click.prevent="showKline(pos.code, pos.name || '')">{{ pos.code }}</a></td>
                      <td><a class="accent" style="cursor: pointer" @click.stop="emChart = { code: pos.code, name: pos.name || '' }">{{ pos.name || '-' }}</a></td>
                      <td><span class="pill">{{ pos.kind === 'fund' ? '基金' : '股票' }}</span></td>
                      <td :title="pos.frac_shares ? `含红利再投小数份额 ${pos.frac_shares}，有效份额 ${pos.effective_shares}` : ''">{{ (pos.frac_shares ? (pos.effective_shares ?? pos.shares).toFixed(2) : pos.shares).toLocaleString() }}</td>
                      <td>{{ pos.avg_cost.toFixed(3) }}</td>
                      <td>
                        {{ pos.last_price.toFixed(3) }}
                        <span class="muted" style="font-size: 11px">{{ fmtDate(pos.last_date) }}</span>
                      </td>
                      <td>{{ fmtSum(pos.market_value) }}</td>
                      <td :class="retCls(pos.pnl)">{{ fmtMoney(pos.pnl) }}</td>
                      <td :class="retCls(pos.pnl_pct)">{{ fmtPct(pos.pnl_pct) }}</td>
                      <td>{{ pos.weight_pct.toFixed(1) }}%</td>
                      <td>
                        <div class="flex gap8" style="flex-wrap: wrap">
                          <button class="sell-btn" :disabled="saving" @click="quickSell(pos)">
                            {{ selling?.code === pos.code ? '取消' : '卖出' }}
                          </button>
                          <template v-if="selling?.code === pos.code">
                            <input v-model="sellShares" class="mini-input" />
                            <button :disabled="saving" @click="doSell(pos)">确认</button>
                          </template>
                          <button
                            class="ghost wl-mini"
                            :class="{ on: wl.isAdded(pos.code) }"
                            :disabled="wl.isPending(pos.code)"
                            :title="wl.isAdded(pos.code) ? '再点一次移出自选' : '加入自选观察'"
                            @click.stop="wl.toggle(pos.code, pos.name || '')"
                          >{{ wl.labelFor(pos.code) }}</button>
                        </div>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </div>

            <!-- 交易流水 -->
            <div class="panel">
              <h3 style="margin-top: 0">交易流水 <span class="tag">{{ trades.length }} 笔</span></h3>
              <div v-if="!trades.length" class="empty" style="padding: 24px 0">暂无交易</div>
              <template v-else>
                <div class="table-wrap" style="max-height: 320px">
                  <table>
                    <thead>
                      <tr>
                        <th>日期</th><th>方向</th><th>代码</th><th>名称</th><th>价格</th>
                        <th>数量</th><th>金额</th><th>费用</th><th>已实现盈亏</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr v-for="t in trades" :key="t.id">
                        <td>{{ fmtDate(t.date) }}</td>
                        <td>
                          <span :class="t.side === 'buy' ? 'pill buy-pill' : 'pill sell-pill'">
                            {{ t.side === 'buy' ? '买入' : '卖出' }}
                          </span>
                        </td>
                        <td>{{ t.code }}</td>
                        <td>{{ t.name || '-' }}</td>
                        <td>{{ t.price.toFixed(3) }}</td>
                        <td>{{ t.shares.toLocaleString() }}</td>
                        <td>{{ fmtSum(t.amount) }}</td>
                        <td class="muted">{{ fmtSum(t.fee) }}</td>
                        <td :class="retCls(t.pnl)">
                          {{ t.pnl == null ? '-' : fmtMoney(t.pnl) }}
                        </td>
                      </tr>
                    </tbody>
                  </table>
                </div>
                <div class="muted mt8" style="font-size: 12px">
                  已实现盈亏 = Σ卖出净得 − 摊薄成本 × 股数 · 费用=佣金(万2.5双向)+印花税(0.05%仅股票卖出)
                </div>
              </template>
            </div>
          </template>

          <!-- K线：在抽屉上方再拉一层 -->
          <div v-if="klineCode" class="kline-on-drawer">
            <KlineModal :code="klineCode" :name="klineName" @close="klineCode = ''" />
          </div>
          <div v-if="emChart" class="kline-on-drawer">
            <EmChartModal :code="emChart.code" :name="emChart.name" @close="emChart = null" />
          </div>
        </div>
      </div>
    </Teleport>
  </div>
</template>

<style scoped>
.fw500 {
  font-weight: 500;
}

.code-link {
  color: var(--primary);
  cursor: pointer;
  font-weight: 500;
}
.code-link:hover {
  text-decoration: underline;
}

.row-sell {
  background: rgba(88, 166, 255, 0.06) !important;
}
.mini-input {
  width: 84px;
  padding: 4px 6px;
}
.sell-btn {
  background: #f85149;
  border-color: #f85149;
}
.sell-btn:hover {
  background: #ff6a61;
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
.ghost.active {
  background: var(--primary);
  color: #fff;
  border-color: var(--primary);
}

.buy-pill {
  color: var(--up);
  border-color: var(--up);
}
.sell-pill {
  color: #f85149;
  border-color: #f85149;
}

/* ======== 分页 ======== */
.pagination {
  display: flex;
  align-items: center;
  gap: 4px;
  padding-top: 12px;
  border-top: 1px solid var(--border);
  margin-top: 12px;
}
.pagination button.ghost {
  padding: 3px 10px;
  font-size: 13px;
}
.pagination button.ghost.active {
  background: var(--primary);
  color: #fff;
  border-color: var(--primary);
}
.pagination button.ghost:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

/* ======== 搜索下拉 ======== */
.search-dropdown {
  position: absolute;
  top: 100%;
  left: 0;
  right: 0;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 0 0 8px 8px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.25);
  z-index: 10;
  max-height: 240px;
  overflow-y: auto;
}
.search-item {
  display: flex;
  align-items: center;
  padding: 6px 10px;
  cursor: pointer;
  font-size: 13px;
  border-bottom: 1px solid var(--border);
}
.search-item:last-child {
  border-bottom: none;
}
.search-item:hover,
.search-item.active {
  background: rgba(88, 166, 255, 0.12);
}

/* ======== 抽屉 ======== */
.drawer-overlay {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0);
  z-index: 60;
  pointer-events: none;
  transition: background 0.25s ease;
}
.drawer-overlay.show {
  background: rgba(0, 0, 0, 0.5);
  pointer-events: auto;
}

.drawer-panel {
  position: absolute;
  top: 0;
  right: 0;
  width: min(960px, 95vw);
  height: 100%;
  background: var(--panel);
  border-left: 1px solid var(--border);
  box-shadow: -4px 0 24px rgba(0, 0, 0, 0.3);
  transform: translateX(100%);
  transition: transform 0.28s cubic-bezier(0.16, 1, 0.3, 1);
  overflow-y: auto;
  overscroll-behavior: contain;
  padding: 20px 24px 40px;
}
.drawer-panel.show {
  transform: translateX(0);
}

.drawer-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding-bottom: 16px;
  border-bottom: 1px solid var(--border);
  margin-bottom: 20px;
}

/* ======== K线：压过抽屉 ======== */
.kline-on-drawer {
  position: fixed;
  inset: 0;
  z-index: 70;
}
</style>