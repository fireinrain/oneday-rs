<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { api, type CryptoMarketResult, type CryptoQuote } from '../api'
import { usePoll } from '../composables/usePoll'
import TreemapHeat from '../components/TreemapHeat.vue'
import { fmtUsdCn } from '../utils/formatMoney'
import { coinglassUrl } from '../utils/chartLinks'
import { SORT_TIP, useQuoteSort, type QuoteSortKey } from '../composables/useQuoteSort'

// CoinLore 免费源只有「当下」：后端 15s 缓存，前端 15s 轮询；页面不可用时 usePoll 自动停。
const data = ref<CryptoMarketResult | null>(null)
const err = ref('')
const refreshing = ref(false)
// 明细排序：表头与右上角按钮共用一份三态状态（降序 → 升序 → 取消）
const { sortKey, toggleSort, clearSort, arrow, sorted: rows } = useQuoteSort<CryptoQuote>(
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
    const r = await api.cryptoSnapshot()
    if (mine !== seq) return
    data.value = r
    err.value = r.error || ''
  } catch (e: any) {
    if (mine !== seq) return
    err.value = e?.message || '数字行情获取失败'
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

const coins = computed(() => data.value?.coins ?? [])
const global = computed(() => data.value?.global ?? null)
const breadth = computed(() => data.value?.breadth ?? null)
const btc = computed(() => coins.value.find((c) => c.code === 'BTC') ?? null)
const eth = computed(() => coins.value.find((c) => c.code === 'ETH') ?? null)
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
  if (!tokens.length) return coins.value
  return coins.value.filter((it) => {
    const text = `${it.code} ${it.name || ''}`.toLowerCase()
    return tokens.every((t) => text.includes(t))
  })
})

// 热力图由 TreemapHeat 按市值定面积并稳定排序；明细的 rows 来自 useQuoteSort，
// 取消排序时保持接口原始顺序（后端已按市值降序）。

const fmtPct = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
const fmtPlainPct = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v.toFixed(2)}%`
// 加密货币单价跨度极大（BTC 5.8 万 / USDT 0.998 / 小币 0.0000123），按量级切精度
const fmtPrice = (v: number | null | undefined): string => {
  if (v == null || Number.isNaN(v)) return '—'
  const a = Math.abs(v)
  if (a >= 1000) return v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })
  if (a >= 1) return v.toFixed(2)
  if (a >= 0.01) return v.toFixed(4)
  if (a >= 0.0001) return v.toFixed(6)
  return v.toFixed(8)
}
const tone = (v: number | null | undefined): string => (v == null ? '' : v >= 0 ? 'up' : 'down')

function tileTitle(it: CryptoQuote): string {
  return `${it.name}（${it.code}）\n市值排名 #${it.rank ?? '—'}\n现价 ${fmtPrice(it.price)}  24h ${fmtPct(it.pct)}\n1h ${fmtPct(it.pct_1h)} / 7d ${fmtPct(it.pct_7d)}\n24h成交额 ${fmtUsdCn(it.amount)}  总市值 ${fmtUsdCn(it.market_cap)}\n抓取时间 ${it.updated_at || '—'}（北京时间）`
}
</script>

