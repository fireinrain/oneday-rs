<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api, type BacktestResult, type Trade } from '../api'
import { pollTask } from '../composables/useTaskPoll'
import { useAbortOnUnmount } from '../composables/useAbortOnUnmount'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import EChart from '../components/EChart.vue'
import { usePalette } from '../theme'
import KlineModal from '../components/KlineModal.vue'
import EmChartModal from '../components/EmChartModal.vue'
import TradeDatePicker from '../components/TradeDatePicker.vue'

const dates = ref<string[]>([])
const strategies = ref<Record<string, { label: string; modes: string[] }>>({})
const strategy = ref('stock-skill')
const start = ref('')
const end = ref('')
const highOpen = ref(2)
const lowOpen = ref(-1)
const stopLoss = ref(-5)
const holdDays = ref(1)
const buyOn = ref('open')
const minAmount = ref(3)

const running = ref(false)
// 卸载即中断在飞的后台任务轮询（Game/Backtest/Track/Picker 四处同源问题）
const aborts = useAbortOnUnmount()
const err = ref('')
const result = ref<BacktestResult | null>(null)
const modal = ref<{ code: string; name: string } | null>(null)
const emModal = ref<{ code: string; name: string } | null>(null)
const wl = useWatchlistToggle()
const onlyMode = ref('')

onMounted(async () => {
  strategies.value = await api.strategies()
  dates.value = await api.dates()
  if (dates.value.length) {
    start.value = dates.value[Math.max(0, dates.value.length - 6)]
    end.value = dates.value[Math.max(0, dates.value.length - 2)]
  }
})

async function run() {
  running.value = true
  err.value = ''
  result.value = null
  // 声明在 try 外：finally 要 release，而 try 内抛错时它可能还没被创建。
  let ac: AbortController | null = null
  try {
    const t = await api.backtest({
      strategy: strategy.value,
      start: start.value,
      end: end.value,
      buy_rule: 'confirm',
      hold_days: holdDays.value,
      params: {
        high_open_pct: highOpen.value,
        low_open_floor: lowOpen.value,
        stop_loss_pct: stopLoss.value === null ? null : stopLoss.value,
        buy_on: buyOn.value,
        min_amount: minAmount.value * 1e8,
      },
    })
    // 20 分钟上限 + 退避；原先 `for(;;)` 遇任务卡 running 就死等。
    // `done` 但 result 为空也算异常，否则下面 `r.result!` 会拿到 undefined。
    // signal：离开页面就停，别每 3s 继续打接口到超时。
    ac = aborts.make()
    const signal = ac.signal
    const r = await pollTask(
      () => api.backtestTask(t.task_id),
      (x) => x.status === 'done' || x.status === 'error',
      (x) => x,
      { interval: 3000, backoff: 1.15, signal }
    )
    if (r.status === 'error') {
      err.value = r.error || '回测失败'
      return
    }
    if (!r.result) {
      err.value = '回测已结束但没有返回结果'
      return
    }
    result.value = r.result
    return
  } catch (e: any) {
    if (e?.name === 'AbortError') return   // 卸载/取代，不是失败
    err.value = e?.message
  } finally {
    if (ac) aborts.release(ac)
    running.value = false
  }
}

const filteredTrades = computed<Trade[]>(() => {
  const t = result.value?.trades || []
  return onlyMode.value ? t.filter((x) => x.mode === onlyMode.value) : t
})

const curveOption = computed(() => {
  const c = result.value?.metrics.cum_curve || []
  const cc = usePalette()
  return {
    backgroundColor: 'transparent',
    tooltip: { trigger: 'axis' },
    grid: { left: 55, right: 20, top: 20, bottom: 30 },
    xAxis: {
      type: 'category',
      data: c.map((x) => x.x),
      axisLine: { lineStyle: { color: cc.line } },
      axisLabel: { color: cc.text, fontSize: 11 },
    },
    yAxis: {
      type: 'value',
      scale: true,
      splitLine: { lineStyle: { color: cc.split } },
      axisLabel: { color: cc.text },
    },
    series: [
      {
        type: 'line',
        data: c.map((x) => x.y),
        smooth: true,
        symbolSize: 5,
        lineStyle: { color: cc.accent, width: 2 },
        areaStyle: {
          color: {
            type: 'linear',
            x: 0, y: 0, x2: 0, y2: 1,
            colorStops: [
              { offset: 0, color: 'rgba(88,166,255,0.35)' },
              { offset: 1, color: 'rgba(88,166,255,0.02)' },
            ],
          },
        },
      },
    ],
  }
})

