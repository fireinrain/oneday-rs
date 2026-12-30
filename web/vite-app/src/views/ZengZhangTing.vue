<script setup lang="ts">
import { computed, ref } from 'vue'
import { api, type WatchlistQuote, type ZengZtItem, type ZengZtResult } from '../api'
import { useMarketPoll, usePoll } from '../composables/usePoll'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'

const result = ref<ZengZtResult | null>(null)
const quotes = ref<Record<string, WatchlistQuote>>({})
const loading = ref(false)
const err = ref('')
const quoteErr = ref('')
const selectedSlot = ref(0)
const klineModal = ref<{ code: string; name: string } | null>(null)
const emModal = ref<{ code: string; name: string } | null>(null)

// 自选切换走共享 composable（状态跨页面一致，并支持再点一次移除）。
const wl = useWatchlistToggle()

const items = computed(() => result.value?.items ?? [])
const slots = computed(() => result.value?.slots ?? [])
const currentItems = computed(() => items.value.filter((x) => x.slot === selectedSlot.value))
const codes = computed(() => items.value.map((x) => x.code))
const asOf = computed(() => fmtDate(result.value?.as_of ?? ''))

// 档位内个股的实时平均涨跌幅，口径与自选列表分组一致：
// 只取有有效 pct 的票，行情没到/字段缺失不按 0 计入分母。
function slotAvgPct(slot: number): number | null {
  const pcts: number[] = []
  for (const it of items.value) {
    if (it.slot !== slot) continue
    const p = quotes.value[it.code]?.pct
    if (typeof p === 'number' && !Number.isNaN(p)) pcts.push(p)
  }
  if (!pcts.length) return null
  return pcts.reduce((a, b) => a + b, 0) / pcts.length
}

// 表头点击排序：现价/涨跌取实时行情，其余取曾涨停当日快照。
// 空值（行情未到、字段缺失）永远排末尾，不受升降序影响。
type SortKey = 'quotePrice' | 'quotePct' | 'dayPct' | 'close' | 'limitPrice' | 'times' | 'breakCount' | 'turnover' | 'amount'
const sortKey = ref<SortKey | ''>('')
const sortDir = ref<'asc' | 'desc'>('desc')

function sortValue(it: ZengZtItem, key: SortKey): number | null {
  switch (key) {
    case 'quotePrice': return quotes.value[it.code]?.price ?? null
    case 'quotePct': return quotes.value[it.code]?.pct ?? null
    case 'dayPct': return it.pct
    case 'close': return it.price
    case 'limitPrice': return it.limit_price
    case 'times': return it.times
    case 'breakCount': return it.break_count
    case 'turnover': return it.turnover
    case 'amount': return it.amount
  }
}

function toggleSort(k: SortKey) {
  if (sortKey.value === k) sortDir.value = sortDir.value === 'desc' ? 'asc' : 'desc'
  else {
    sortKey.value = k
    sortDir.value = 'desc'
  }
}

function clearSort() {
  sortKey.value = ''
  sortDir.value = 'desc'
}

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

