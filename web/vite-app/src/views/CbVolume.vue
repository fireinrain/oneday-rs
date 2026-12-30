<script setup lang="ts">
import { computed, ref } from 'vue'
import { api, type CbVolumeItem, type CbVolumeResult, type WatchlistQuote } from '../api'
import { useMarketPoll, usePoll } from '../composables/usePoll'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import EmChartModal from '../components/EmChartModal.vue'

// 「转债 / 正股」切换只改展示口径：同一批放量事件，转债视角看转债行情，
// 正股视角看对应正股行情；另一侧涨幅常驻一列，方便对照联动。
type ViewMode = 'bond' | 'stock'
const mode = ref<ViewMode>('bond')

const result = ref<CbVolumeResult | null>(null)
const quotes = ref<Record<string, WatchlistQuote>>({})
const loading = ref(false)
const refreshing = ref(false)
const err = ref('')
const quoteErr = ref('')
const selectedSlot = ref(0)
const emModal = ref<{ code: string; name: string; market: number } | null>(null)

// 自选切换走共享 composable：状态按 code 记、跨页面一致，并支持再点一次移除。
const wl = useWatchlistToggle()

const items = computed(() => result.value?.items ?? [])
const slots = computed(() => result.value?.slots ?? [])
const currentItems = computed(() => items.value.filter((x) => x.slot === selectedSlot.value))
const asOf = computed(() => fmtDate(result.value?.as_of ?? ''))

// 现价轮询同时带上转债与正股：切换视角时不需要再等一轮 5s。
const quoteCodes = computed(() => {
  const set = new Set<string>()
  for (const it of items.value) {
    if (it.code) set.add(it.code)
    if (it.stock_code) set.add(it.stock_code)
  }
  return [...set]
})

function displayCode(it: CbVolumeItem): string {
  return mode.value === 'bond' ? it.code : (it.stock_code || it.code)
}
function displayName(it: CbVolumeItem): string {
  return mode.value === 'bond'
    ? (it.name || it.code)
    : (it.stock_name || it.stock_code || it.code)
}
function displayMarket(it: CbVolumeItem): number {
  const m = mode.value === 'bond' ? it.market : it.stock_market
  return m === 0 ? 0 : 1
}
function otherCode(it: CbVolumeItem): string {
  return mode.value === 'bond' ? (it.stock_code || '') : it.code
}
function otherName(it: CbVolumeItem): string {
  return mode.value === 'bond'
    ? (it.stock_name || it.stock_code || '')
    : (it.name || it.code)
}
function otherMarket(it: CbVolumeItem): number {
  const m = mode.value === 'bond' ? it.stock_market : it.market
  return m === 0 ? 0 : 1
}
function quoteOf(it: CbVolumeItem): WatchlistQuote | undefined {
  return quotes.value[displayCode(it)]
}
function otherPct(it: CbVolumeItem): number | null | undefined {
  const c = otherCode(it)
  return c ? quotes.value[c]?.pct : null
}

// 档位内平均涨跌按当前视角取数，没有行情的按缺失处理（不计入分母）。
function slotAvgPct(slot: number): number | null {
  const pcts: number[] = []
  for (const it of items.value) {
    if (it.slot !== slot) continue
    const p = quoteOf(it)?.pct
    if (typeof p === 'number' && !Number.isNaN(p)) pcts.push(p)
  }
  if (!pcts.length) return null
  return pcts.reduce((a, b) => a + b, 0) / pcts.length
}

type SortKey = 'quotePrice' | 'quotePct' | 'otherPct' | 'volDate' | 'dayPct' | 'times' | 'amount' | 'ratio'
const sortKey = ref<SortKey | ''>('')
const sortDir = ref<'asc' | 'desc'>('desc')

