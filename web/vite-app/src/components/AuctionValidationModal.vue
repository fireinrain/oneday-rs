<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { api, type AuctionValidationGroup, type AuctionValidationResult } from '../api'
import { can } from '../auth'

/**
 * 历史验证弹窗：AQS v2 得分与严格 T+1 成本后收益的横截面关系。
 * 只做方向性检查：历史竞价快照天数有限，小样本必须明确警告，不能当收益承诺。
 *
 * 后端改为「后台预计算 + 持久化结果」：GET 只读快照不现场重算；结果缺失/过期时
 * 轮询 job 进度（采集后 / 收盘日更后 / 定时巡检会自动算）。带 data:write 权限
 * 可通过 POST recompute 强制重算（异步单飞，不占着 HTTP 请求等 100s+）。
 */
const emit = defineEmits<{ close: [] }>()

const data = ref<AuctionValidationResult | null>(null)
const loading = ref(false)
const err = ref('')
const starting = ref(false)
const actionMsg = ref('')
const canRecompute = computed(() => can('data:write'))

let pollTimer: number | undefined
let unmounted = false

function stopPoll() {
  if (pollTimer !== undefined) {
    window.clearTimeout(pollTimer)
    pollTimer = undefined
  }
}

function schedulePoll(delay: number) {
  stopPoll()
  if (unmounted) return
  pollTimer = window.setTimeout(() => { void load(true) }, delay)
}

async function load(silent = false) {
  if (!silent) loading.value = true
  try {
    const r = await api.auctionValidation(120)
    data.value = r
    err.value = ''
    if (r.job?.running) {
      schedulePoll(1500)
    } else if (!r.ready && r.job?.status === 'failed') {
      // 后台计算失败：停止自动轮询，展示错误与「强制重算」入口
      stopPoll()
    } else if (!r.ready) {
      // 后台预计算还没开始（如启动后调度器即将触发/迁移中），慢轮询等结果
      schedulePoll(3000)
    } else if (r.stale) {
      // 数据已更新但重算尚未启动/完成：慢轮询，等后台任务完成后自动刷新
      schedulePoll(5000)
    } else {
      stopPoll()
    }
  } catch (e: any) {
    err.value = e?.message || '加载历史验证失败'
    if (!data.value) stopPoll()
    else schedulePoll(3000)
  } finally {
    if (!silent) loading.value = false
  }
}

async function recompute() {
  if (starting.value || data.value?.job?.running) return
  starting.value = true
  actionMsg.value = ''
  try {
    const r = await api.auctionValidationRecompute(120, true)
    actionMsg.value = r.started ? '已提交后台重算…' : (r.message || '')
    await load(true)
    if (data.value?.job?.running || !data.value?.ready) schedulePoll(1500)
  } catch (e: any) {
    actionMsg.value = e?.message || '提交重算失败'
  } finally {
    starting.value = false
  }
}

onMounted(() => { void load() })
onUnmounted(() => {
  unmounted = true
  stopPoll()
})

const phaseText = computed(() => {
  const j = data.value?.job
  if (!j) return ''
  if (j.phase === 'preparing') return '正在读取快照与日线'
  if (j.phase === 'scoring' && j.total > 0) return `正在逐日计算 ${j.done}/${j.total} 天`
  if (j.phase === 'saving') return '正在保存结果'
  return j.status === 'running' ? '计算中' : ''
})

const jobRunning = computed(() => !!data.value?.job?.running)
const jobFailed = computed(() => !!data.value?.job?.error
  && (data.value.job.status === 'failed' || !jobRunning.value))

const fmtDate = (d: string | null) =>
  d && d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : '—'
const fmtDateTime = (s: string | null | undefined) =>
  s ? s.replace('T', ' ').slice(0, 19) : '—'
