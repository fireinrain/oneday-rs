<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { http } from '../api'
import EChart from '../components/EChart.vue'
import KlineModal from '../components/KlineModal.vue'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import EmChartModal from '../components/EmChartModal.vue'

const WX = ['金', '木', '水', '火', '土']
const WX_COLORS: Record<string, string> = {
  金: '#d4af37', 木: '#2e9e5b', 水: '#3b7dd8', 火: '#e0483e', 土: '#b07a2f',
}
const JC_COLOR: Record<string, string> = { 吉: 'var(--up)', 凶: 'var(--down)', 平: 'var(--text-dim)' }

/* ============ 数据 ============ */
const dates = ref<string[]>([])
const date = ref('')
const daily = ref<any>(null)
const monthData = ref<any[]>([])
const selMonth = ref(currentMonth())
const stockGroups = ref<Record<string, any[]>>({})
const btRows = ref<any[]>([])
const emotionRows = ref<any[]>([])
const predData = ref<any>(null)
const settleData = ref<any>(null)
const loading = ref(false)
const err = ref('')

function currentMonth() {
  const d = new Date()
  return `${d.getFullYear()}${String(d.getMonth() + 1).padStart(2, '0')}`
}
function fmtDate(d: string) {
  return d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}` : d
}
function fmtMonth(m: string) {
  return `${m.slice(0, 4)}-${m.slice(4)}`
}

const curDayAgg = computed(() => (monthData.value.find((c) => c.ymd === date.value) || null))

/* ============ 拉取 ============ */
async function loadDates() {
  try {
    const r: any = await http.get('/api/review/dates')
    const ds = (r.data as any).dates || []
    dates.value = ds
    if (!date.value && ds.length) {
      date.value = ds[ds.length - 1]
      if (selMonth.value !== date.value.slice(0, 6)) selMonth.value = date.value.slice(0, 6)
      refresh()
    }
  } catch (e: any) {
    err.value = e.message
  }
}

async function refresh() {
  if (!date.value) return
  loading.value = true
  err.value = ''
  const ymd = date.value
  try {
    const [a, c, s, b, em, pd, sd] = await Promise.all([
      http.get(`/api/xuanxue/daily/${ymd}`),
      http.get(`/api/xuanxue/calendar/month?month=${ymd.slice(0, 6)}`),
      http.get(`/api/xuanxue/stock/${ymd}`),
      http.get('/api/xuanxue/backtest?days=45'),
      http.get(`/api/review/emotion?start=${prevTradingDay(ymd)}&end=${ymd}`),
      http.get(`/api/xuanxue/predict?date=${ymd}`),
      http.get(`/api/xuanxue/settle?date=${ymd}`),
    ])
    daily.value = (a.data as any)
    monthData.value = (c.data as any).days || []
    stockGroups.value = (s.data as any).groups || {}
    btRows.value = (b.data as any).rows || []
    emotionRows.value = (em.data as any).series || []
    predData.value = (pd.data as any)
    settleData.value = (sd.data as any)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
    daily.value = null
  } finally {
    loading.value = false
  }
}

function prevTradingDay(d: string): string {
  const i = dates.value.indexOf(d)
  return i > 0 ? dates.value[i - 1] : d
}

function prevDay() {
  const i = dates.value.indexOf(date.value)
  if (i > 0) moveTo(dates.value[i - 1])
}
function nextDay() {
  const i = dates.value.indexOf(date.value)
  if (i >= 0 && i < dates.value.length - 1) moveTo(dates.value[i + 1])
}
function moveTo(d: string) {
  if (!d) return
  date.value = d
  selMonth.value = d.slice(0, 6)
  refresh()
}

function shiftMonth(delta: number) {
  const y = +selMonth.value.slice(0, 4)
  const m = +selMonth.value.slice(4)
  const nx = new Date(y, m - 1 + delta, 1)
  selMonth.value = `${nx.getFullYear()}${String(nx.getMonth() + 1).padStart(2, '0')}`
  loadMonthOnly()
}
async function loadMonthOnly() {
  try {
    const r: any = await http.get(`/api/xuanxue/calendar/month?month=${selMonth.value}`)
    monthData.value = (r.data as any).days || []
  } catch {}
}
function clickDayCell(c: any) {
  if (!c) return
  if (c.ymd.slice(0, 6) !== selMonth.value) {
    selMonth.value = c.ymd.slice(0, 6)
    loadMonthOnly()
  }
  if (dates.value.includes(c.ymd)) moveTo(c.ymd)
}

watch(date, (v) => {
  selMonth.value = v.slice(0, 6)
})

/* ============ 共振逻辑 ============ */
// 日历宜攻 ∩ 盘面强五行 = 共振方向
const resonance = computed<{ attack: string[]; strong: string[]; inter: string[] }>(() => {
  const attack: string[] = daily.value?.attack_wx || []
  const strong: string[] = daily.value?.strong_wx || []
  const inter = attack.filter((w) => strong.includes(w))
  return { attack, strong, inter }
})
// 共振五行下涨停池内连板最高的几只（龙头候选）
const resonanceStocks = computed(() => {
  const ws = resonance.value.inter
  if (!ws.length) return []
  const out: any[] = []
  for (const w of ws) out.push(...(stockGroups.value[w] || []))
  return out
    .sort((a, b) => (b.consecutive || 0) - (a.consecutive || 0))
    .slice(0, 6)
})

// 决策话术
const decisionText = computed(() => {
  if (!daily.value) return ''
  const r = resonance.value
  const jc = daily.value.jianchu_grade
  const cap = Math.round((daily.value.jianchu_cap || 0) * 100)
  const jcWord = jc === '吉' ? '可开新仓，顺势进攻' : jc === '凶' ? '忌开新仓，防守为主' : '中性观望，轻仓试错'
  const jcNote = curDayAgg.value?.jianchu_note || ''
  let dir = ''
  if (r.inter.length) dir = `共振方向【${r.inter.join(' ')}】：日历宜攻与盘面资金超一致，确定性最高，主攻该五行龙头。`
  else if (r.attack.length) dir = `日历宜攻【${r.attack.join(' ')}】但盘面未共振，进攻需谨慎，只做该五行最强个股。`
  else dir = '今日宜攻五行缺位，观望为主。'
  const mood = prevMood.value
  const moodTxt = mood
    ? `昨日情绪${mood.verdict}（封板率${mood.sealRate}% / 最高${mood.desc.height}板 / 晋级率${mood.desc.promotion}%），`
    : ''
  const volTxt = mood?.vol
    ? `量能${mood.vol.verdict}（成交${mood.vol.amount}亿${mood.vol.chgTxt}），${mood.vol.rule}`
    : ''
  const holidayTxt = daily.value.holiday_soon
    ? `⚠️ 未来2天内有节假日休市（连休${daily.value.holiday_days ?? ''}天），仓位上限硬性压缩至 ${(daily.value.jianchu_cap * 100).toFixed(0)}%：节日避险、防长假消息发酵，严禁满仓。`
    : ''
  return `${daily.value.jianchu}日·${jc}，仓位上限约${cap}%（${jcWord}）；${jcNote ? '建除注：' + jcNote + '。' : ''}${dir}${moodTxt}${volTxt}${holidayTxt}`
})

// 前一交易日的情绪周期 + 量能（取自 /api/review/emotion）
const prevEmotion = computed<any>(() => {
  const prev = prevTradingDay(date.value)
  return emotionRows.value.find((r) => r.date === prev) || null
})

const prevMood = computed(() => {
  const e = prevEmotion.value
  if (!e) return null
  const seal = Math.round(e.seal_rate ?? 0)
  const desc = { height: e.max_height ?? 0, promotion: e.max_height ? Math.round(e.promotion ?? 0) : null }
  const verdict = seal >= 70 ? '亢奋' : seal >= 55 ? '企稳' : seal >= 40 ? '降温' : '冰点'
  const ruleStrict = verdict === '冰点' || verdict === '降温'
    ? '情绪退潮期，追高易炸板，只做最强共振龙头或直接空仓。'
    : '情绪允许做多，按建除仓位上限执行。'
  let vol: any = null
  if (e.amount) {
    const amt = e.amount
    const chg = e.amount_chg != null ? e.amount_chg : null
    const chgPct = chg != null ? Math.round((chg / (amt - chg)) * 100) : null // 量能相对前日增幅
    const chgTxt = chg == null ? '' : chg >= 0 ? `较前日+${Math.round(chg)}亿` : `较前日${Math.round(chg)}亿`
    const verdict = chg == null ? '平' : chgPct != null && chgPct >= 15 ? '放量' : chgPct != null && chgPct <= -15 ? '缩量' : '平量'
    vol = {
      amount: Math.round(amt), chg,
      verdict,
      chgTxt,
      rule:
        verdict === '放量' ? '放量上攻更有资金承接，可加大做多信心。'
        : verdict === '缩量' ? '两市缩量，流动性收缩，仓位应保守，追涨性价比低。'
        : '量能平稳，按常规节奏。',
    }
  }
  return { verdict, sealRate: seal, desc, vol }
})

/* ============ 回测统计与图 ============ */
const btStats = computed(() => {
  const rows = btRows.value
  if (!rows.length) return null
  const pcts = rows.map((r) => r.attack_pct).filter((v: any) => v != null)
  if (!pcts.length) return null
  const avg = pcts.reduce((a: number, b: number) => a + b, 0) / pcts.length
  // 共振日（日卦宜攻∩当日盘面强）的占比均值 vs 全部
  const resoDays: number[] = []
  const nonReso: number[] = []
  for (const r of rows) {
    const strong = topWxKeys(r.wx_count)
    const inter = r.attack.filter((w: string) => strong.includes(w))
    const v = r.attack_pct
    if (v == null) continue
    if (inter.length) resoDays.push(v); else nonReso.push(v)
  }
  const avgOf = (arr: number[]) => (arr.length ? arr.reduce((a, b) => a + b, 0) / arr.length : null)
  return {
    avg,
    avgReso: avgOf(resoDays),
    avgNon: avgOf(nonReso),
    resoCount: resoDays.length,
    nonCount: nonReso.length,
  }
})
function topWxKeys(count: Record<string, number>): string[] {
  const keys = Object.keys(count || {})
  const max = Math.max(...keys.map((k) => count[k] || 0), 0)
  const th = Math.max(max / 5, 0)
  return keys.filter((k) => (count[k] || 0) >= th)
}

const btOption = computed(() => {
  const rows = [...btRows.value].reverse()
  const datesA = rows.map((r) => fmtDate(r.date))
  const vals = rows.map((r) => (r.attack_pct != null ? Math.round(r.attack_pct * 1000) / 10 : null))
  const cats = rows.map((r) => r.jc_grade)
  const color = (v: number | null, idx: number) =>
    v == null ? 'rgba(0,0,0,0)' : cats[idx] === '吉' ? '#ef5350' : cats[idx] === '凶' ? '#26a69a' : '#ffd54f'
  return {
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      axisPointer: { type: 'cross' },
      formatter: (ps: any[]) => {
        const p = ps[0]
        const r = rows[p.dataIndex]
        return `${p.axisValue} · ${r.ganzhi}<br/>宜攻占比: <b>${p.value == null ? '—' : p.value + '%'}</b><br/>攻: ${r.attack.join(' ')} 避: ${r.avoid.join(' ')}<br/>建除: ${r.jianchu}（${r.jc_grade}）`
      },
    },
    grid: { left: 44, right: 16, top: 26, bottom: 22 },
    xAxis: { type: 'category', data: datesA, axisLabel: { fontSize: 9, rotate: 30 }, axisLine: { lineStyle: { color: 'var(--chart-line)' } } },
    yAxis: { type: 'value', min: 0, max: 60, axisLabel: { formatter: '{value}%', fontSize: 10 } },
    series: [
      {
        name: '宜攻五行涨停占比',
        type: 'bar',
        data: vals.map((v, i) => ({ value: v, itemStyle: { color: color(v, i) } })),
        markLine: { data: [{ yAxis: 20, lineStyle: { color: 'var(--accent)' }, label: { formatter: '均值线', fontSize: 9 } }] },
      },
    ],
  }
})

/* ============ 月历网格 ============ */
function firstDow(): number {
  const c = monthData.value[0]
  if (!c) return 0
  return new Date(+c.ymd.slice(0, 4), +c.ymd.slice(4, 6) - 1, 1).getDay()
}
const gridCells = computed(() => {
  const cells: (any | null)[] = Array(firstDow()).fill(null)
  for (const c of monthData.value) cells.push(c)
  while (cells.length % 7 !== 0) cells.push(null)
  return cells
})

const stockTab = ref(WX[0])
const tabCount = (w: string) => (stockGroups.value[w] || []).length
const isResoTab = (w: string) => resonance.value.inter.includes(w)
const isStrongTab = (w: string) => (daily.value?.strong_wx || []).includes(w)

/* ============ 日K双入口（复用全网热榜方案：点代码 → 自绘日K；点名称/整行 → 东财 iframe） ============ */
const klineModal = ref<{ code: string; name: string } | null>(null)
const localKline = ref<{ code: string; name: string } | null>(null)
function normCode(s: any): string {
  return (s.code || '').replace(/\.(SH|SZ)$/, '')
}
function openKline(s: any) {
  klineModal.value = { code: normCode(s), name: s.name || s.code }
}
function openLocalKline(s: any) {
  localKline.value = { code: normCode(s), name: s.name || s.code }
}

onMounted(loadDates)
</script>

<template>
  <div class="xx">
    <h1 class="page-title">玄学预测 · 五行盘局</h1>
    <div class="page-sub">择时（建除仓位）→ 定方向（日历宜攻 × 盘面强五行共振）→ 选龙头（共振五行高位票）→ 回测验证。</div>

    <div v-if="err" class="down" style="font-size: 13px">{{ err }}</div>

    <!-- 顶部导航 -->
    <div class="nav-bar">
      <button class="ghost" @click="prevDay()" :disabled="!dates.includes(date)">‹ 前一交易日</button>
      <div class="nav-date">
        <b>{{ fmtDate(date) }}</b>
        <span v-if="daily" class="nav-gz" :style="{ color: WX_COLORS[daily.day_wx] }">{{ daily.day_ganzhi }}（{{ daily.day_wx }}）</span>
        <span v-if="daily" class="nav-jc" :style="{ color: JC_COLOR[daily.jianchu_grade] }">{{ daily.jianchu }}日·{{ daily.jianchu_grade }}</span>
      </div>
      <button class="ghost" @click="nextDay()" :disabled="date === dates[dates.length - 1]">下一交易日 ›</button>
      <button class="ghost" @click="moveTo(dates[dates.length - 1])">今日</button>
      <TradeDatePicker :model-value="date" :dates="dates" @update:model-value="moveTo" />
    </div>

    <div v-if="loading" class="muted" style="padding: 24px 0; text-align: center"><span class="spin" />推演中…</div>

    <template v-else-if="daily">
      <!-- ① 决策卡（一行结论） -->
      <div class="card decision-card">
        <div class="dc-head">
          <span class="dc-label">今日决策</span>
          <span v-if="resonance.inter.length" class="pill reso-pill">共振 {{ resonance.inter.join(' ') }}</span>
        </div>
        <div class="dc-text">{{ decisionText }}</div>
        <div v-if="daily.holiday_soon" class="hiliday-bar down">
          节假日风控生效：未来 2 个自然日内存在节假日/调休休市（连休 {{ daily.holiday_days }} 天）→ 仓位上限压缩至 {{ (daily.holiday_days >= 7 ? '33%' : daily.holiday_days >= 4 ? '40%' : '50%') }}（假期越长仓位越低）
        </div>
        <div v-if="prevEmotion" class="mood-bar">
          <div class="mb-head">
            <span class="mb-label">昨日情绪·量能（{{ fmtDate(prevEmotion.date) }}）</span>
            <span class="mb-verdict" :class="prevMood?.verdict === '亢奋' || prevMood?.verdict === '企稳' ? 'up' : 'down'">{{ prevMood?.verdict }}</span>
          </div>
          <div class="mb-metrics">
            <span>封板率 <b :class="prevEmotion.seal_rate >= 70 ? 'up' : prevEmotion.seal_rate >= 40 ? '': 'down'">{{ prevEmotion.seal_rate?.toFixed(0) }}%</b></span>
            <span>炸板率 <b :class="prevEmotion.break_rate <= 25 ? 'up' : 'down'">{{ prevEmotion.break_rate?.toFixed(0) }}%</b></span>
            <span>最高板 <b :class="prevEmotion.max_height >= 5 ? 'up' : ''">{{ prevEmotion.max_height }}</b></span>
            <span>晋级率 <b :class="prevEmotion.seal_rate >= 70 ? 'up' : ''">{{ prevEmotion.promotion?.toFixed(0) }}%</b></span>
            <span>量能 <b :class="(prevEmotion.amount_chg ?? 0) >= 0 ? 'up' : 'down'">{{ prevMood?.vol?.amount }}亿{{ prevMood?.vol?.chgTxt }}</b></span>
          </div>
          <div class="mb-rule">{{ prevMood?.vol?.rule }}</div>
        </div>
        <div class="dc-meta">
          <span v-if="resonance.inter.length" style="color: var(--gold)">
            共振五行建议关注：<b>{{ resonance.inter.map((w: string) => w + '(' + tabCount(w) + '涨停)').join(' ｜ ') }}</b>
          </span>
        </div>
      </div>

      <!-- ② 共振战地卡：宜攻 × 盘面强 → 交集 → 龙头 -->
      <div class="card resonance-card">
        <div class="card-title">② 共振战地 · 三维定位</div>
        <div class="resonance-3col">
          <div class="r-col">
            <div class="r-col-title" style="color: var(--up)">日历宜攻</div>
            <div class="r-wx">
              <span v-for="w in resonance.attack" :key="w" class="wx-chip" :style="{ color: WX_COLORS[w], borderColor: WX_COLORS[w] }">{{ w }}</span>
            </div>
          </div>
          <div class="r-col">
            <div class="r-col-title" style="color: var(--accent)">盘面强五行</div>
            <div class="r-wx">
              <span v-for="w in resonance.strong" :key="w" class="wx-chip" :style="{ color: WX_COLORS[w], borderColor: WX_COLORS[w] }">{{ w }}</span>
            </div>
          </div>
          <div class="r-col" :class="{ dim: !resonance.inter.length }">
            <div class="r-col-title" style="color: var(--gold)">共振交集</div>
            <div class="r-wx" v-if="resonance.inter.length">
              <span v-for="w in resonance.inter" :key="w" class="wx-chip big" :style="{ color: WX_COLORS[w], borderColor: WX_COLORS[w], background: WX_COLORS[w] + '22' }">{{ w }}</span>
            </div>
            <div class="muted" v-else>无交集，观望</div>
          </div>
        </div>

        <!-- 共振龙头清单（决策核心输出） -->
        <div class="reso-dir-wrap" v-if="resonance.inter.length">
          <div class="r-dir-title" style="color: var(--gold)">主攻方向 · 共振五行龙头（按连板排序，点代码看自绘日K / 点名称看东财）</div>
          <div class="stock-grid">
            <div v-for="s in resonanceStocks" :key="s.code" class="stock-cell" @click="openKline(s)">
              <div class="sc-name cell-link" title="点击看东方财富K线" @click.stop="openKline(s)">{{ s.name }}</div>
              <div class="sc-code cell-link" title="点击看自绘日K" @click.stop="openLocalKline(s)">{{ s.code }}</div>
              <div class="sc-con" :class="(s.consecutive || 0) >= 2 ? 'up' : ''">{{ s.consecutive || 1 }}板</div>
              <div class="sc-ind" v-if="s.industry">{{ s.industry }}</div>
              <div class="sc-pct dim-cell">{{ s.pct != null ? s.pct.toFixed(2) + '%' : '' }}</div>
            </div>
          </div>
        </div>
      </div>

    <!-- 自绘日K弹窗（点代码 → 本地日K，ECharts 蜡烛图 + 成交量） -->
    <KlineModal v-if="localKline" :code="localKline.code" :name="localKline.name" @close="localKline = null" />

    <!-- 东方财富日K弹窗（点名称/整行 → 东财 iframe） -->
    <EmChartModal :show="!!klineModal" :code="klineModal?.code ?? ''" :name="klineModal?.name" wide @close="klineModal = null" />

      <!-- ③ 今日候选池（事前预测：基日=昨日，预测 date 表现） -->
      <div class="pair-grid">
      <div class="card" v-if="predData">
        <div class="card-title">
          <span>③ 今日候选 · 五行共振关注（{{ predData.base }} 涨停/强势建池，共 {{ predData.total }} 只<template v-if="predData.dropped_total">，过滤 {{ predData.dropped_total }} 只高位滞涨</template>）</span>
          <span class="muted" style="font-size: 12px; margin-left: auto">
            猜因：昨收≥5% ∪ 近20日涨停 ∩ 量比≥1.2 ｜ 共振=日历宜攻({{ predData.attack?.join(' ') }}) × 昨日资金({{ predData.strong?.join(' ') }})
          </span>
        </div>
        <div class="pred-summary">
          <span v-for="(gk, gi) in [['共振', 0], ['宜攻', 1], ['盘面强', 2], ['随缘', 3]]" :key="gi" class="pred-g">
            <b :style="{ color: gi === 0 ? 'var(--gold)' : gi === 1 ? 'var(--up)' : gi === 2 ? 'var(--accent)' : 'var(--text-dim)' }">{{ gk[0] }}</b>
            <span>{{ predData.groups[gk[0]].length }} 只</span>
          </span>
        </div>
        <div class="reso-dir-wrap" v-if="predData.top?.length">
          <div class="r-dir-title" style="color: var(--gold)">主攻方向 · 共振龙头（点代码看自绘日K / 点名称看东财）</div>
          <div class="stock-grid">
            <div v-for="s in predData.top" :key="s.code" class="stock-cell" @click="openKline(s)">
              <div class="sc-name cell-link" title="点击看东方财富K线" @click.stop="openKline(s)">{{ s.name }}</div>
              <div class="sc-code cell-link" title="点击看自绘日K" @click.stop="openLocalKline(s)">{{ s.code }}<span class="sc-src" v-if="s.src === 'strong'">补涨</span></div>
              <div class="sc-con" :class="(s.consecutive || 0) >= 2 ? 'up' : ''">{{ s.consecutive || 1 }}板</div>
              <div class="sc-ind" v-if="s.industry">{{ s.wx }}·{{ s.industry }}</div>
              <div class="sc-pct dim-cell">
                {{ s.pct != null ? s.pct.toFixed(2) + '%' : '' }}
                <span class="muted" style="font-size: 10px"> VR{{ s.vol_ratio }}</span>
              </div>
              <div class="sc-tech" v-if="s.pos60 != null">
                <span :style="{ color: s.pos60 >= 96 ? 'var(--down)' : 'var(--text-dim)' }">60日{{ s.pos60 }}%</span>
                <span class="muted">MA20{{ s.ma20_slope > 0 ? '↑' : '↓' }}</span>
              </div>
            </div>
          </div>
        </div>

        <!-- 已过滤：高位滞涨反抽出货 -->
        <div v-if="predData.dropped?.length" class="drop-note">
          <div class="r-dir-title" style="color: var(--down)">已被过滤 · 高位滞涨（60日高点内，昨日未封板，疑似反抽出货）</div>
          <div class="stock-grid dim">
            <div v-for="s in predData.dropped" :key="s.code" class="stock-cell" @click="openKline(s)">
              <div class="sc-name cell-link" title="点击看东方财富K线" @click.stop="openKline(s)">{{ s.name }}</div>
              <div class="sc-code cell-link" title="点击看自绘日K" @click.stop="openLocalKline(s)">{{ s.code }}</div>
              <div class="sc-ind">{{ s.industry }}</div>
              <div class="sc-pct">{{ s.pct?.toFixed(2) }}% <span class="muted">60日{{ s.pos60 }}%</span></div>
            </div>
          </div>
        </div>

        <!-- 分档候选明细 -->
        <div class="cand-tiers">
          <div v-for="(gk, gi) in [['共振', 0], ['宜攻', 1], ['盘面强', 2]]" :key="gi" class="cand-tier">
            <div class="ct-head" :style="{ color: gi === 0 ? 'var(--gold)' : gi === 1 ? 'var(--up)' : 'var(--accent)' }">
              {{ gk[0] }} <span class="muted">{{ predData.groups[gk[0]].length }}</span>
            </div>
            <table v-if="predData.groups[gk[0]].length" class="stock-table mini">
              <thead><tr><th>代码</th><th>名称</th><th>天数/板</th><th>行业(五行)</th><th>昨涨幅</th><th>量比</th></tr></thead>
              <tbody>
                <tr v-for="s in predData.groups[gk[0]]" :key="s.code" @click="openKline(s)" class="clickable-row">
                  <td class="dim-cell cell-link" title="点击看自绘日K" @click.stop="openLocalKline(s)">{{ s.code }}</td>
                  <td class="cell-link" title="点击看东方财富K线" @click.stop="openKline(s)"><b>{{ s.name }}</b><span class="sc-src" v-if="s.src === 'strong'">补涨</span></td>
                  <td :class="(s.consecutive || 0) >= 2 ? 'up' : ''">{{ s.consecutive || 1 }}板</td>
                  <td class="dim-cell"><span :style="{ color: WX_COLORS[s.wx] }">{{ s.wx }}</span>·{{ s.industry }}</td>
                  <td :class="s.pct >= 9 ? 'up' : ''">{{ s.pct.toFixed(2) }}%</td>
                  <td class="dim-cell">{{ s.vol_ratio }}</td>
                </tr>
              </tbody>
            </table>
            <div v-else class="muted" style="padding: 6px 0; font-size: 12px">今日无{{ gk[0] }}五行票，观望或关注盘面强档。</div>
          </div>
        </div>
      </div>

      <!-- ④ 昨日候选结算（预测准确性验证） -->
      <div class="card" v-if="settleData">
        <div class="card-title">
          <span>④ 候选结算 · 预测命中验证（{{ settleData.date }} 当日）</span>
          <span class="bt-snapshot" v-if="settleData.total">
            命中(收涨) <b class="up">{{ settleData.hits }}/{{ settleData.total }}</b> ｜ 命中率 <b style="color: var(--accent)">{{ (settleData.hit_rate * 100).toFixed(1) }}%</b>
          </span>
        </div>
        <div v-if="settleData.total">
          <table class="stock-table mini">
            <thead><tr><th>代码</th><th>名称</th><th>五行</th><th>开盘</th><th>最低</th><th>最高</th><th>收盘</th></tr></thead>
            <tbody>
              <tr v-for="r in settleData.rows" :key="r.code + r.date" class="clickable-row" @click="openKline(r)">
                <td class="dim-cell cell-link" title="点击看自绘日K" @click.stop="openLocalKline(r)">{{ r.code }}</td>
                <td class="cell-link" title="点击看东方财富K线" @click.stop="openKline(r)"><b>{{ r.name }}</b></td>
                <td><span :style="{ color: WX_COLORS[r.wx] }">{{ r.wx }}</span><span class="tier-tag" :class="`tier-${r.tier}`">{{ ['共振','宜攻','盘面强','随缘'][r.tier] }}</span></td>
                <td :class="r.open_pct > 0 ? 'up' : 'down'">{{ r.open_pct }}%</td>
                <td :class="r.low_pct > 0 ? 'up' : 'down'">{{ r.low_pct }}%</td>
                <td :class="r.high_pct > 0 ? 'up' : 'down'">{{ r.high_pct }}%</td>
                <td :class="r.close_pct > 0 ? 'up' : 'down'"><b>{{ r.close_pct }}%</b></td>
              </tr>
            </tbody>
          </table>
          <div class="bt-note muted">
            口径：分母=候选基日（{{ predData?.base || '—' }}）收盘，命中 = 结算日收盘涨幅 &gt; 0。全部候选（含补涨强票）参与统计，共振档更高命中代表日历×资金玩法有效。
          </div>
        </div>
        <div v-else class="muted" style="padding: 12px 0">该日尚未有候选池结算数据（需次日收盘后回溯）。</div>
      </div>
      </div>

      <details class="card reso-more">
        <summary class="card-title reso-summary"><span>📚 参考区 · 涨停池五行分布 / 回测 / 月历</span><span class="muted" style="font-size:12px">（点击展开）</span></summary>

      <!-- ⑤ 当日涨停池 · 五行分布（原③ 顺延） -->
      <div class="card">
        <div class="card-title">⑤ 当日涨停池 · 五行分布（{{ daily.zt_total }} 家）</div>
        <div class="wx-bars">
          <div v-for="w in WX" :key="w" class="bar-row">
            <span class="bar-name" :style="{ color: WX_COLORS[w] }">{{ w }}</span>
            <div class="bar-track">
              <div class="bar-fill" :style="{ width: daily.wx_ratio[w] != null ? daily.wx_ratio[w]! * 100 + '%' : '0%', background: WX_COLORS[w] }" />
            </div>
            <span class="bar-val">{{ daily.wx_count[w] || 0 }}家</span>
            <span class="bar-tag">
              <span class="tag" v-if="isResoTab(w)" style="color: var(--gold); border-color: var(--gold)">共振</span>
              <span class="tag" v-else-if="isStrongTab(w)" style="color: var(--accent); border-color: var(--accent)">盘面强</span>
              <span class="tag" v-else-if="(daily.attack_wx || []).includes(w)" style="color: var(--up); border-color: var(--up)">宜攻</span>
              <span class="tag" v-else-if="(daily.avoid_wx || []).includes(w)" style="color: var(--down); border-color: var(--down)">宜避</span>
            </span>
          </div>
        </div>

        <div class="stock-tabs">
          <button
            v-for="w in WX"
            :key="w"
            :class="{ 'tab-on': stockTab === w, 'tab-reso': isResoTab(w) }"
            :style="stockTab === w ? { color: WX_COLORS[w], borderColor: WX_COLORS[w], background: WX_COLORS[w] + '22' } : {}"
            @click="stockTab = w"
          >
            {{ w }}（{{ tabCount(w) }}）<span v-if="isResoTab(w)" style="font-size: 10px">共鸣</span>
          </button>
        </div>
        <div v-if="!(stockGroups[stockTab] || []).length" class="muted" style="padding: 8px">当日无{{ stockTab }}行涨停。请切换其他五行或日期。</div>
        <table v-else class="stock-table">
          <thead><tr><th>代码</th><th>名称</th><th>连板</th><th>行业</th><th>涨幅</th><th title="涨停当日成交量 / 当日前5个交易日均量">量比</th><th title="当日收盘 / 5个交易日前收盘 - 1">5日</th></tr></thead>
          <tbody>
            <tr v-for="s in stockGroups[stockTab]" :key="s.code" class="clickable-row" @click="openKline(s)">
              <td class="dim-cell cell-link" title="点击看自绘日K" @click.stop="openLocalKline(s)">{{ s.code }}</td>
              <td class="cell-link" title="点击看东方财富K线" @click.stop="openKline(s)"><b>{{ s.name }}</b></td>
              <td><span :class="(s.consecutive || 0) >= 2 ? 'up' : ''">{{ s.consecutive || 1 }} 板</span></td>
              <td class="dim-cell">{{ s.industry }}</td>
              <td class="dim-cell">{{ s.pct != null ? s.pct.toFixed(2) + '%' : '—' }}</td>
              <td class="dim-cell">{{ s.vol_ratio != null ? s.vol_ratio.toFixed(2) : '—' }}</td>
              <td :class="s.chg5 == null ? 'dim-cell' : s.chg5 > 0 ? 'up' : s.chg5 < 0 ? 'down' : ''">{{ s.chg5 != null ? s.chg5.toFixed(2) + '%' : '—' }}</td>
            </tr>
          </tbody>
        </table>
        <div class="bt-note muted">量比/5日取自本地日K：量比=涨停当日量÷前5交易日均量，5日=当日收盘较5交易日前收盘；日K未入库显示「—」。</div>
      </div>

      <!-- ④ 回测验证 -->
      <div class="card">
        <div class="card-title">
          <span>⑥ 历史验证 · 宜攻五行表现（近 45 交易日）</span>
          <span v-if="btStats" class="bt-snapshot">
            全样本均值 <b style="color: var(--accent)">{{ (btStats.avg * 100).toFixed(1) }}%</b>
            <template v-if="btStats.avgReso != null">｜共振日 <b class="up">{{ (btStats.avgReso * 100).toFixed(1) }}%</b>（{{ btStats.resoCount }}日）</template>
            <template v-if="btStats.avgNon != null">｜非共振 <b class="down">{{ (btStats.avgNon * 100).toFixed(1) }}%</b></template>
          </span>
        </div>
        <EChart v-if="btRows.length" :option="btOption" height="260px" />
        <div v-else class="muted" style="padding: 12px 0">暂无回测数据</div>
        <div class="bt-note muted" v-if="btStats && btStats.avgReso != null">
          共振日宜攻五行在当涨停池的占比均值【{{ (btStats.avgReso * 100).toFixed(1) }}%】{{ btStats.avgReso > btStats.avg ? '高于' : '持平/低于' }}全样本均值——验证"日历×盘面共振"策略是否跑赢。
        </div>
      </div>

      <!-- ⑦ 月历 -->
      <div class="card">
        <div class="cal-head">
          <button class="ghost" @click="shiftMonth(-1)">‹</button>
          <span class="cal-month">{{ fmtMonth(selMonth) }}</span>
          <button class="ghost" @click="shiftMonth(1)">›</button>
          <button class="ghost" @click="selMonth = currentMonth(); loadMonthOnly()">今月</button>
          <span class="muted" style="margin-left: auto; font-size: 12px">点击日期切换到对应盘局</span>
        </div>
        <div class="week-row">
          <span v-for="(w, i) in ['日', '一', '二', '三', '四', '五', '六']" :key="i" class="week-head">{{ w }}</span>
        </div>
        <div class="cal-grid">
          <div
            v-for="(c, i) in gridCells"
            :key="i"
            :class="{ 'cal-cell': c, 'cal-empty': !c, 'cal-sel': c && c.ymd === date }"
            @click="clickDayCell(c)"
          >
            <template v-if="c">
              <div class="cell-top">
                <span class="cell-day">{{ c.ymd.slice(6) }}</span>
                <span class="cell-zt" v-if="c.zt_count">▲{{ c.zt_count }}</span>
              </div>
              <div class="cell-gz" :style="{ color: WX_COLORS[c.day_wx] }">{{ c.day_ganzhi }}</div>
              <div class="cell-jc" :style="{ color: JC_COLOR[c.jianchu_grade] }">{{ c.jianchu }}</div>
              <div class="cell-note" v-if="c.zt_count">{{ c.lunar_day }}</div>
            </template>
          </div>
        </div>
      </div>
      </details>
    </template>
  </div>
</template>

<style scoped>
.xx { display: flex; flex-direction: column; gap: 12px; }
.card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }
.card-title { display: flex; align-items: center; gap: 10px; font-size: 14px; font-weight: 700; margin-bottom: 10px; flex-wrap: wrap; }

/* 顶部导航 */
.nav-bar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
.nav-date { display: flex; align-items: center; gap: 10px; font-size: 16px; padding: 0 12px; }
.nav-gz, .nav-jc { font-size: 14px; font-weight: 700; }

/* 决策卡 */
.decision-card { border-color: var(--gold); background: linear-gradient(180deg, var(--panel-2), var(--panel)); }
.dc-head { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
.dc-label { font-size: 13px; font-weight: 800; color: var(--gold); letter-spacing: 1px; }
.reso-pill { color: var(--gold); border-color: var(--gold); font-weight: 700; }
.dc-text { font-size: 14px; line-height: 1.8; color: var(--text); }
.mood-bar { margin-top: 10px; padding: 8px 10px; background: var(--bg); border-radius: 8px; border: 1px solid var(--border); }
.mb-head { display: flex; align-items: center; gap: 8px; }
.mb-label { font-size: 12px; font-weight: 800; color: var(--text-dim); }
.mb-verdict { font-size: 13px; font-weight: 800; }
.mb-metrics { display: flex; flex-wrap: wrap; gap: 4px 16px; margin-top: 6px; font-size: 12px; color: var(--text-dim); }
.mb-metrics b { color: var(--text); }
.mb-rule { margin-top: 5px; font-size: 12px; color: var(--icon); }
.dc-meta { font-size: 13px; margin-top: 6px; color: var(--text-dim); }
.hiliday-bar { margin-top: 10px; padding: 6px 10px; border: 1px dashed var(--down); border-radius: 8px; font-size: 13px; font-weight: 700; background: var(--down-transparent); }

/* 共振 */
.resonance-3col { display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 10px; margin-bottom: 12px; }
@media (max-width: 760px) { .resonance-3col { grid-template-columns: 1fr; } }
.r-col { background: var(--bg); border-radius: 8px; padding: 10px 12px; }
.r-col-title { font-size: 12px; font-weight: 800; margin-bottom: 8px; }
.r-wx { display: flex; gap: 6px; flex-wrap: wrap; }
.wx-chip { font-size: 16px; font-weight: 700; border: 1px solid; border-radius: 8px; padding: 0 9px; line-height: 1.6; }
.wx-chip.big { font-size: 20px; }
.reso-dir-wrap { border-top: 1px dashed var(--border); padding-top: 10px; }
.r-dir-title { font-size: 13px; font-weight: 800; margin-bottom: 8px; }
.stock-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(168px, 1fr)); gap: 8px; }
.stock-cell { background: var(--bg); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; cursor: pointer; }
.stock-cell:hover { border-color: var(--gold); }


.sc-name { font-weight: 800; font-size: 13px; }
.sc-code { font-size: 11px; color: var(--text-dim); margin-top: 1px; }
.sc-con { font-size: 12px; font-weight: 700; margin-top: 2px; }
.sc-ind { font-size: 11px; color: var(--text-dim); margin-top: 2px; }
.sc-pct { font-size: 11px; margin-top: 2px; }
.sc-tech { font-size: 10px; color: var(--text-dim); margin-top: 2px; display: flex; gap: 6px; }
.drop-note { border-top: 1px dashed var(--border); margin-top: 12px; padding-top: 10px; }
.stock-grid.dim .stock-cell { opacity: 0.75; }

/* 五行占比 */
.wx-bars { display: flex; flex-direction: column; gap: 5px; margin-bottom: 12px; }
.bar-row { display: flex; align-items: center; gap: 8px; }
.bar-name { width: 22px; text-align: center; font-weight: 700; font-size: 14px; }
.bar-track { flex: 1; height: 13px; background: var(--bg); border-radius: 6px; overflow: hidden; }
.bar-fill { height: 100%; border-radius: 6px; transition: width 0.4s ease; }
.bar-val { width: 44px; font-size: 12px; color: var(--text-dim); text-align: right; }
.bar-tag { width: 62px; display: flex; justify-content: flex-end; }
.tag { font-size: 10px; border: 1px solid; border-radius: 4px; padding: 0 4px; }

/* 个股表 */
.stock-tabs { display: flex; gap: 6px; margin-bottom: 8px; flex-wrap: wrap; }
.stock-tabs button { padding: 4px 12px; font-size: 12px; border: 1px solid var(--border); border-radius: 6px; background: var(--bg); color: var(--text); cursor: pointer; }
.stock-tabs .tab-reso { border-color: var(--gold) !important; color: var(--gold) !important; }
.stock-table, .bt-table { width: 100%; border-collapse: collapse; font-size: 12px; }
.stock-table th, .bt-table th { text-align: left; color: var(--text-dim); font-weight: 600; padding: 4px 6px; border-bottom: 1px solid var(--border); white-space: nowrap; }
.stock-table td { padding: 4px 6px; border-bottom: 1px solid var(--border); }
.dim-cell { color: var(--text-dim); }
.muted { color: var(--text-dim); font-size: 12px; padding: 8px 0; }
.up { color: var(--up); }
.down { color: var(--down); }

/* 回测 */
.bt-snapshot { font-size: 12px; color: var(--text-dim); margin-left: auto; }
.bt-note { padding: 6px 0 0; }

/* 月历 */
.cal-head { display: flex; align-items: center; gap: 6px; margin-bottom: 8px; }
.cal-month { font-weight: 700; font-size: 14px; min-width: 76px; text-align: center; }
.week-row { display: grid; grid-template-columns: repeat(7, 1fr); margin-bottom: 4px; }
.week-head { text-align: center; font-size: 11px; color: var(--text-dim); }
.cal-grid { display: grid; grid-template-columns: repeat(7, 1fr); gap: 3px; }
.cal-cell { background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 4px 5px; min-height: 52px; cursor: pointer; transition: border-color 0.15s, background 0.15s; }
.cal-cell:hover { border-color: var(--accent); }
.cal-sel { border-color: var(--gold); background: var(--panel-2); }
.cal-empty { min-height: 52px; }
.cell-top { display: flex; justify-content: space-between; align-items: center; }
.cell-day { font-size: 12px; font-weight: 700; }
.cell-zt { font-size: 10px; color: var(--up); font-weight: 700; }
.cell-gz { font-size: 12px; font-weight: 600; margin-top: 2px; }
.cell-jc { font-size: 11px; margin-top: 1px; }
.cell-note { font-size: 10px; color: var(--text-dim); margin-top: 1px; }

/* 候选预测 / 结算 */
.pred-summary { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 10px; }
.pred-g { font-size: 12px; display: flex; align-items: center; gap: 6px; background: var(--bg); border-radius: 6px; padding: 5px 10px; }
.cand-tiers { display: grid; grid-template-columns: repeat(auto-fill, minmax(300px, 1fr)); gap: 10px; margin-top: 12px; }
.pair-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; align-items: start; }
@media (max-width: 900px) { .pair-grid { grid-template-columns: 1fr; } }
.cand-tier { background: var(--bg); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; }
.ct-head { font-size: 13px; font-weight: 800; margin-bottom: 6px; }
.stock-table.mini th, .stock-table.mini td { padding: 3px 5px; font-size: 11px; }
.clickable-row { cursor: pointer; }
.clickable-row:hover td { background: var(--panel-2); }
.cell-link { cursor: pointer; }
.cell-link:hover { color: var(--gold); }
.sc-src { font-size: 9px; color: var(--accent); border: 1px solid var(--accent); border-radius: 3px; padding: 0 3px; margin-left: 4px; }
.tier-tag { font-size: 9px; border: 1px solid var(--border); border-radius: 3px; padding: 0 3px; margin-left: 4px; color: var(--text-dim); }
.tier-0 { color: var(--gold); border-color: var(--gold); }
.tier-1 { color: var(--up); border-color: var(--up); }
.tier-2 { color: var(--accent); border-color: var(--accent); }
</style>