const fmtPct = (v: number | null | undefined): string => {
  if (v == null || Number.isNaN(v)) return '—'
  return `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
}
const pctClass = (v: number | null | undefined): string => (v == null ? '' : v >= 0 ? 'up' : 'down')
const fmtNum = (v: number | null | undefined, digits = 2): string =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(digits)
const fmtDate = (d: string): string => (d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : d || '—')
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
    result.value = await api.zengztPool()
    err.value = ''
    if (!slots.value.some((s) => s.slot === selectedSlot.value)) selectedSlot.value = 0
    void loadQuotes()
  } catch (e: any) {
    err.value = e?.message || '加载曾涨停池失败'
  } finally {
    loading.value = false
  }
}

async function loadQuotes() {
  if (!codes.value.length) return
  try {
    const r = await api.watchlistQuote(codes.value)
    quotes.value = r.quotes ?? {}
    quoteErr.value = ''
  } catch {
    // 行情停更要让用户知道屏幕上的现价不是实时的
    quoteErr.value = '⚠ 实时行情获取失败，下列现价可能非实时'
  }
}

// 观察池按日更落库，后端已缓存 5 分钟，5min 拉一次即可；现价盘中 5s/午休 30s/收盘停止。
usePoll(loadPool, { interval: 300000, mode: 'timeout' })
useMarketPoll(loadQuotes, { open: 5000, lunch: 30000, closed: null, immediate: false })

async function addToWatchlist(it: ZengZtItem) {
  await wl.toggle(it.code, it.name)
}
</script>

<template>
  <div>
    <div v-if="err.trim()" class="zz-alert">{{ err }}</div>
    <div class="zz-banner">
      <span><b>曾涨停</b> = 盘中触及涨停价但收盘回落、未真正封住（炸板池口径），非收盘封死的涨停</span>
      <span class="muted">观察期：最近 15 个交易日滚动 · 档位相对最近交易日 {{ asOf }}</span>
      <span class="muted">共 {{ items.length }} 只</span>
      <button v-if="sortKey" class="ghost wl-mini" @click="clearSort" title="恢复默认顺序">清除排序</button>
      <button class="ghost wl-mini" :disabled="loading" @click="loadPool">{{ loading ? '刷新中…' : '刷新' }}</button>
    </div>

    <div class="wl-layout">
      <aside class="wl-sidebar panel">
        <div class="wl-sidebar-head"><span>触发档位</span></div>
        <div class="wl-group-list">
          <div
            v-for="s in slots"
            :key="s.slot"
            class="wl-group-item zz-slot"
            :class="{ active: selectedSlot === s.slot }"
            @click="selectedSlot = s.slot"
          >
            <div class="wl-group-row">
              <div class="wl-group-name">{{ s.label }}</div>
            </div>
            <div class="wl-group-meta">
              <span class="muted" style="font-size: 11px">{{ s.count }}只</span>
              <span :class="pctClass(slotAvgPct(s.slot))" style="font-size: 11px">{{
                slotAvgPct(s.slot) == null ? '—' : fmtPct(slotAvgPct(s.slot) as number)
              }}</span>
            </div>
          </div>
        </div>
        <div class="zz-side-note muted">
          每只票只归入最近一次曾涨停的档位；「15日次数」是它在观察窗内累计触板次数。
        </div>
      </aside>

      <section class="wl-main">
        <div v-if="loading && !result" class="empty"><span class="spin" />加载中…</div>
        <div v-else-if="!currentItems.length" class="panel">
          <p class="muted" style="padding: 18px 0; text-align: center">
            该档位暂无曾涨停个股。数据来自炸板池，随每日日更自动滚动更新。
          </p>
        </div>
        <div v-else class="panel">
          <div v-if="quoteErr.trim()" class="zz-alert zz-inline">{{ quoteErr }}</div>
          <div class="wl-table">
            <div class="wl-head zz-head">
              <span>股票</span>
              <span class="zz-hgroup">
                <span class="zz-sortable" :class="{ on: sortKey === 'quotePrice' }" title="按现价排序" @click="toggleSort('quotePrice')">现价{{ sortArrow('quotePrice') }}</span>
                <span class="muted">/</span>
                <span class="zz-sortable" :class="{ on: sortKey === 'quotePct' }" title="按涨跌排序" @click="toggleSort('quotePct')">涨跌{{ sortArrow('quotePct') }}</span>
              </span>
              <span>曾涨停日</span>
              <span class="zz-sortable zz-hcell" :class="{ on: sortKey === 'dayPct' }" title="按曾涨停当日涨幅排序" @click="toggleSort('dayPct')">当日涨幅{{ sortArrow('dayPct') }}</span>
              <span class="zz-hgroup">
                <span class="zz-sortable" :class="{ on: sortKey === 'close' }" title="按曾涨停当日收盘价排序" @click="toggleSort('close')">收盘{{ sortArrow('close') }}</span>
                <span class="muted">/</span>
                <span class="zz-sortable" :class="{ on: sortKey === 'limitPrice' }" title="按当日涨停价排序" @click="toggleSort('limitPrice')">涨停价{{ sortArrow('limitPrice') }}</span>
              </span>
              <span class="zz-sortable zz-hcell" :class="{ on: sortKey === 'times' }" title="按15日曾涨停次数排序" @click="toggleSort('times')">15日次数{{ sortArrow('times') }}</span>
              <span class="zz-sortable zz-hcell" :class="{ on: sortKey === 'breakCount' }" title="按当日炸板次数排序" @click="toggleSort('breakCount')">炸板次数{{ sortArrow('breakCount') }}</span>
              <span class="zz-hgroup">
                <span class="zz-sortable" :class="{ on: sortKey === 'turnover' }" title="按换手率排序" @click="toggleSort('turnover')">换手{{ sortArrow('turnover') }}</span>
                <span class="muted">/</span>
                <span class="zz-sortable" :class="{ on: sortKey === 'amount' }" title="按成交额排序" @click="toggleSort('amount')">成交额{{ sortArrow('amount') }}</span>
              </span>
              <span>行业</span>
              <span>操作</span>
            </div>
            <div
              v-for="it in sortedItems"
              :key="it.code"
              class="wl-row zz-row clickable-row"
              @click="emModal = { code: it.code, name: it.name || it.code }"
            >
              <div class="wl-c-name">
                <div class="wl-name">
                  <span>{{ it.name || it.code }}</span>
                  <span class="muted wl-dot">·</span>
                  <span
                    class="muted wl-code"
                    style="cursor: pointer"
                    @click.stop="klineModal = { code: it.code, name: it.name || '' }"
                  >{{ it.code }}</span>
                </div>
              </div>
              <div class="wl-c-num">
                <span v-if="quotes[it.code]" style="font-size: 14px">{{ fmtNum(quotes[it.code].price) }}</span>
                <span v-else class="muted" style="font-size: 13px">—</span>
                <span :class="pctClass(quotes[it.code]?.pct)" style="font-size: 12px">
                  {{ quotes[it.code] ? fmtPct(quotes[it.code].pct) : '—' }}
                  <span v-if="quotes[it.code]" class="muted" style="font-size: 10px">{{ fmtTime(quotes[it.code].time) }}</span>
                </span>
              </div>
              <span class="zz-cell muted" style="font-size: 12px">{{ fmtDate(it.zt_date) }}</span>
              <span class="zz-cell" :class="pctClass(it.pct)" style="font-size: 12px">{{ fmtPct(it.pct) }}</span>
              <span class="zz-cell" style="font-size: 12px">
                {{ fmtNum(it.price) }} <span class="muted">/ {{ fmtNum(it.limit_price) }}</span>
              </span>
              <span class="zz-cell" :class="it.times > 1 ? 'zz-hot' : ''" style="font-size: 12px">{{ it.times }}</span>
              <span class="zz-cell" style="font-size: 12px">{{ it.break_count == null ? '—' : it.break_count }}</span>
              <span class="zz-cell" style="font-size: 12px">
                {{ fmtNum(it.turnover) }}% <span class="muted">/ {{ fmtAmount(it.amount) }}</span>
              </span>
              <span class="zz-cell muted" style="font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap">{{ it.industry || '—' }}</span>
              <div class="wl-c-op">
                <button
                  class="ghost wl-mini"
                  :class="{ on: wl.isAdded(it.code) }"
                  :disabled="wl.isPending(it.code)"
                  :title="wl.isAdded(it.code) ? '再点一次移出自选' : '加入自选观察'"
                  @click.stop="addToWatchlist(it)"
                >{{ wl.labelFor(it.code) }}</button>
              </div>
            </div>
          </div>
          <p class="muted" style="font-size: 11px; margin-top: 8px">
            「收盘 / 涨停价」与「当日涨幅」是曾涨停那天的快照；现价 / 涨跌为实时行情。
            单击行查看东方财富分时 / K 线。数据来自本地炸板池，由日更每日落库，15 个交易日后自动移出。
          </p>
        </div>
      </section>
    </div>

    <KlineModal
      v-if="klineModal"
      :code="klineModal.code"
      :name="klineModal.name"
      @close="klineModal = null"
    />
    <EmChartModal :show="!!emModal" :code="emModal?.code ?? ''" :name="emModal?.name" wide @close="emModal = null" />
  </div>
</template>

<style scoped>
.zz-banner {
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
.zz-banner > span:last-child { margin-left: auto; }
.zz-alert {
  padding: 8px 12px;
  margin-bottom: 10px;
  border: 1px solid var(--danger, #f85149);
  border-radius: 6px;
  color: var(--danger, #f85149);
  font-size: 12px;
}
.zz-inline { margin-bottom: 8px; }

.wl-layout {
  display: grid;
  grid-template-columns: 240px 1fr;
  gap: 12px;
  align-items: start;
}
.wl-sidebar { padding: 10px; }
.wl-sidebar-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 8px;
  font-weight: 600;
}
.wl-group-list { display: flex; flex-direction: column; gap: 4px; }
.wl-group-item {
  padding: 6px 8px 16px 8px;
  border-radius: 6px;
  cursor: pointer;
  border: 1px solid transparent;
  position: relative;
  min-height: 42px;
}
.wl-group-item:hover { background: var(--bg-soft); }
.wl-group-item.active {
  border-color: var(--accent, #58a6ff);
  background: color-mix(in srgb, var(--accent, #58a6ff) 12%, transparent);
}
.wl-group-row { display: flex; align-items: flex-start; gap: 6px; min-height: 20px; }
.wl-group-name { font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.wl-group-meta {
  position: absolute;
  right: 6px;
  bottom: 4px;
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
}
.zz-side-note { font-size: 11px; line-height: 1.5; padding: 8px 4px 2px; }
.wl-main { min-width: 0; }

.wl-table { display: flex; flex-direction: column; gap: 2px; }
.wl-head, .wl-row {
  display: grid;
  grid-template-columns: minmax(140px, 1.7fr) minmax(100px, 1.1fr) 96px 88px 110px 72px 72px 122px minmax(84px, 1fr) 96px;
  align-items: center;
  gap: 8px;
  padding: 5px 10px;
}
.wl-head { font-size: 11px; color: var(--muted, #8b949e); }
.zz-hgroup { display: flex; align-items: center; justify-content: center; gap: 3px; white-space: nowrap; }
.zz-hcell { text-align: center; }
.zz-sortable { cursor: pointer; user-select: none; transition: color 0.15s; white-space: nowrap; }
.zz-sortable:hover { color: var(--accent, #58a6ff); }
.zz-sortable.on { color: var(--accent, #58a6ff); font-weight: 600; }
.wl-row { border-radius: 6px; line-height: 1.25; }
.zz-cell { text-align: center; font-variant-numeric: tabular-nums; }
.zz-hot { color: var(--accent, #58a6ff); font-weight: 600; }
.clickable-row { cursor: pointer; }
.clickable-row:hover { background: var(--bg-soft); }
.wl-c-name { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.wl-c-num { display: flex; flex-direction: column; line-height: 1.3; }
/* 表头「操作」是普通 span（左对齐），按钮必须靠左才与表头同列。
   勿照搬 Watchlist.vue 主列表：那里表头也带 wl-c-op，整体是右对齐。 */
.wl-c-op { display: flex; gap: 6px; justify-content: flex-start; }
.wl-name { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.wl-dot { margin: 0 4px; }
.wl-mini { font-size: 11px; padding: 2px 8px; }
.wl-mini.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.wl-mini:disabled { opacity: 0.5; cursor: default; }
@media (max-width: 768px) {
  .wl-table { overflow-x: auto; -webkit-overflow-scrolling: touch; }
  .wl-head, .wl-row { min-width: 1120px; }
}
@media (max-width: 900px) {
  .wl-layout { grid-template-columns: 1fr; }
}
</style>