const fmtPct = (v: number | null | undefined, digits = 2) =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(digits)}%`
const fmtNum = (v: number | null | undefined, digits = 2) =>
  v == null || Number.isNaN(v) ? '—' : v.toFixed(digits)
const fmtRate = (v: number | null | undefined) =>
  v == null || Number.isNaN(v) ? '—' : `${v.toFixed(1)}%`
const fmtAmount = (v: number | null | undefined) =>
  v == null || Number.isNaN(v) ? '—' : `${(v / 1e8).toFixed(2)} 亿`

const deciles = computed(() => {
  const gs = data.value?.groups ?? {}
  return Array.from({ length: 10 }, (_, i) => {
    const key = String(10 - i)
    return { label: key, ...(gs[key] ?? emptyGroup()) }
  })
})

function emptyGroup(): AuctionValidationGroup {
  return { n: 0, avg_ret: null, median_ret: null, win_rate: null, avg_mfe: null, avg_mae: null }
}

const excludedText = computed(() => {
  const e = data.value?.excluded ?? {}
  const labels: Record<string, string> = {
    snapshot_rows: '快照行', not_recent_zt: '非近30日涨停股', used: '入样',
    no_score: '无得分',
    not_rankable: '覆盖不足', not_tradable: '不可交易',
    no_next_trading_day: '无次日交易日', missing_kline_t: '缺T日K',
    missing_kline_t1: '缺T+1K', limit_up_locked_t: 'T日一字涨停买不进',
    limit_down_locked_t1: 'T+1一字跌停卖不出', bad_price: '价格异常',
  }
  return Object.entries(labels)
    .filter(([k]) => typeof e[k] === 'number' && e[k] > 0)
    .map(([k, name]) => `${name} ${e[k]}`)
    .join(' · ')
})
</script>

<template>
  <div class="kline-modal" @click.self="emit('close')">
    <div class="av-box">
      <div class="flex between center mb12">
        <h3 style="margin: 0">
          AQS 历史验证
          <span class="muted">T 收盘 → T+1 收盘 · 严格 T+1 · 扣交易成本</span>
        </h3>
        <div class="av-actions">
          <button
            v-if="canRecompute"
            class="ghost"
            :disabled="starting || jobRunning"
            title="提交后台强制重算（异步任务，不阻塞弹窗；完成后自动刷新）"
            @click="recompute"
          >
            {{ jobRunning || starting ? '重算中…' : '强制重算' }}
          </button>
          <button class="ghost" @click="emit('close')">关闭</button>
        </div>
      </div>

      <details class="av-guide" open>
        <summary>功能说明</summary>
        <div class="av-guide-body">
          <p>
            <b>做什么</b>：取历史每个交易日的 9:25 集合竞价快照，用与实时页面同一套 AQS v2 模型打分，
            检验「评分越高、后续收益是否越好」。收益口径为 <b>T 日收盘价买入 → T+1 日收盘价卖出</b>，
            严格 T+1，并扣除与实盘策略一致的佣金、印花税、过户费与滑点。
          </p>
          <p>
            <b>样本池</b>：只处理<b>最近 30 个自然日内有涨停</b>的股票（以涨停池最新日期为终点、剔除北交所），
            其余股票不读日 K、不参与评分与收益统计；同板、行业、相对强度等截面基准也只在样本池内计算。
          </p>
          <ul>
            <li><b>每日 IC 均值（Spearman）</b>：每个交易日横截面上「AQS 分数」与「次日净收益」的秩相关系数取平均；
              正值表示高分对应高收益，接近 0 表示无区分度。</li>
            <li><b>IC 为正的交易日占比</b>：看方向是否稳定，越高说明越不依赖个别交易日。</li>
            <li><b>十分位</b>：同一天内按 AQS 分数排 10 组（10 最强、1 最弱），观察平均/中位净收益、胜率与
              MFE/MAE 是否随分位单调变化。</li>
            <li><b>AQS 候选</b>：可排名、可交易且未一致过热的子集，与全体样本对比看是否跑赢。</li>
            <li><b>MFE / MAE</b>：T+1 日内相对入场价的最大有利 / 最大不利波动（%），衡量盘中持有过程。</li>
          </ul>
          <p>
            <b>剔除项</b>：不可交易 / 覆盖不足、T 日一字涨停买不进、T+1 一字跌停卖不出、缺 T/T+1 日线、价格异常；
            各剔除数量在「区间」一行逐项列出。
          </p>
          <p>
            <b>更新方式</b>：结果由后台预计算并持久化，打开弹窗只读结果、不现场重算；每日采集或收盘日更后数据变化会自动重算，
            有写入权限也可点右上角「强制重算」。
          </p>
          <p>
            <b>边界</b>：历史快照天数有限，样本偏少时只适合方向性检查，不能据此调参；评分是「机会质量分」而非上涨概率，
            不构成收益承诺；模型权重为第一版研究假设，未用验证结果反拟合。
          </p>
        </div>
      </details>

      <div v-if="loading && !data" class="empty"><span class="spin" />加载历史验证…</div>
      <div v-else-if="err && !data" class="empty">{{ err }}</div>
      <template v-else-if="data">
        <div v-if="jobRunning" class="av-busy">
          <span class="spin" />
          <span>
            后台正在计算历史验证：{{ phaseText }}
            <template v-if="data.job.total > 0"> · {{ data.job.done }}/{{ data.job.total }} 天</template>
            · {{ data.job.progress }}%
          </span>
        </div>
        <p v-else-if="actionMsg" class="av-busy">{{ actionMsg }}</p>
        <p v-if="jobFailed" class="av-warn">后台计算失败：{{ data.job.error }}</p>
        <p v-if="err" class="av-warn">{{ err }}</p>

        <div v-if="!data.ready" class="empty av-pending">
          历史验证结果尚未生成{{ jobRunning ? '，后台计算完成后会自动展示…' : '，后台将在数据更新后自动计算' }}。
          <template v-if="!jobRunning && canRecompute">也可点击右上角「强制重算」立即提交。</template>
        </div>
        <template v-else>
          <p v-if="data.stale" class="av-warn">
            数据已更新：当前展示的是 {{ fmtDateTime(data.computed_at) }} 生成的旧结果，
            {{ jobRunning ? '后台正在重算中…' : '后台将自动重算（也可点「强制重算」）' }}。
          </p>
          <p class="muted av-method">
            结果生成于 {{ fmtDateTime(data.computed_at) }}（后台预计算并持久化，打开弹窗不再现场重算）。
          </p>
          <p v-if="data.small_sample" class="av-warn">
            ⚠ 样本偏少（{{ data.days }} 个交易日 / {{ data.samples }} 条样本），仅作方向性检查；
            分数是「机会质量分」，不是上涨概率，也不构成收益承诺。
          </p>
          <p class="muted av-method">
            口径：{{ data.method.entry }} 入场 → {{ data.method.exit }} 出场，往返成本
            {{ data.method.cost_roundtrip_pct }}%。
            {{ data.method.assumptions.join('；') }}。
          </p>
          <p class="muted av-method">
            区间：{{ fmtDate(data.from) }} ~ {{ fmtDate(data.to) }}（{{ data.days }} 天 /
            {{ data.samples }} 条，快照 {{ data.snapshots_total }} 行）；
            {{ excludedText || '无剔除记录' }}。
          </p>
          <p v-if="data.universe" class="muted av-method">
            样本池：{{ data.universe.rule }}（{{ data.universe.codes }} 只；涨停池最新
            {{ fmtDate(data.universe.latest_limit_up_date) }}，窗口自
            {{ fmtDate(data.universe.window_start) }}）。
          </p>

          <div class="av-kpis">
            <div class="av-kpi">
              <span class="muted">每日 IC 均值（Spearman）</span>
              <b>{{ fmtNum(data.ic_mean, 3) }}</b>
            </div>
            <div class="av-kpi">
              <span class="muted">IC 为正的交易日</span>
              <b>{{ fmtRate(data.ic_positive_rate) }}</b>
            </div>
            <div class="av-kpi">
              <span class="muted">全体样本</span>
              <b>{{ fmtPct(data.all.avg_ret) }} / 胜率 {{ fmtRate(data.all.win_rate) }}</b>
              <small>n={{ data.all.n }} · MFE {{ fmtPct(data.all.avg_mfe) }} · MAE {{ fmtPct(data.all.avg_mae) }}</small>
            </div>
            <div class="av-kpi">
              <span class="muted">AQS 候选（可排名 + 可交易 + 未一致过热）</span>
              <b>{{ fmtPct(data.candidates.avg_ret) }} / 胜率 {{ fmtRate(data.candidates.win_rate) }}</b>
              <small>n={{ data.candidates.n }} · MFE {{ fmtPct(data.candidates.avg_mfe) }} · MAE {{ fmtPct(data.candidates.avg_mae) }}</small>
            </div>
          </div>

          <h4 class="av-h4">按同日 AQS 十分位（10 最强）</h4>
          <div class="av-table-wrap">
            <table class="av-table">
              <thead>
                <tr>
                  <th>十分位</th><th>样本 n</th><th>平均净收益</th><th>中位净收益</th>
                  <th>胜率</th><th>平均 MFE</th><th>平均 MAE</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="g in deciles" :key="g.label" :class="{ 'av-top': g.label === '10' }">
                  <td>{{ g.label === '10' ? '10 最强' : g.label === '1' ? '1 最弱' : g.label }}</td>
                  <td>{{ g.n || '—' }}</td>
                  <td>{{ fmtPct(g.avg_ret) }}</td>
                  <td>{{ fmtPct(g.median_ret) }}</td>
                  <td>{{ fmtRate(g.win_rate) }}</td>
                  <td>{{ fmtPct(g.avg_mfe) }}</td>
                  <td>{{ fmtPct(g.avg_mae) }}</td>
                </tr>
              </tbody>
            </table>
          </div>

          <h4 class="av-h4">逐日横截面 IC</h4>
          <div class="av-table-wrap av-ic-wrap">
            <table class="av-table">
              <thead><tr><th>日期</th><th>样本 n</th><th>IC（分数越高收益越高为正）</th></tr></thead>
              <tbody>
                <tr v-for="r in data.daily_ic" :key="r.date">
                  <td>{{ fmtDate(r.date) }}</td>
                  <td>{{ r.n }}</td>
                  <td :class="{ up: r.ic > 0, down: r.ic < 0 }">{{ fmtNum(r.ic, 3) }}</td>
                </tr>
                <tr v-if="!data.daily_ic.length"><td colspan="3" class="muted">样本不足，无法计算逐日 IC</td></tr>
              </tbody>
            </table>
          </div>

          <ul class="av-notes">
            <li v-for="n in data.notes" :key="n">{{ n }}</li>
          </ul>
        </template>
      </template>
    </div>
  </div>
</template>

<style scoped>
.av-box {
  width: min(1080px, 94vw);
  max-height: 92vh;
  overflow-y: auto;
  overscroll-behavior: contain;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 14px;
  padding: 18px 20px;
}
.mb12 { margin-bottom: 12px; }
.av-actions { display: flex; align-items: center; gap: 8px; }
.av-busy {
  display: flex; align-items: center; gap: 8px; margin: 0 0 10px;
  padding: 8px 10px; font-size: 12px; line-height: 1.5;
  border: 1px solid var(--border); border-radius: 8px;
}
.av-pending { line-height: 1.7; }
.av-warn {
  margin: 0 0 8px; padding: 8px 10px; font-size: 12px; line-height: 1.5;
  border: 1px solid #d29922; border-radius: 8px; color: #d29922;
}
.av-method { font-size: 12px; line-height: 1.6; margin: 0 0 6px; }
.av-guide {
  margin: 0 0 12px; padding: 10px 12px;
  border: 1px solid var(--border); border-radius: 10px;
  font-size: 12px; line-height: 1.7;
  background: color-mix(in srgb, var(--border) 12%, transparent);
}
.av-guide summary {
  cursor: pointer; font-weight: 600; user-select: none;
  color: var(--text);
}
.av-guide-body { margin-top: 8px; color: var(--text-dim); }
.av-guide-body p { margin: 0 0 6px; }
.av-guide-body ul { margin: 0 0 6px; padding-left: 18px; }
.av-guide-body li { margin: 0 0 3px; }
.av-guide-body b { color: var(--text); font-weight: 600; }
.av-kpis {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr));
  gap: 10px; margin: 12px 0;
}
.av-kpi {
  display: flex; flex-direction: column; gap: 3px;
  padding: 10px 12px; border: 1px solid var(--border); border-radius: 8px; font-size: 12px;
}
.av-kpi b { font-size: 16px; font-variant-numeric: tabular-nums; }
.av-kpi small { color: var(--muted, #8b949e); }
.av-h4 { margin: 14px 0 6px; font-size: 13px; }
.av-table-wrap { overflow: auto; max-height: 36vh; border: 1px solid var(--border); border-radius: 8px; }
.av-ic-wrap { max-height: 24vh; }
.av-table { width: 100%; border-collapse: collapse; font-size: 12px; font-variant-numeric: tabular-nums; }
.av-table th, .av-table td { padding: 5px 8px; text-align: right; white-space: nowrap; }
.av-table th:first-child, .av-table td:first-child { text-align: left; }
.av-table thead th {
  position: sticky; top: 0; background: var(--panel); color: var(--text-dim);
  border-bottom: 1px solid var(--border); font-weight: 600;
}
.av-table tbody tr { border-bottom: 1px solid color-mix(in srgb, var(--border) 55%, transparent); }
.av-table tbody tr.av-top { background: color-mix(in srgb, #d29922 10%, transparent); }
.av-notes { margin: 12px 0 0; padding-left: 18px; font-size: 12px; line-height: 1.7; color: var(--text-dim); }
.up { color: var(--up, #f85149); }
.down { color: var(--down, #3fb950); }
</style>
