<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { api, type UsMarketResult, type UsQuote } from '../api'
import { usePoll } from '../composables/usePoll'
import TreemapHeat from '../components/TreemapHeat.vue'
import { fmtUsdCn } from '../utils/formatMoney'
import { eastmoneyUsUrl } from '../utils/chartLinks'
import { SORT_TIP, useQuoteSort, type QuoteSortKey } from '../composables/useQuoteSort'

// 免费源只有「当下」：后端 15s 缓存，前端 15s 轮询；页面不可用时 usePoll 自动停。
const data = ref<UsMarketResult | null>(null)
const err = ref('')
const refreshing = ref(false)
// 明细排序：表头与右上角按钮共用一份三态状态（降序 → 升序 → 取消）
const { sortKey, toggleSort, clearSort, arrow, sorted: rows } = useQuoteSort<UsQuote>(
  () => matched.value,
  (it, k) => it[k],
)
const SORT_BUTTONS: { key: QuoteSortKey; label: string }[] = [
  { key: 'market_cap', label: '按市值' },
  { key: 'amount', label: '按成交额' },
  { key: 'pct', label: '按涨跌幅' },
]
let seq = 0

async function load() {
  const mine = ++seq
  try {
    const r = await api.usMarketSnapshot()
    if (mine !== seq) return
    data.value = r
    err.value = r.error || ''
  } catch (e: any) {
    if (mine !== seq) return
    err.value = e?.message || '美股行情获取失败'
  }
}

usePoll(load, { interval: 15_000 })

async function refresh() {
  refreshing.value = true
  try {
    await load()
  } finally {
    refreshing.value = false
  }
}

const indices = computed(() => data.value?.indices ?? [])
const stocks = computed(() => data.value?.stocks ?? [])
const breadth = computed(() => data.value?.breadth ?? null)
// 搜索只作用于明细列表（热力图仍展示全部）；代码/名称不区分大小写，空格分隔多段按「与」匹配。
const searchOpen = ref(false)
const keyword = ref('')
const searchEl = ref<HTMLInputElement | null>(null)

function toggleSearch() {
  searchOpen.value = !searchOpen.value
  if (searchOpen.value) void nextTick(() => searchEl.value?.focus())
  else keyword.value = ''
}
function closeSearch() {
  searchOpen.value = false
  keyword.value = ''
}

const matched = computed(() => {
  const tokens = keyword.value.trim().toLowerCase().split(/\s+/).filter(Boolean)
  if (!tokens.length) return stocks.value
  return stocks.value.filter((it) => {
    const text = `${it.code} ${it.name || ''}`.toLowerCase()
    return tokens.every((t) => text.includes(t))
  })
})

// 热力图由 TreemapHeat 按市值定面积并稳定排序；明细的 rows 来自 useQuoteSort，
// 取消排序时保持接口原始顺序（后端已按成交额降序）。

const fmtPct = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
const fmtNum = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(2)
const tone = (v: number | null | undefined): string => (v == null ? '' : v >= 0 ? 'up' : 'down')

function tileTitle(it: UsQuote): string {
  return `${it.name}（${it.code}）\n现价 ${fmtNum(it.price)}  涨跌 ${fmtPct(it.pct)}\n最高 ${fmtNum(it.high)} / 最低 ${fmtNum(it.low)}\n成交额 ${fmtUsdCn(it.amount)}  总市值 ${fmtUsdCn(it.market_cap)}\n行情时间 ${it.updated_at || '—'}（美东）`
}
</script>