function sortValue(it: CbVolumeItem, key: SortKey): number | null {
  switch (key) {
    case 'quotePrice': return quoteOf(it)?.price ?? null
    case 'quotePct': return quoteOf(it)?.pct ?? null
    case 'otherPct': return otherPct(it) ?? null
    case 'volDate': { const d = Number(it.vol_date); return Number.isFinite(d) ? d : null }
    case 'dayPct': return it.pct
    case 'times': return it.times
    case 'amount': return it.amount
    case 'ratio': return it.ratio
  }
}
function toggleSort(k: SortKey) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else { sortKey.value = k; sortDir.value = 'desc' }
}
function clearSort() { sortKey.value = ''; sortDir.value = 'desc' }
function sortArrow(k: SortKey): string {
  return sortKey.value !== k ? '' : sortDir.value === 'desc' ? ' ▼' : ' ▲'
}
const sortedItems = computed(() => {
  const base = currentItems.value
  const k = sortKey.value
  if (!k) return base
  const dir = sortDir.value === 'desc' ? -1 : 1
  return [...base].sort((a, b) => {
    const va = sortValue(a, k)
    const vb = sortValue(b, k)
    const na = va == null || Number.isNaN(va)
    const nb = vb == null || Number.isNaN(vb)
    if (na && nb) return 0
    if (na) return 1
    if (nb) return -1
    return va! < vb! ? -dir : va! > vb! ? dir : 0
  })
})

const fmtPct = (v: number | null | undefined): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
const pctClass = (v: number | null | undefined): string => (v == null ? '' : v >= 0 ? 'up' : 'down')
const fmtNum = (v: number | null | undefined, digits = 2): string =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(digits)
const fmtDate = (d: string): string =>
  d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : d || '—'
const fmtAmount = (v: number | null | undefined): string => {
  if (v == null || Number.isNaN(v)) return '—'
  if (Math.abs(v) >= 1e8) return `${(v / 1e8).toFixed(2)}亿`
  if (Math.abs(v) >= 1e4) return `${(v / 1e4).toFixed(0)}万`
  return v.toFixed(0)
}
const fmtTime = (t?: string): string => (t && t.length >= 14 ? `${t.slice(8, 10)}:${t.slice(10, 12)}` : '')

async function loadPool() {
  loading.value = !result.value
  try {
    result.value = await api.cbVolumePool()
    err.value = ''
    if (!slots.value.some((s) => s.slot === selectedSlot.value)) selectedSlot.value = 0
    void loadQuotes()
  } catch (e: any) {
    err.value = e?.message || '加载可转债放量池失败'
  } finally {
    loading.value = false
  }
}

async function loadQuotes() {
  if (!quoteCodes.value.length) return
  try {
    const r = await api.watchlistQuote(quoteCodes.value)
    quotes.value = r.quotes ?? {}
    quoteErr.value = ''
  } catch {
    quoteErr.value = '⚠ 实时行情获取失败，下列现价可能非实时'
  }
}

// 观察池按日更落库、后端缓存 5 分钟，5min 拉一次即可；现价盘中 5s/午休 30s/收盘停止。
usePoll(loadPool, { interval: 300000, mode: 'timeout' })
useMarketPoll(loadQuotes, { open: 5000, lunch: 30000, closed: null, immediate: false })

async function refreshAll() {
  refreshing.value = true
  try {
    await api.cbVolumeBackfill(true)
    await loadPool()
    await loadQuotes()
  } catch (e: any) {
    err.value = e?.message || '重扫可转债放量失败'
  } finally {
    refreshing.value = false
  }
}

async function addToWatchlist(it: CbVolumeItem) {
  await wl.toggle(displayCode(it), displayName(it))
}
</script>