const modeStats = computed(() => {
  const trades = result.value?.trades || []
  const map: Record<string, Trade[]> = {}
  trades.forEach((t) => {
    ;(map[t.mode] = map[t.mode] || []).push(t)
  })
  return Object.entries(map).map(([mode, arr]) => {
    const wins = arr.filter((x) => x.pnl > 0).length
    const avg = arr.reduce((s, x) => s + x.pnl, 0) / arr.length
    return {
      mode,
      n: arr.length,
      win_rate: +((wins / arr.length) * 100).toFixed(1),
      avg_pnl: +avg.toFixed(2),
      total: +arr.reduce((s, x) => s + x.pnl, 0).toFixed(2),
    }
  }).sort((a, b) => b.n - a.n)
})

const pnlClass = (v: number) => (v > 0 ? 'up' : v < 0 ? 'down' : '')
const fmtPct = (v: number) => (v > 0 ? '+' : '') + v.toFixed(2) + '%'
</script>

<template>
  <div>
    <!-- 原为独立页面，现嵌入「策略选股」的「选股回测」页签，故不再重复渲染 page-title -->
    <div class="muted mb16" style="font-size: 12px">
      T 日收盘生成信号 → T+1 竞价/开盘验证买入 → T+2 卖出，统计隔日溢价表现
    </div>

    <div class="panel mb16">
      <h3>回测参数</h3>
      <div class="toolbar align-end" style="margin-bottom: 0">
        <label class="field">
          <span>策略</span>
          <select v-model="strategy">
            <option v-for="(v, k) in strategies" :key="k" :value="k">{{ v.label }}</option>
          </select>
        </label>
        <label class="field">
          <span>开始日</span>
          <TradeDatePicker v-model="start" :dates="dates" />
        </label>
        <label class="field">
          <span>结束日</span>
          <TradeDatePicker v-model="end" :dates="dates" />
        </label>
        <label class="field">
          <span>弱转强高开阈值 %</span>
          <input v-model.number="highOpen" type="number" step="0.5" style="width: 110px" />
        </label>
        <label class="field">
          <span>其他形态低开下限 %</span>
          <input v-model.number="lowOpen" type="number" step="0.5" style="width: 110px" />
        </label>
        <label class="field">
          <span>盘中止损 %</span>
          <input v-model.number="stopLoss" type="number" step="1" style="width: 100px" />
        </label>
        <label class="field">
          <span>持有天数</span>
          <input v-model.number="holdDays" type="number" min="1" max="5" style="width: 80px" />
        </label>
        <label class="field">
          <span>买点</span>
          <select v-model="buyOn">
            <option value="open">开盘(竞价确认)</option>
            <option value="close">收盘(买点后置)</option>
          </select>
        </label>
        <label class="field">
          <span>最小成交额(亿)</span>
          <input v-model.number="minAmount" type="number" step="0.5" style="width: 100px" />
        </label>
        <button :disabled="running || !start || !end" @click="run">
          <span v-if="running" class="spin" />{{ running ? '回测中…(首次需拉日线)' : '运行回测' }}
        </button>
      </div>
    </div>

    <div v-if="err.trim()" class="panel mb16" style="border-color: #f85149">
      <span class="up">回测失败：</span>{{ err }}
    </div>

    <template v-if="result">
      <div class="metric-row">
        <div class="metric">
          <div class="label">交易笔数</div>
          <div class="value">{{ result.metrics.n }}</div>
        </div>
        <div class="metric">
          <div class="label">胜率</div>
          <div class="value" :class="result.metrics.win_rate >= 50 ? 'up' : 'down'">
            {{ result.metrics.win_rate }}%
          </div>
        </div>
        <div class="metric">
          <div class="label">平均收益/笔</div>
          <div class="value" :class="pnlClass(result.metrics.avg_pnl)">
            {{ fmtPct(result.metrics.avg_pnl) }}
          </div>
        </div>
        <div class="metric">
          <div class="label">累计收益(等权)</div>
          <div class="value" :class="pnlClass(result.metrics.total_pnl)">
            {{ fmtPct(result.metrics.total_pnl) }}
          </div>
        </div>
        <div class="metric">
          <div class="label">盈亏比</div>
          <div class="value accent">{{ result.metrics.profit_factor }}</div>
        </div>
        <div class="metric">
          <div class="label">最大回撤</div>
          <div class="value down">{{ result.metrics.max_drawdown }}%</div>
        </div>
      </div>

      <div class="grid mb16" style="grid-template-columns: 1.5fr 1fr">
        <div class="panel">
          <h3>净值曲线 <span class="tag">等权，起点 100</span></h3>
          <EChart :option="curveOption" height="300px" />
        </div>
        <div class="panel">
          <h3>分模式统计 <span class="tag">哪种形态更有效</span></h3>
          <div class="table-wrap" style="max-height: 300px">
            <table>
              <thead>
                <tr><th>模式</th><th>笔数</th><th>胜率</th><th>均收益</th><th>累计</th></tr>
              </thead>
              <tbody>
                <tr
                  v-for="m in modeStats"
                  :key="m.mode"
                  style="cursor: pointer"
                  @click="onlyMode = onlyMode === m.mode ? '' : m.mode"
                >
                  <td>{{ m.mode }}</td>
                  <td>{{ m.n }}</td>
                  <td :class="m.win_rate >= 50 ? 'up' : 'down'">{{ m.win_rate }}%</td>
                  <td :class="pnlClass(m.avg_pnl)">{{ fmtPct(m.avg_pnl) }}</td>
                  <td :class="pnlClass(m.total)">{{ fmtPct(m.total) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <div class="muted" style="font-size: 12px; margin-top: 8px">
            点击某行可筛选下方明细{{ onlyMode ? `（当前：${onlyMode}，再次点击取消）` : '' }}
          </div>
        </div>
      </div>

      <div class="panel mb16">
        <h3>
          交易明细 <span class="tag">{{ filteredTrades.length }} 笔 · 点击代码看日线</span>
        </h3>
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>信号日</th><th>T+1</th><th>代码</th><th>名称</th><th>模式</th><th>竞价高开%</th>
                <th>买入(不复权)</th><th>卖出(不复权)</th><th>收益</th><th>出场</th><th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="t in filteredTrades" :key="t.date + t.code + t.mode">
                <td class="muted">{{ t.date }}</td>
                <td class="muted">{{ t.t1 }}</td>
                <td>
                  <a class="accent" style="cursor: pointer" @click="modal = { code: t.code, name: t.name }">
                    {{ t.code }}
                  </a>
                </td>
                <td><a class="accent" style="cursor: pointer" @click.stop="emModal = { code: t.code, name: t.name }">{{ t.name }}</a></td>
                <td><span class="pill accent">{{ t.mode }}</span></td>
                <td :class="pnlClass(t.gap ?? 0)">{{ t.gap == null ? '-' : fmtPct(t.gap) }}</td>
                <td>{{ (t.entry_raw ?? t.entry).toFixed(2) }}</td>
                <td>{{ (t.exit_raw ?? t.exit).toFixed(2) }}</td>
                <td :class="pnlClass(t.pnl)"><b>{{ fmtPct(t.pnl) }}</b></td>
                <td class="muted">{{ t.exit_reason }}</td>
                <td>
                  <button
                    class="ghost wl-mini"
                    :class="{ on: wl.isAdded(t.code) }"
                    :disabled="wl.isPending(t.code)"
                    :title="wl.isAdded(t.code) ? '再点一次移出自选' : '加入自选观察'"
                    @click.stop="wl.toggle(t.code, t.name)"
                  >{{ wl.labelFor(t.code) }}</button>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>

      <div v-if="result.skipped.length" class="panel">
        <h3>已过滤信号 <span class="tag">{{ result.skipped.length }} 条（未达买入确认条件）</span></h3>
        <div class="table-wrap" style="max-height: 240px">
          <table>
            <thead>
              <tr><th>信号日</th><th>代码</th><th>名称</th><th>模式</th><th>过滤原因</th><th>操作</th></tr>
            </thead>
            <tbody>
              <tr v-for="(s, i) in result.skipped" :key="i">
                <td class="muted">{{ s.date }}</td>
                <td>{{ s.code }}</td>
                <td>{{ s.name }}</td>
                <td class="muted">{{ s.mode }}</td>
                <td class="gold">{{ s.reason }}</td>
                <td>
                  <button
                    class="ghost wl-mini"
                    :class="{ on: wl.isAdded(s.code) }"
                    :disabled="wl.isPending(s.code)"
                    :title="wl.isAdded(s.code) ? '再点一次移出自选' : '加入自选观察'"
                    @click.stop="wl.toggle(s.code, s.name)"
                  >{{ wl.labelFor(s.code) }}</button>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </template>

    <div v-else-if="!running && !err" class="empty">设置参数后点击「运行回测」查看结果</div>

    <KlineModal v-if="modal" :code="modal.code" :name="modal.name" @close="modal = null" />
    <EmChartModal v-if="emModal" :code="emModal.code" :name="emModal.name" @close="emModal = null" />
  </div>
</template>

<style scoped>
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
</style>