<template>
  <div class="page">
    <div class="cr-banner">
      <span>
        <b>加密观察</b>：价格与 24h 涨跌来自 Gate.io 实时行情，市值榜与元数据来自 CoinLore，
        按市值取前 {{ data?.pool_size || 60 }} 加密货币（含稳定币）；后端缓存 15s、
        页面可见时同步轮询，切走自动停。1h/7d 与全市场概览仍来自 CoinLore。
        成交额/总市值单位为美元。点击代码/名称在 Coinglass 中文站看币价与合约数据。
      </span>
      <span class="muted">抓取时间 {{ data?.updated_at || '—' }}（<b>北京时间</b>）</span>
      <button class="ghost cr-mini" :disabled="refreshing" @click="refresh">
        {{ refreshing ? '刷新中…' : '刷新' }}
      </button>
    </div>

    <div v-if="data?.stale" class="cr-stale">
      当前行情源无返回，展示的是上次成功抓取的快照（截至 {{ data.updated_at || '未知' }}，北京时间）。
    </div>
    <div v-else-if="err" class="cr-alert">{{ err }}</div>
    <div v-if="!data" class="cr-empty"><span class="spin" />加载中…</div>

    <template v-else>
      <div class="cr-kpis">
        <div class="cr-kpi">
          <div class="cr-kpi-name">全市场总市值 <span class="muted">{{ global?.coins_count ?? '—' }} 种</span></div>
          <div class="cr-kpi-price">{{ fmtUsdCn(global?.total_mcap) }}</div>
          <div class="cr-kpi-sub" :class="tone(global?.mcap_change)">24h {{ fmtPct(global?.mcap_change) }}</div>
        </div>
        <div class="cr-kpi">
          <div class="cr-kpi-name">全市场 24h 成交额 <span class="muted">USD</span></div>
          <div class="cr-kpi-price">{{ fmtUsdCn(global?.total_volume) }}</div>
          <div class="cr-kpi-sub" :class="tone(global?.volume_change)">24h {{ fmtPct(global?.volume_change) }}</div>
        </div>
        <div class="cr-kpi">
          <div class="cr-kpi-name">BTC 占比 <span class="muted">BTC</span></div>
          <div class="cr-kpi-price">{{ fmtPlainPct(global?.btc_d) }}</div>
          <div class="cr-kpi-sub" :class="tone(btc?.pct)">BTC {{ fmtPrice(btc?.price) }} · {{ fmtPct(btc?.pct) }}</div>
        </div>
        <div class="cr-kpi">
          <div class="cr-kpi-name">ETH 占比 <span class="muted">ETH</span></div>
          <div class="cr-kpi-price">{{ fmtPlainPct(global?.eth_d) }}</div>
          <div class="cr-kpi-sub" :class="tone(eth?.pct)">ETH {{ fmtPrice(eth?.price) }} · {{ fmtPct(eth?.pct) }}</div>
        </div>
      </div>

      <div v-if="breadth" class="cr-breadth">
        <span>样本 {{ coins.length }} 只</span>
        <span class="up">上涨 {{ breadth.up }}</span>
        <span class="down">下跌 {{ breadth.down }}</span>
        <span class="muted">平盘 {{ breadth.flat }}</span>
        <span>平均涨跌 <b :class="tone(breadth.avg_pct)">{{ fmtPct(breadth.avg_pct) }}</b></span>
        <span class="muted">（24h）</span>
      </div>

      <section class="panel cr-panel">
        <div class="cr-title">
          <b>市值热力图</b>
          <span class="muted">方块面积按总市值（开方压缩 + 最小面积保底，兼顾小币可见），颜色深浅表示 24h 涨跌（红涨 / 绿跌），悬停看明细；按市值固定排序，刷新不重排</span>
        </div>
        <TreemapHeat :items="coins" value-key="market_cap" :title-of="tileTitle" :href-of="coinglassUrl" />
      </section>

      <section class="panel cr-panel">
        <div class="cr-title">
          <b>币种明细</b>
          <span class="cr-sorts">
            <button class="ghost cr-mini" :class="{ on: searchOpen || !!keyword }" title="按代码或名称搜索列表内的币种" @click="toggleSearch">🔍 搜索</button>
            <input
              v-if="searchOpen"
              ref="searchEl"
              v-model="keyword"
              class="cr-search"
              type="search"
              placeholder="代码 / 名称"
              @keyup.esc="closeSearch"
            />
            <button
              v-for="b in SORT_BUTTONS"
              :key="b.key"
              class="ghost cr-mini"
              :class="{ on: sortKey === b.key }"
              :title="SORT_TIP"
              @click="toggleSort(b.key)"
            >{{ b.label }}{{ arrow(b.key) }}</button>
            <button v-if="sortKey" class="ghost cr-mini" title="恢复接口默认顺序" @click="clearSort">取消排序</button>
            <span v-if="keyword" class="muted cr-match">匹配 {{ rows.length }} / {{ coins.length }}</span>
          </span>
        </div>
        <div v-if="!rows.length" class="cr-no-data">没有匹配的代码或名称</div>
        <div class="cr-table">
          <div class="cr-row cr-head">
            <span>排名</span><span>代码</span><span>名称</span>
            <span class="c sortable" :class="{ on: sortKey === 'price' }" :title="SORT_TIP" @click="toggleSort('price')">现价{{ arrow('price') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'change' }" :title="SORT_TIP" @click="toggleSort('change')">涨跌额{{ arrow('change') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'pct' }" :title="SORT_TIP" @click="toggleSort('pct')">24h{{ arrow('pct') }}</span>
            <span class="c">1h</span><span class="c">7d</span>
            <span class="c sortable" :class="{ on: sortKey === 'amount' }" :title="SORT_TIP" @click="toggleSort('amount')">24h成交额{{ arrow('amount') }}</span>
            <span class="c sortable" :class="{ on: sortKey === 'market_cap' }" :title="SORT_TIP" @click="toggleSort('market_cap')">总市值{{ arrow('market_cap') }}</span>
          </div>
          <div v-for="it in rows" :key="it.code" class="cr-row">
            <span class="muted">#{{ it.rank }}</span>
            <a class="cr-code chart-link" :href="coinglassUrl(it.code)" target="_blank" rel="noopener noreferrer" title="在 Coinglass 中文站看币价与合约数据">{{ it.code }}</a>
            <a class="cr-name chart-link" :href="coinglassUrl(it.code)" target="_blank" rel="noopener noreferrer" title="在 Coinglass 中文站看币价与合约数据">{{ it.name }}</a>
            <span class="c">{{ fmtPrice(it.price) }}</span>
            <span class="c" :class="tone(it.change)">
              {{ it.change == null ? '—' : `${it.change >= 0 ? '+' : ''}${fmtPrice(it.change)}` }}
            </span>
            <span class="c" :class="tone(it.pct)">{{ fmtPct(it.pct) }}</span>
            <span class="c" :class="tone(it.pct_1h)">{{ fmtPct(it.pct_1h) }}</span>
            <span class="c" :class="tone(it.pct_7d)">{{ fmtPct(it.pct_7d) }}</span>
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
.cr-banner {
  display: flex; flex-wrap: wrap; align-items: center; gap: 4px 18px;
  padding: 8px 12px; font-size: 12px; line-height: 1.6;
  border: 1px solid var(--border); border-radius: 8px;
  background: color-mix(in srgb, var(--accent, #58a6ff) 6%, transparent);
}
.cr-mini { font-size: 11px; padding: 2px 8px; }
.cr-mini.on { color: var(--accent, #58a6ff); font-weight: 600; }
.cr-alert {
  padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--danger, #f85149); color: var(--danger, #f85149);
}
.cr-stale {
  padding: 8px 12px; font-size: 12px; border-radius: 6px;
  border: 1px solid var(--warn, #d29922); color: var(--warn, #d29922);
}
.cr-empty { padding: 40px 12px; text-align: center; color: var(--text-dim); font-size: 13px; }

.cr-kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 10px; }
.cr-kpi {
  display: flex; flex-direction: column; gap: 4px;
  padding: 10px 12px; border: 1px solid var(--border); border-radius: 8px;
}
.cr-kpi-name { font-size: 12px; }
.cr-kpi-price { font-size: 22px; font-weight: 700; font-variant-numeric: tabular-nums; }
.cr-kpi-sub { font-size: 11px; font-variant-numeric: tabular-nums; }

.cr-breadth {
  display: flex; flex-wrap: wrap; gap: 4px 18px; padding: 0 2px;
  font-size: 12px; font-variant-numeric: tabular-nums;
}

.cr-panel { padding: 10px 12px 12px; }
.cr-title {
  display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between;
  gap: 6px 12px; font-size: 12px; margin-bottom: 10px;
}
.cr-title > .muted { font-size: 11px; }
.cr-sorts { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
.cr-search {
  width: 132px; padding: 2px 7px; font-size: 12px;
  background: var(--bg); color: var(--text);
  border: 1px solid var(--border); border-radius: 4px;
}
.cr-search:focus { border-color: var(--accent); outline: none; }
.cr-match { font-size: 11px; white-space: nowrap; }
.cr-no-data { padding: 16px 0; text-align: center; font-size: 12px; color: var(--text-dim); }
.cr-table { overflow-x: auto; }
.cr-row {
  display: grid;
  grid-template-columns: 44px 58px minmax(88px, 1.2fr) repeat(7, minmax(80px, 0.8fr));
  align-items: center; gap: 6px;
  padding: 5px 6px; font-size: 12px; min-width: 862px;
  font-variant-numeric: tabular-nums; border-radius: 4px;
}
.cr-row:nth-child(even) { background: var(--bg-soft, transparent); }
.cr-head { font-size: 11px; color: var(--text-dim); border-bottom: 1px solid var(--border); }
.cr-head .sortable { cursor: pointer; user-select: none; white-space: nowrap; transition: color 0.15s; }
.cr-head .sortable:hover { color: var(--accent, #58a6ff); }
.cr-head .sortable.on { color: var(--accent, #58a6ff); font-weight: 600; }
.cr-code { font-family: ui-monospace, monospace; }
.cr-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.chart-link { color: inherit; text-decoration: none; }
.chart-link:hover { color: var(--accent, #58a6ff); text-decoration: underline; }
.c { text-align: center; }

.up { color: var(--up, #f85149); }
.down { color: var(--down, #3fb950); }

@media (max-width: 768px) {
  .cr-kpis { grid-template-columns: repeat(2, 1fr); }
  .cr-kpi-price { font-size: 18px; }
}
</style>
