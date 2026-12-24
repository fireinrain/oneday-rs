<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type AuctionHistoryPoint } from '../api'
import EChart from './EChart.vue'
import { usePalette } from '../theme'

/**
 * 集合竞价历史走势：平均高开（%）与竞价总额（亿元）双轴曲线。
 * 画的是按日汇总表里的快照聚合值（不是全天成交额），一次取 120 天并走
 * Redis 缓存；图表风格与项目自绘曲线（HotRank / KlineModal）一致：
 * EChart + usePalette() + 同一套 grid/tooltip。
 */
const emit = defineEmits<{ close: [] }>()

const rows = ref<AuctionHistoryPoint[]>([])
const limit = ref(120)
const loading = ref(false)
const err = ref('')

async function load() {
  loading.value = true
  err.value = ''
  try {
    const r = await api.auctionHistory(limit.value)
    rows.value = r.items ?? []
    if (!rows.value.length) err.value = '暂无竞价快照历史'
  } catch (e: any) {
    err.value = e?.message || '加载历史走势失败'
    rows.value = []
  } finally {
    loading.value = false
  }
}

onMounted(load)

const fmtDate = (d: string) =>
  d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : d

const dates = computed(() => rows.value.map((r) => fmtDate(r.date)))
const gaps = computed(() => rows.value.map((r) => r.avg_gap))
const amounts = computed(() => rows.value.map((r) =>
  r.total_amount == null ? null : Math.round(r.total_amount / 1e8 * 100) / 100,
))

const summary = computed(() => {
  const xs = rows.value
  if (!xs.length) return null
  const gaps = xs.map((r) => r.avg_gap).filter((v): v is number => v != null)
  const amts = xs.map((r) => r.total_amount).filter((v): v is number => v != null)
  const avg = (a: number[]) => a.length ? a.reduce((s, v) => s + v, 0) / a.length : null
  return {
    days: xs.length,
    from: xs[0].date,
    to: xs[xs.length - 1].date,
    avgGap: avg(gaps),
    avgAmount: avg(amts),
  }
})

const option = computed(() => {
  const c = usePalette()
  return {
    backgroundColor: 'transparent',
    animation: false,
    grid: { left: 58, right: 66, top: 44, bottom: 42 },
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
      formatter: (params: any[]) => {
        const i = params?.[0]?.dataIndex
        const r = rows.value[i]
        if (!r) return ''
        const gap = r.avg_gap == null ? '—' : `${r.avg_gap >= 0 ? '+' : ''}${r.avg_gap.toFixed(2)}%`
        const amt = (r.total_amount / 1e8).toFixed(2)
        return `<b>${fmtDate(r.date)}</b><br/>平均高开：<span style="color:${c.up};font-weight:600">${gap}</span>`
          + `<br/>竞价总额：<span style="color:${c.accent};font-weight:600">${amt} 亿</span>`
          + `<br/>快照 ${r.count} 只 · 高开 ${r.gap_up} / 低开 ${r.gap_down}`
      },
    },
    legend: {
      top: 0, right: 6, textStyle: { color: c.text },
      data: ['平均高开', '竞价总额'],
    },
    xAxis: {
      type: 'category', data: dates.value, boundaryGap: false,
      axisLine: { lineStyle: { color: c.line } },
      axisLabel: { color: c.text, fontSize: 10 },
    },
    yAxis: [
      {
        type: 'value', name: '平均高开 %', nameTextStyle: { color: c.text, fontSize: 10 },
        splitLine: { lineStyle: { color: c.split } },
        axisLabel: { color: c.text, fontSize: 10, formatter: '{value}%' },
      },
      {
        type: 'value', name: '竞价总额 亿', nameTextStyle: { color: c.text, fontSize: 10 },
        splitLine: { show: false },
        axisLabel: { color: c.text, fontSize: 10 },
      },
    ],
    series: [
      {
        name: '平均高开', type: 'line', yAxisIndex: 0, data: gaps.value,
        showSymbol: true, symbolSize: 5, smooth: false, connectNulls: false,
        lineStyle: { color: c.up, width: 1.8 }, itemStyle: { color: c.up },
      },
      {
        name: '竞价总额', type: 'line', yAxisIndex: 1, data: amounts.value,
        showSymbol: true, symbolSize: 5, smooth: false, connectNulls: false,
        lineStyle: { color: c.accent, width: 1.8 }, itemStyle: { color: c.accent },
      },
    ],
  }
})
</script>

<template>
  <div class="kline-modal" @click.self="emit('close')">
    <div class="ah-box">
      <div class="flex between center mb16">
        <h3 style="margin: 0">竞价历史走势 <span class="muted">平均高开 · 竞价总额</span></h3>
        <div class="header-actions">
          <select v-model.number="limit" class="ghost sm" title="显示最近 N 个有快照的交易日" @change="load">
            <option :value="30">近 30 日</option>
            <option :value="60">近 60 日</option>
            <option :value="120">近 120 日</option>
          </select>
          <button class="ghost" @click="emit('close')">关闭</button>
        </div>
      </div>

      <p v-if="summary" class="ah-summary muted">
        {{ summary.days }} 个快照日（{{ fmtDate(summary.from) }} ~ {{ fmtDate(summary.to) }}）·
        平均高开均值 {{ summary.avgGap == null ? '—' : `${summary.avgGap >= 0 ? '+' : ''}${summary.avgGap.toFixed(2)}%` }} ·
        竞价总额均值 {{ summary.avgAmount == null ? '—' : `${(summary.avgAmount / 1e8).toFixed(2)} 亿` }}
      </p>

      <div v-if="loading" class="empty"><span class="spin" />加载历史走势…</div>
      <div v-else-if="err" class="empty">{{ err }}</div>
      <EChart v-else :option="option" height="min(430px, 58vh)" />
    </div>
  </div>
</template>

<style scoped>
.ah-box {
  width: min(1080px, 94vw);
  max-height: 92vh;
  overflow-y: auto;
  overscroll-behavior: contain;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 18px 20px;
}
.ah-summary { font-size: 12px; margin: 0 0 8px; line-height: 1.5; }
.ah-box select { font-family: inherit; }
</style>