<template>
  <div class="page">
    <div class="us-banner">
      <span>
        <b>美股观察</b>：腾讯免费实时行情，4 大指数 + {{ data?.pool_size || 312 }} 只美股
        （250 只市值梯度 + 30 只中概股 + 32 只海外热门股）；后端缓存 15s、页面可见时同步轮询，切走自动停。
        成交额/总市值单位为美元。点击代码/名称在东方财富看K线。
      </span>
      <span class="muted">
        行情时间 {{ data?.updated_at || '—' }}（<b>美东时间</b>，非北京时间；盘后为收盘定格值）
      </span>
      <button class="ghost us-mini" :disabled="refreshing" @click="refresh">
        {{ refreshing ? '刷新中…' : '刷新' }}
      </button>
    </div>

    <div v-if="data?.stale" class="us-stale">
      当前行情源无返回，展示的是上次成功抓取的快照（截至 {{ data.updated_at || '未知' }}，美东时间）。
    </div>
    <div v-else-if="err" class="us-alert">{{ err }}</div>
    <div v-if="!data" class="us-empty"><span class="spin" />加载中…</div>

    <template v-else>
      <div class="us-kpis">
        <div v-for="ix in indices" :key="ix.code" class="us-kpi">
          <div class="us-kpi-name">{{ ix.name }} <span class="muted">{{ ix.code }}</span></div>
          <div class="us-kpi-price" :class="tone(ix.pct)">{{ fmtNum(ix.price) }}</div>
          <div class="us-kpi-sub" :class="tone(ix.pct)">
            {{ ix.change == null ? '—' : `${ix.change >= 0 ? '+' : ''}${fmtNum(ix.change)}` }}
            · {{ fmtPct(ix.pct) }}
          </div>
        </div>
      </div>

      <div v-if="breadth" class="us-breadth">
        <span>样本 {{ stocks.length }} 只</span>
        <span class="up">上涨 {{ breadth.up }}</span>
        <span class="down">下跌 {{ breadth.down }}</span>
        <span class="muted">平盘 {{ breadth.flat }}</span>
        <span>平均涨跌 <b :class="tone(breadth.avg_pct)">{{ fmtPct(breadth.avg_pct) }}</b></span>
      </div>

      <section class="panel us-panel">
        <div class="us-title">
          <b>市值热力图</b>
          <span class="muted">方块面积按总市值（开方压缩 + 最小面积保底，兼顾小票可见），颜色深浅表示涨跌幅（红涨 / 绿跌），悬停看明细；按市值固定排序，刷新不重排</span>
        </div>
        <TreemapHeat :items="stocks" value-key="market_cap" :title-of="tileTitle" :href-of="eastmoneyUsUrl" />
      </section>

      <section class="panel us-panel">
        <div class="us-title">
          <b>热门股明细</b>
          <span class="us-sorts">
            <button class="ghost us-mini" :class="{ on: searchOpen || !!keyword }" title="按代码或名称搜索列表内的股票" @click="toggleSearch">🔍 搜索</button>
            <input
              v-if="searchOpen"
              ref="searchEl"
              v-model="keyword"
              class="us-search"
              type="search"
              placeholder="代码 / 名称"
              @keyup.esc="closeSearch"
            />
            <button
              v-for="b in SORT_BUTTONS"
              :key="b.key"
              class="ghost us-mini"
              :class="{ on: sortKey === b.key }"
              :title="SORT_TIP"
              @click="toggleSort(b.key)"
            >{{ b.label }}{{ arrow(b.key) }}</button>
            <button v-if="sortKey" class="ghost us-mini" title="恢复接口默认顺序" @click="clearSort">取消排序</button>
            <span v-if="keyword" class="muted us-match">匹配 {{ rows.length }} / {{ stocks.length }}</span>
          </span>
        </div>
        <div v-if="!rows.length" class="us-no-data">没有匹配的代码或名称</div>
        <div class="us-table">
          <div class="us-row us-head">
            <span>排名</span><span>代码</span><span>名称</span>
            <span class="c sortable" :class="{ on: sortKey === 'price' }" :title="SORT_TIP" @click="toggleSort('price')">现价{{ arrow('price') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'change' }" :title="SORT_TIP" @click="toggleSort('change')">涨跌额{{ arrow('change') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'pct' }" :title="SORT_TIP" @click="toggleSort('pct')">涨跌幅{{ arrow('pct') }}</span>
            <span class="c">最高</span><span class="c">最低</span>
            <span class="c sortable" :class="{ on: sortKey === 'amount' }" :title="SORT_TIP" @click="toggleSort('amount')">成交额{{ arrow('amount') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'market_cap' }" :title="SORT_TIP" @click="toggleSort('market_cap')">总市值{{ arrow('market_cap') }}</span>
          </div>
          <div v-for="(it, i) in rows" :key="it.code" class="us-row">
            <span class="muted">#{{ i + 1 }}</span>
            <a class="us-code chart-link" :href="eastmoneyUsUrl(it.code)" target="_blank" rel="noopener noreferrer" title="在东方财富查看K线">{{ it.code }}</a>
            <a class="us-name chart-link" :href="eastmoneyUsUrl(it.code)" target="_blank" rel="noopener noreferrer" title="在东方财富查看K线">{{ it.name }}</a>
            <span class="c">{{ fmtNum(it.price) }}</span>
            <span class="c" :class="tone(it.change)">
              {{ it.change == null ? '—' : `${it.change >= 0 ? '+' : ''}${fmtNum(it.change)}` }}
            </span>
            <span class="c" :class="tone(it.pct)">{{ fmtPct(it.pct) }}</span>
            <span class="c muted">{{ fmtNum(it.high) }}</span>
            <span class="c muted">{{ fmtNum(it.low) }}</span>
            <span class="c muted">{{ fmtUsdCn(it.amount) }}</span>
            <span class="c muted">{{ fmtUsdCn(it.market_cap) }}</span>
          </div>
        </div>
      </section>
    </template>
  </div>
</template>

<style scoped>
.page { display: flex; flex-direction: column; gap: 12px; }
.us-banner {
  display: flex; flex-wrap: wrap; align-items: center; gap: 4px 18px;
  padding: 8px 12px; font-size: 12px; line-height: 1.6;
  border: 1px solid var(--border); border-radius: 8px;
  background: color-mix(in srgb, var(--accent, #58a6ff) 6%, transparent);
}
.us-mini { font-size: 11px; padding: 2px 8px; }
.us-mini.on { color: var(--accent, #58a6ff); font-weight: 600; }
.us-alert {
  padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--danger, #f85149); color: var(--danger, #f85149);
}
.us-stale {
  padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--warn, #d29922); color: var(--warn, #d29922);
}
.us-empty { padding: 40px 12px; text-align: center; color: var(--text-dim); font-size: 13px; }

.us-kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 10px; }
.us-kpi {
  display: flex; flex-direction: column; gap: 4px;
  padding: 10px 12px; border: 1px solid var(--border); border-radius: 8px;
}
.us-kpi-name { font-size: 12px; }
.us-kpi-price { font-size: 22px; font-weight: 700; font-variant-numeric: tabular-nums; }
.us-kpi-sub { font-size: 11px; font-variant-numeric: tabular-nums; }

.us-breadth {
  display: flex; flex-wrap: wrap; gap: 4px 18px; padding: 0 2px;
  font-size: 12px; font-variant-numeric: tabular-nums;
}

.us-panel { padding: 10px 12px 12px; }
.us-title {
  display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
  gap: 6px 12px; font-size: 12px; margin-bottom: 10px;
}
.us-title > .muted { font-size: 11px; }
.us-sorts { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
.us-search {
  width: 132px; padding: 2px 7px; font-size: 12px;
  background: var(--bg); color: var(--text);
  border: 1px solid var(--border); border-radius: 4px;
}
.us-search:focus { border-color: var(--accent); outline: none; }
.us-match { font-size: 11px; white-space: nowrap; }
.us-no-data { padding: 16px 0; text-align: center; font-size: 12px; color: var(--text-dim); }
.us-table { overflow-x: auto; }
.us-row {
  display: grid;
  grid-template-columns: 44px 64px minmax(96px, 1.2fr) repeat(7, minmax(72px, 0.8fr));
  align-items: center; gap: 6px;
  padding: 5px 6px; font-size: 12px; min-width: 800px;
  font-variant-numeric: tabular-nums; border-radius: 4px;
}
.us-row:nth-child(even) { background: var(--bg-soft, transparent); }
.us-head { font-size: 11px; color: var(--text-dim); border-bottom: 1px solid var(--border); }
.us-head .sortable { cursor: pointer; user-select: none; white-space: nowrap; transition: color 0.15s; }
.us-head .sortable:hover { color: var(--accent, #58a6ff); }
.us-head .sortable.on { color: var(--accent, #58a6ff); font-weight: 600; }
.us-code { font-family: ui-monospace, monospace; }
.us-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chart-link { color: inherit; text-decoration: none; }
.chart-link:hover { color: var(--accent, #58a6ff); text-decoration: underline; }
.c { text-align: center; }

.up { color: var(--up, #f85149); }
.down { color: var(--down, #3fb950); }

@media (max-width: 768px) {
  .us-kpis { grid-template-columns: repeat(2, 1fr); }
  .us-kpi-price { font-size: 18px; }
}
</style>