<template>
  <div>
    <div v-if="err.trim()" class="cv-alert">{{ err }}</div>
    <div class="cv-banner">
      <span><b>曾放量</b> = 当日成交额 ≥ 前 10 交易日中位数 ×3 且 ≥ 1 亿元</span>
      <span class="muted">观察期：最近 15 个交易日滚动 · 档位相对最近交易日 {{ asOf }}</span>
      <span class="muted">共 {{ items.length }} 只</span>
      <span class="cv-mode">
        <button :class="{ on: mode === 'bond' }" @click="mode = 'bond'">转债</button>
        <button :class="{ on: mode === 'stock' }" @click="mode = 'stock'">正股</button>
      </span>
      <button v-if="sortKey" class="ghost cv-mini" @click="clearSort" title="恢复默认顺序">清除排序</button>
      <button class="ghost cv-mini" :disabled="loading" @click="loadPool">{{ loading ? '刷新中…' : '刷新' }}</button>
      <button class="ghost cv-mini" :disabled="refreshing" title="重新扫描全市场转债日线（约数秒）" @click="refreshAll">
        {{ refreshing ? '重扫中…' : '重扫' }}
      </button>
    </div>

    <div class="wl-layout">
      <aside class="wl-sidebar panel">
        <div class="wl-sidebar-head"><span>触发档位</span></div>
        <div class="wl-group-list">
          <div
            v-for="s in slots"
            :key="s.slot"
            class="wl-group-item cv-slot"
            :class="{ active: selectedSlot === s.slot }"
            @click="selectedSlot = s.slot"
          >
            <div class="wl-group-row"><div class="wl-group-name">{{ s.label }}</div></div>
            <div class="wl-group-meta">
              <span class="muted" style="font-size: 11px">{{ s.count }}只</span>
              <span :class="pctClass(slotAvgPct(s.slot))" style="font-size: 11px">{{
                slotAvgPct(s.slot) == null ? '—' : fmtPct(slotAvgPct(s.slot) as number)
              }}</span>
            </div>
          </div>
        </div>
        <div class="cv-side-note muted">
          每只转债只归入最近一次放量的档位；「15日次数」是观察窗内累计放量次数。
          「转债 / 正股」只切展示视角，档位与次数按转债计算。
        </div>
      </aside>

      <section class="wl-main">
        <div v-if="loading && !result" class="empty"><span class="spin" />加载中…</div>
        <div v-else-if="!currentItems.length" class="panel">
          <p class="muted" style="padding: 18px 0; text-align: center">
            该档位暂无显著放量的可转债。数据由每日日更扫描落库，点上方「重扫」可立即补一次。
          </p>
        </div>
        <div v-else class="panel">
          <div v-if="quoteErr.trim()" class="cv-alert cv-inline">{{ quoteErr }}</div>
          <div class="wl-table">
            <div class="wl-head cv-head">
              <span>{{ mode === 'bond' ? '可转债' : '正股' }}</span>
              <span class="cv-hgroup">
                <span class="cv-sortable" :class="{ on: sortKey === 'quotePrice' }" title="按现价排序" @click="toggleSort('quotePrice')">现价{{ sortArrow('quotePrice') }}</span>
                <span class="muted">/</span>
                <span class="cv-sortable" :class="{ on: sortKey === 'quotePct' }" title="按涨跌排序" @click="toggleSort('quotePct')">涨跌{{ sortArrow('quotePct') }}</span>
              </span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'otherPct' }" title="按另一侧涨幅排序" @click="toggleSort('otherPct')">
                {{ mode === 'bond' ? '正股涨幅' : '转债涨幅' }}{{ sortArrow('otherPct') }}
              </span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'volDate' }" title="按放量日排序" @click="toggleSort('volDate')">放量日{{ sortArrow('volDate') }}</span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'dayPct' }" title="按放量日涨幅排序" @click="toggleSort('dayPct')">当日涨幅{{ sortArrow('dayPct') }}</span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'ratio' }" title="按放量倍数排序" @click="toggleSort('ratio')">倍数{{ sortArrow('ratio') }}</span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'amount' }" title="按放量日成交额排序" @click="toggleSort('amount')">成交额{{ sortArrow('amount') }}</span>
              <span class="cv-sortable cv-hcell" :class="{ on: sortKey === 'times' }" title="按15日放量次数排序" @click="toggleSort('times')">15日次数{{ sortArrow('times') }}</span>
              <span>操作</span>
            </div>
            <div
              v-for="it in sortedItems"
              :key="it.code"
              class="wl-row cv-row clickable-row"
              @click="emModal = { code: displayCode(it), name: displayName(it), market: displayMarket(it) }"
            >
              <div class="wl-c-name">
                <div class="wl-name">
                  <span>{{ displayName(it) }}</span>
                  <span class="muted wl-dot">·</span>
                  <span class="muted wl-code">{{ displayCode(it) }}</span>
                </div>
                <div
                  v-if="otherCode(it)"
                  class="cv-other"
                  @click.stop="emModal = { code: otherCode(it), name: otherName(it), market: otherMarket(it) }"
                >
                  {{ mode === 'bond' ? '正股' : '转债' }} · {{ otherName(it) }} <span class="muted">{{ otherCode(it) }}</span>
                </div>
              </div>
              <div class="wl-c-num">
                <span v-if="quoteOf(it)" style="font-size: 14px">{{ fmtNum(quoteOf(it)?.price) }}</span>
                <span v-else class="muted" style="font-size: 13px">—</span>
                <span :class="pctClass(quoteOf(it)?.pct)" style="font-size: 12px">
                  {{ quoteOf(it) ? fmtPct(quoteOf(it)?.pct) : '—' }}
                  <span v-if="quoteOf(it)" class="muted" style="font-size: 10px">{{ fmtTime(quoteOf(it)?.time) }}</span>
                </span>
              </div>
              <span class="cv-cell" :class="pctClass(otherPct(it))" style="font-size: 12px">{{ fmtPct(otherPct(it)) }}</span>
              <span class="cv-cell muted" style="font-size: 12px">{{ fmtDate(it.vol_date) }}</span>
              <span class="cv-cell" :class="pctClass(it.pct)" style="font-size: 12px">{{ fmtPct(it.pct) }}</span>
              <span class="cv-cell cv-hot" style="font-size: 12px">{{ fmtNum(it.ratio, 1) }}×</span>
              <span class="cv-cell" style="font-size: 12px">{{ fmtAmount(it.amount) }}</span>
              <span class="cv-cell" :class="it.times > 1 ? 'cv-hot' : ''" style="font-size: 12px">{{ it.times }}</span>
              <div class="wl-c-op">
                <button
                  class="ghost cv-mini"
                  :class="{ on: wl.isAdded(displayCode(it)) }"
                  :disabled="wl.isPending(displayCode(it))"
                  :title="wl.isAdded(displayCode(it)) ? '再点一次移出自选' : '加入自选观察'"
                  @click.stop="addToWatchlist(it)"
                >{{ wl.labelFor(displayCode(it)) }}</button>
              </div>
            </div>
          </div>
          <p class="muted" style="font-size: 11px; margin-top: 8px">
            「放量日 / 倍数 / 成交额 / 当日涨幅」是触发那天的快照；现价与两侧涨幅为实时行情。
            单击行查看东方财富分时 / K 线，点转债/正股的小字看另一侧。数据来自本地放量池，15 个交易日后自动移出。
          </p>
        </div>
      </section>
    </div>

    <EmChartModal :show="!!emModal" :code="emModal?.code ?? ''" :name="emModal?.name" :market="emModal?.market" wide @close="emModal = null" />
  </div>
</template>

<style scoped>
.cv-banner {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px 16px;
  padding: 8px 12px;
  margin-bottom: 12px;
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  background: color-mix(in srgb, var(--accent, #58a6ff) 6%, transparent);
  font-size: 12px;
}
.cv-banner > span:last-child { margin-left: auto; }
.cv-alert {
  padding: 8px 12px;
  margin-bottom: 10px;
  border: 1px solid var(--danger, #f85149);
  border-radius: 6px;
  color: var(--danger, #f85149);
  font-size: 12px;
}
.cv-inline { margin-bottom: 8px; }
.cv-mode { display: inline-flex; border: 1px solid var(--border, #30363d); border-radius: 6px; overflow: hidden; }
.cv-mode button { border: 0; border-radius: 0; padding: 3px 12px; font-size: 12px; background: transparent; color: var(--muted, #8b949e); font-weight: 500; }
.cv-mode button:hover { color: var(--text); background: var(--bg-soft); filter: none; }
.cv-mode button.on { background: var(--accent, #58a6ff); color: #fff; font-weight: 600; }
.cv-mode button.on:hover { filter: brightness(1.1); }

.wl-layout { display: grid; grid-template-columns: 240px 1fr; gap: 12px; align-items: start; }
.wl-sidebar { padding: 10px; }
.wl-sidebar-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; font-weight: 600; }
.wl-group-list { display: flex; flex-direction: column; gap: 4px; }
.wl-group-item { padding: 6px 8px 16px 8px; border-radius: 6px; cursor: pointer; border: 1px solid transparent; position: relative; min-height: 42px; }
.wl-group-item:hover { background: var(--bg-soft); }
.wl-group-item.active { border-color: var(--accent, #58a6ff); background: color-mix(in srgb, var(--accent, #58a6ff) 12%, transparent); }
.wl-group-row { display: flex; align-items: flex-start; gap: 6px; min-height: 20px; }
.wl-group-name { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wl-group-meta { position: absolute; right: 6px; bottom: 4px; display: flex; align-items: center; gap: 6px; font-size: 11px; }
.cv-side-note { font-size: 11px; line-height: 1.5; padding: 8px 4px 2px; }
.wl-main { min-width: 0; }

.wl-table { display: flex; flex-direction: column; gap: 2px; }
.wl-head, .wl-row {
  display: grid;
  grid-template-columns: minmax(150px, 1.6fr) minmax(100px, 1.1fr) 92px 92px 88px 76px 100px 76px 96px;
  align-items: center;
  gap: 8px;
  padding: 5px 10px;
}
.wl-head { font-size: 11px; color: var(--muted, #8b949e); }
.cv-hgroup { display: flex; align-items: center; justify-content: center; gap: 3px; white-space: nowrap; }
.cv-hcell { text-align: center; }
.cv-sortable { cursor: pointer; user-select: none; transition: color 0.15s; white-space: nowrap; }
.cv-sortable:hover { color: var(--accent, #58a6ff); }
.cv-sortable.on { color: var(--accent, #58a6ff); font-weight: 600; }
.wl-row { border-radius: 6px; line-height: 1.25; }
.cv-cell { text-align: center; font-variant-numeric: tabular-nums; }
.cv-hot { color: var(--accent, #58a6ff); font-weight: 600; }
.clickable-row { cursor: pointer; }
.clickable-row:hover { background: var(--bg-soft); }
.wl-c-name { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.wl-c-num { display: flex; flex-direction: column; line-height: 1.3; }
/* 表头「操作」是普通 span（左对齐），按钮必须靠左才与表头同列。
   勿照搬 Watchlist.vue 主列表：那里表头也带 wl-c-op，整体是右对齐。 */
.wl-c-op { display: flex; gap: 6px; justify-content: flex-start; }
.wl-name { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.wl-dot { margin: 0 4px; }
.cv-other { font-size: 11px; color: var(--muted, #8b949e); cursor: pointer; overflow: hidden; text-overflow: ellipsis; }
.cv-other:hover { color: var(--accent, #58a6ff); }
.cv-mini { font-size: 11px; padding: 2px 8px; }
.cv-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.cv-mini:disabled { opacity: 0.5; cursor: default; }
@media (max-width: 768px) {
  .wl-table { overflow-x: auto; -webkit-overflow-scrolling: touch; }
  .wl-head, .wl-row { min-width: 1080px; }
}
@media (max-width: 900px) {
  .wl-layout { grid-template-columns: 1fr; }
}
</style>