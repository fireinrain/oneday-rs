<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { api } from '../api'
import { useLatest } from '../composables/useLatest'
import EChart from '../components/EChart.vue'

interface DiaryRow {
  id: number
  date: string
  mood: string | null
  rating: number | null
  market_note: string | null
  trade_note: string | null
  reflect: string | null
  plan: string | null
  tags: string | null
  zt_count: number | null
  dt_count: number | null
  seal_rate: number | null
  total_amount: number | null
  profit_pct: number | null
  created_at: string | null
  updated_at: string | null
}

const MOOD_MAP: Record<string, string> = {
  climax: '情绪高潮',
  ebb: '退潮',
  ice: '冰点',
  calm: '平静',
  warm: '回暖',
  rally: '主升',
}

const MOOD_COLORS: Record<string, string> = {
  climax: 'var(--up)',
  ebb: 'var(--text-dim)',
  ice: 'var(--accent)',
  calm: 'var(--text-dim)',
  warm: 'var(--down)',
  rally: 'var(--gold)',
}

const diaries = ref<DiaryRow[]>([])
// 列表翻页与单篇读取各自的并发守卫，互不影响
const listReq = useLatest()
const diaryReq = useLatest()
const loading = ref(false)
const err = ref('')
const editing = ref(false)
const saving = ref(false)
const confirmingDelete = ref<string | null>(null)
const confirmingClear = ref(false)
const importing = ref(false)
const importMsg = ref('')

const exportFmt = ref('md')
const importFmt = ref('json')
const showExportMenu = ref(false)
const showImportMenu = ref(false)

const page = ref(1)
const pageSize = 10
const total = ref(0)
const totalPages = computed(() => Math.max(1, Math.ceil(total.value / pageSize)))

const today = new Date()
const todayStr = `${today.getFullYear()}${String(today.getMonth() + 1).padStart(2, '0')}${String(today.getDate()).padStart(2, '0')}`

const formDate = ref(todayStr)
const formMood = ref('')
const formRating = ref(0)
const formMarketNote = ref('')
const formTradeNote = ref('')
const formReflect = ref('')
const formPlan = ref('')
const formTags = ref('')
const formProfitPct = ref<number | null>(null)

const showProfitChart = ref(false)
const profitChartLoading = ref(false)
const profitChartOption = ref<any>(null)

const filterMood = ref('')
const filterTag = ref('')
const autoFillData = ref<{ zt_count: number | null; dt_count: number | null; seal_rate: number | null; total_amount: number | null } | null>(null)

async function loadList(p = page.value) {
  // 快速翻页/改筛选时旧页会后到并覆盖新页（页码与内容对不上）。
  const ticket = listReq.begin()
  loading.value = true
  err.value = ''
  try {
    const params: any = { page: p, page_size: pageSize }
    if (filterMood.value) params.mood = filterMood.value
    if (filterTag.value) params.tag = filterTag.value
    const res = await api.diaryList(params)
    if (!listReq.isCurrent(ticket)) return
    diaries.value = res.items || []
    total.value = res.pagination.total || 0
    page.value = p
  } catch (e: any) {
    if (listReq.isCurrent(ticket)) err.value = e?.response?.data?.detail || e.message
  } finally {
    if (listReq.isCurrent(ticket)) loading.value = false
  }
}

async function loadDiary(date: string) {
  const ticket = diaryReq.begin()
  try {
    const res = await api.diaryGet(date)
    if (!diaryReq.isCurrent(ticket)) return
    if (res.diary) {
      const d = res.diary as DiaryRow
      formDate.value = d.date
      formMood.value = d.mood || ''
      formRating.value = d.rating || 0
      formMarketNote.value = d.market_note || ''
      formTradeNote.value = d.trade_note || ''
      formReflect.value = d.reflect || ''
      formPlan.value = d.plan || ''
      formTags.value = d.tags || ''
      formProfitPct.value = d.profit_pct ?? null
      autoFillData.value = { zt_count: d.zt_count, dt_count: d.dt_count, seal_rate: d.seal_rate, total_amount: d.total_amount }
      editing.value = true
    }
  } catch {}
}

async function doAutoFill() {
  try {
    const res = await api.diaryAutoFill(formDate.value)
    autoFillData.value = { zt_count: res.zt_count ?? null, dt_count: res.dt_count ?? null, seal_rate: res.seal_rate ?? null, total_amount: res.total_amount ?? null }
  } catch {}
}

function newDiary() {
  formDate.value = todayStr
  formMood.value = ''
  formRating.value = 0
  formMarketNote.value = ''
  formTradeNote.value = ''
  formReflect.value = ''
  formPlan.value = ''
  formTags.value = ''
  formProfitPct.value = null
  autoFillData.value = null
  editing.value = true
  doAutoFill()
}

async function saveDiary() {
  saving.value = true
  err.value = ''
  try {
    const body: any = { date: formDate.value }
    if (formMood.value) body.mood = formMood.value
    if (formRating.value > 0) body.rating = formRating.value
    if (formMarketNote.value) body.market_note = formMarketNote.value
    if (formTradeNote.value) body.trade_note = formTradeNote.value
    if (formReflect.value) body.reflect = formReflect.value
    if (formPlan.value) body.plan = formPlan.value
    if (formTags.value) body.tags = formTags.value
    if (formProfitPct.value != null && !isNaN(formProfitPct.value)) body.profit_pct = formProfitPct.value
    await api.diarySave(body)
    editing.value = false
    await loadList(1)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    saving.value = false
  }
}

async function deleteDiary(date: string) {
  try {
    await api.diaryDelete(date)
    confirmingDelete.value = null
    if (editing.value && formDate.value === date) editing.value = false
    await loadList(page.value)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  }
}

async function clearAll() {
  try {
    await api.diaryClear()
    confirmingClear.value = false
    err.value = ''
    editing.value = false
    await loadList(1)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  }
}

async function doExport(fmt: string) {
  showExportMenu.value = false
  try {
    const blob = await api.diaryExport(fmt)
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `diary_export.${fmt === 'json' ? 'json' : fmt}`
    a.click()
    URL.revokeObjectURL(url)
  } catch (e: any) {
    err.value = e?.response?.data?.detail || '导出失败'
  }
}

function triggerImport(fmt: string) {
  showImportMenu.value = false
  const ext = fmt === 'json' ? '.json' : fmt === 'md' ? '.md' : '.txt'
  const input = document.createElement('input')
  input.type = 'file'
  input.accept = ext
  input.onchange = async () => {
    const file = input.files?.[0]
    if (!file) return
    importing.value = true
    importMsg.value = ''
    try {
      const text = await file.text()
      if (fmt === 'json') {
        const rows = JSON.parse(text)
        if (!Array.isArray(rows)) throw new Error('JSON 须为数组')
        const res = await api.diaryImport(rows)
        importMsg.value = `成功导入 ${res.imported} 条`
      } else {
        const res = await api.diaryImport([{ date: '__parse__', _raw: text, _fmt: fmt }])
        importMsg.value = `成功导入 ${res.imported} 条`
      }
      await loadList(1)
    } catch (e: any) {
      importMsg.value = e?.message || '导入失败'
    } finally {
      importing.value = false
    }
  }
  input.click()
}

function cancelEdit() {
  editing.value = false
  err.value = ''
}

function fmtDate(d: string) {
  if (d.length === 8) return `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}`
  return d
}

function fmtAmount(v: number | null) {
  if (v == null) return '—'
  return v >= 10000 ? (v / 10000).toFixed(1) + '万亿' : v.toFixed(0) + '亿'
}

function goPage(p: number) {
  if (p < 1 || p > totalPages.value || p === page.value) return
  loadList(p)
}

const PROFIT_UP_RGB = '248,81,73'
const PROFIT_DOWN_RGB = '63,185,80'

function profitBg(pct: number | null): string | undefined {
  if (pct == null || pct === 0) return undefined
  const abs = Math.abs(pct)
  const maxAlpha = 0.18
  const alpha = Math.min(Math.sqrt(abs / 10) * 0.12, maxAlpha)
  const rgb = pct > 0 ? PROFIT_UP_RGB : PROFIT_DOWN_RGB
  return `rgba(${rgb},${alpha.toFixed(3)})`
}

const pageRange = computed(() => {
  const t = totalPages.value
  const c = page.value
  const start = Math.max(1, c - 2)
  const end = Math.min(t, c + 2)
  const range: number[] = []
  for (let i = start; i <= end; i++) range.push(i)
  return range
})

async function openProfitChart() {
  showProfitChart.value = true
  profitChartLoading.value = true
  profitChartOption.value = null
  try {
    const res = await api.diaryProfitSeries()
    const series: { date: string; profit_pct: number }[] = res.series || []
    if (!series.length) {
      profitChartOption.value = null
      return
    }
    const dates = series.map((s) => {
      const d = s.date
      return d.length === 8 ? `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}` : d
    })
    const values = series.map((s) => s.profit_pct)
    const cumValues: number[] = []
    let cum = 0
    for (const v of values) {
      cum += v
      cumValues.push(parseFloat(cum.toFixed(2)))
    }
    profitChartOption.value = {
      tooltip: {
        trigger: 'axis',
        axisPointer: { type: 'cross' },
        formatter(params: any) {
          const p = Array.isArray(params) ? params[0] : params
          return `${p.axisValue}<br/>当日盈利: <b>${values[p.dataIndex]}%</b><br/>累计盈利: <b>${cumValues[p.dataIndex]}%</b>`
        },
      },
      legend: { data: ['当日盈利点', '累计盈利点'], top: 0 },
      grid: { left: 60, right: 30, top: 40, bottom: 30 },
      xAxis: { type: 'category', data: dates, axisLabel: { fontSize: 10, rotate: 30 } },
      yAxis: [
        { type: 'value', name: '当日(%)', axisLabel: { formatter: '{value}%' } },
        { type: 'value', name: '累计(%)', axisLabel: { formatter: '{value}%' } },
      ],
      series: [
        {
          name: '当日盈利点',
          type: 'bar',
          data: values,
          itemStyle: {
            color(params: any) {
              return params.value >= 0 ? '#ef5350' : '#26a69a'
            },
          },
        },
        {
          name: '累计盈利点',
          type: 'line',
          yAxisIndex: 1,
          data: cumValues,
          smooth: true,
          lineStyle: { width: 2 },
          areaStyle: { opacity: 0.15 },
          itemStyle: { color: '#ffd54f' },
        },
      ],
    }
  } catch (e: any) {
    err.value = e?.response?.data?.detail || e.message
  } finally {
    profitChartLoading.value = false
  }
}

onMounted(() => loadList(1))
</script>

<template>
  <div>
    <h1 class="page-title">复盘日记</h1>
    <div class="page-sub">每日交易回顾与反思，温故知新</div>

    <div v-if="err" class="down" style="font-size: 13px; margin-bottom: 12px">{{ err }}</div>
    <div v-if="importMsg" style="font-size: 13px; margin-bottom: 12px" :class="importMsg.includes('失败') ? 'down' : 'muted'">{{ importMsg }}</div>

    <!-- 编辑面板 -->
    <div v-if="editing" class="panel diary-editor">
      <h3>{{ formDate === todayStr ? '今日复盘' : fmtDate(formDate) + ' 复盘' }}</h3>

      <div class="editor-row">
        <label class="field">
          <span>日期</span>
          <input v-model="formDate" type="text" placeholder="YYYYMMDD" @change="doAutoFill" />
        </label>
        <label class="field">
          <span>市场情绪</span>
          <select v-model="formMood">
            <option value="">— 未选择 —</option>
            <option v-for="(label, key) in MOOD_MAP" :key="key" :value="key">{{ label }}</option>
          </select>
        </label>
        <label class="field">
          <span>操作评级</span>
          <div class="star-row">
            <span
              v-for="s in 5"
              :key="s"
              class="star"
              :class="{ active: s <= formRating }"
              @click="formRating = s"
            >★</span>
          </div>
        </label>
      </div>

      <div v-if="autoFillData" class="auto-fill-bar">
        <span v-if="autoFillData.zt_count != null" class="af-item">涨停 <b class="up">{{ autoFillData.zt_count }}</b></span>
        <span v-if="autoFillData.dt_count != null" class="af-item">跌停 <b class="down">{{ autoFillData.dt_count }}</b></span>
        <span v-if="autoFillData.seal_rate != null" class="af-item">封板率 <b>{{ autoFillData.seal_rate.toFixed(1) }}%</b></span>
        <span v-if="autoFillData.total_amount != null" class="af-item">成交额 <b>{{ fmtAmount(autoFillData.total_amount) }}</b></span>
      </div>

      <label class="field" style="margin-top: 12px">
        <span>市场环境回顾</span>
        <textarea v-model="formMarketNote" rows="5" placeholder="今日市场整体走势、板块轮动、资金流向..." />
      </label>
      <label class="field" style="margin-top: 10px">
        <span>操作回顾</span>
        <textarea v-model="formTradeNote" rows="5" placeholder="今日做了什么操作？买入/卖出/观望，理由是什么..." />
      </label>
      <label class="field" style="margin-top: 10px">
        <span>心得反思</span>
        <textarea v-model="formReflect" rows="5" placeholder="做对了什么？做错了什么？下次如何改进..." />
      </label>
      <label class="field" style="margin-top: 10px">
        <span>明日计划</span>
        <textarea v-model="formPlan" rows="4" placeholder="明日关注方向、计划操作、风控要点..." />
      </label>
      <label class="field" style="margin-top: 10px">
        <span>标签（逗号分隔）</span>
        <input v-model="formTags" type="text" placeholder="如: 涨停潮,冰点,空仓,龙头" />
      </label>
      <label class="field" style="margin-top: 10px">
        <span>盈利点百分比</span>
        <input v-model.number="formProfitPct" type="number" step="0.01" min="-100" max="500" placeholder="-100 ~ 500，如 -1.2 或 2.5" />
      </label>

      <div class="flex gap8" style="margin-top: 16px; justify-content: flex-end">
        <button class="ghost" @click="cancelEdit">取消</button>
        <button :disabled="saving" @click="saveDiary">{{ saving ? '保存中…' : '保存' }}</button>
      </div>
    </div>

    <!-- 列表面板 -->
    <div v-else>
      <div class="toolbar">
        <button @click="newDiary">写日记</button>
        <select v-model="filterMood" @change="loadList(1)" style="min-width: 100px">
          <option value="">全部情绪</option>
          <option v-for="(label, key) in MOOD_MAP" :key="key" :value="key">{{ label }}</option>
        </select>
        <input
          v-model="filterTag"
          type="text"
          placeholder="搜索标签"
          style="width: 120px"
          @keyup.enter="loadList(1)"
        />
        <button class="ghost" @click="loadList()">刷新</button>
        <button class="ghost" style="color: var(--gold); border-color: var(--gold)" @click="openProfitChart">盈利曲线</button>

        <!-- 导出按钮 + 下拉 -->
        <div class="dropdown-wrap">
          <button class="ghost" @click="showExportMenu = !showExportMenu; showImportMenu = false">导出 ▾</button>
          <div v-if="showExportMenu" class="dropdown">
            <button @click="doExport('md')">Markdown (.md)</button>
            <button @click="doExport('txt')">纯文本 (.txt)</button>
            <button @click="doExport('json')">JSON (.json)</button>
          </div>
        </div>

        <!-- 导入按钮 + 下拉 -->
        <div class="dropdown-wrap">
          <button class="ghost" :disabled="importing" @click="showImportMenu = !showImportMenu; showExportMenu = false">{{ importing ? '导入中…' : '导入 ▾' }}</button>
          <div v-if="showImportMenu" class="dropdown">
            <button @click="triggerImport('md')">Markdown (.md)</button>
            <button @click="triggerImport('txt')">纯文本 (.txt)</button>
            <button @click="triggerImport('json')">JSON (.json)</button>
          </div>
        </div>

        <button class="ghost clear-btn" @click="confirmingClear = true">清空全部</button>
      </div>

      <div v-if="loading" style="padding: 40px 0; text-align: center; color: var(--text-dim)">
        <span class="spin" />加载中…
      </div>

      <div v-else-if="!diaries.length" class="empty">
        暂无日记，点击「写日记」开始记录每日复盘
      </div>

      <div v-else>
        <div class="diary-list">
          <div
            v-for="d in diaries"
            :key="d.date"
            class="panel diary-card"
            :style="profitBg(d.profit_pct) ? { background: profitBg(d.profit_pct) } : undefined"
            @click="loadDiary(d.date)"
          >
            <div class="dc-header">
              <span class="dc-date">{{ fmtDate(d.date) }}</span>
              <span v-if="d.profit_pct != null" class="dc-profit" :class="d.profit_pct >= 0 ? 'up' : 'down'">{{ d.profit_pct >= 0 ? '+' : '' }}{{ d.profit_pct.toFixed(2) }}%</span>
              <span v-if="d.mood" class="pill" :style="{ color: MOOD_COLORS[d.mood] || 'var(--text-dim)', borderColor: MOOD_COLORS[d.mood] || 'var(--border)' }">
                {{ MOOD_MAP[d.mood] || d.mood }}
              </span>
              <span v-if="d.rating" class="dc-rating">
                <span class="star-on">{{ '★'.repeat(d.rating) }}</span><span class="star-off">{{ '★'.repeat(5 - d.rating) }}</span>
              </span>
            </div>

            <div v-if="d.zt_count != null || d.total_amount != null" class="dc-stats">
              <span v-if="d.zt_count != null">涨停 <b class="up">{{ d.zt_count }}</b></span>
              <span v-if="d.dt_count != null">跌停 <b class="down">{{ d.dt_count }}</b></span>
              <span v-if="d.seal_rate != null">封板率 {{ d.seal_rate.toFixed(1) }}%</span>
              <span v-if="d.total_amount != null">成交额 {{ fmtAmount(d.total_amount) }}</span>
            </div>

            <div v-if="d.market_note" class="dc-section">
              <span class="dc-label">市场</span>
              <span class="dc-text">{{ d.market_note }}</span>
            </div>
            <div v-if="d.trade_note" class="dc-section">
              <span class="dc-label">操作</span>
              <span class="dc-text">{{ d.trade_note }}</span>
            </div>
            <div v-if="d.reflect" class="dc-section">
              <span class="dc-label">反思</span>
              <span class="dc-text">{{ d.reflect }}</span>
            </div>
            <div v-if="d.plan" class="dc-section">
              <span class="dc-label">计划</span>
              <span class="dc-text">{{ d.plan }}</span>
            </div>

            <div v-if="d.tags" class="dc-tags">
              <span v-for="t in d.tags.split(',').map(s => s.trim()).filter(Boolean)" :key="t" class="pill accent">{{ t }}</span>
            </div>

            <div class="dc-actions">
              <button
                class="ghost"
                style="padding: 2px 8px; font-size: 11px; color: var(--up)"
                @click.stop="confirmingDelete = d.date"
              >
                删除
              </button>
            </div>

            <div v-if="confirmingDelete === d.date" class="dc-confirm" @click.stop>
              <span style="font-size: 12px">确认删除？</span>
              <button style="padding: 2px 10px; font-size: 11px" @click="deleteDiary(d.date)">确认</button>
              <button class="ghost" style="padding: 2px 10px; font-size: 11px" @click="confirmingDelete = null">取消</button>
            </div>
          </div>
        </div>

        <!-- 分页 -->
        <div v-if="totalPages > 1" class="pager">
          <button class="ghost" :disabled="page <= 1" @click="goPage(page - 1)">‹</button>
          <button v-if="pageRange[0] > 1" class="ghost" @click="goPage(1)">1</button>
          <span v-if="pageRange[0] > 2" class="pager-ellipsis">…</span>
          <button
            v-for="p in pageRange"
            :key="p"
            :class="p === page ? 'pager-active' : 'ghost'"
            @click="goPage(p)"
          >{{ p }}</button>
          <span v-if="pageRange[pageRange.length - 1] < totalPages - 1" class="pager-ellipsis">…</span>
          <button v-if="pageRange[pageRange.length - 1] < totalPages" class="ghost" @click="goPage(totalPages)">{{ totalPages }}</button>
          <button class="ghost" :disabled="page >= totalPages" @click="goPage(page + 1)">›</button>
          <span class="pager-info">{{ total }} 条</span>
        </div>
      </div>
    </div>

    <!-- 盈利曲线弹窗 -->
    <div v-if="showProfitChart" class="clear-mask" @click.self="showProfitChart = false">
      <div class="profit-chart-card">
        <div class="profit-chart-header">
          <h3>盈利曲线</h3>
          <button class="ghost" style="padding: 2px 8px; font-size: 12px" @click="showProfitChart = false">✕</button>
        </div>
        <div v-if="profitChartLoading" style="padding: 40px 0; text-align: center; color: var(--text-dim)">
          <span class="spin" />加载中…
        </div>
        <div v-else-if="!profitChartOption" class="empty" style="padding: 40px 0">
          暂无盈利数据，请先在日记中记录盈利点百分比
        </div>
        <EChart v-else :option="profitChartOption" height="420px" />
      </div>
    </div>

    <!-- 清空确认弹窗 -->
    <div v-if="confirmingClear" class="clear-mask" @click.self="confirmingClear = false">
      <div class="clear-card">
        <h3>确认清空所有日记？</h3>
        <p class="muted" style="font-size: 13px; margin: 8px 0 16px">此操作不可撤销，建议先导出备份。</p>
        <div class="flex gap8" style="justify-content: flex-end">
          <button class="ghost" @click="confirmingClear = false">取消</button>
          <button style="background: var(--up)" @click="clearAll">确认清空</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.diary-editor {
  max-width: 720px;
}
.editor-row {
  display: flex;
  gap: 12px;
  flex-wrap: wrap;
}
.editor-row .field {
  min-width: 140px;
  flex: 1;
}
.star-row {
  display: flex;
  gap: 6px;
  font-size: 24px;
  margin-top: 4px;
}
.star {
  color: var(--text-dim);
  cursor: pointer;
  transition: color 0.15s, transform 0.15s;
}
.star.active {
  color: var(--gold);
  text-shadow: 0 0 8px rgba(210, 153, 34, 0.5);
}
.star:hover {
  color: var(--gold);
  transform: scale(1.15);
}
.auto-fill-bar {
  display: flex;
  gap: 16px;
  flex-wrap: wrap;
  padding: 8px 12px;
  background: var(--bg);
  border-radius: 8px;
  font-size: 12px;
  color: var(--text-dim);
  margin-top: 8px;
}
.af-item b {
  color: var(--text);
  margin-left: 4px;
}
textarea {
  width: 100%;
  background: var(--bg);
  border: 1px solid var(--border);
  color: var(--text);
  border-radius: 8px;
  padding: 8px 10px;
  font-size: 13px;
  font-family: inherit;
  resize: vertical;
  outline: none;
  margin-top: 4px;
}
textarea:focus {
  border-color: var(--accent);
}
.diary-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.diary-card {
  cursor: pointer;
  transition: border-color 0.15s;
}
.diary-card:hover {
  border-color: var(--accent);
}
.dc-header {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 6px;
}
.dc-date {
  font-weight: 700;
  font-size: 15px;
}
.dc-rating {
  font-size: 15px;
  letter-spacing: 2px;
}
.star-on {
  color: var(--gold);
  text-shadow: 0 0 6px rgba(210, 153, 34, 0.4);
}
.star-off {
  color: var(--text-dim);
}
.dc-stats {
  display: flex;
  gap: 12px;
  font-size: 12px;
  color: var(--text-dim);
  margin-bottom: 6px;
}
.dc-section {
  font-size: 13px;
  margin-bottom: 4px;
  display: flex;
  gap: 6px;
}
.dc-label {
  color: var(--accent);
  font-weight: 600;
  white-space: nowrap;
  font-size: 12px;
  min-width: 28px;
}
.dc-text {
  color: var(--text);
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.dc-tags {
  display: flex;
  gap: 4px;
  flex-wrap: wrap;
  margin-top: 4px;
}
.dc-actions {
  display: flex;
  justify-content: flex-end;
  margin-top: 4px;
}
.dc-confirm {
  display: flex;
  align-items: center;
  gap: 6px;
  justify-content: flex-end;
  margin-top: 4px;
}
.clear-btn {
  color: var(--up) !important;
  border-color: var(--up) !important;
}
.dropdown-wrap {
  position: relative;
  display: inline-block;
}
.dropdown {
  position: absolute;
  top: 100%;
  left: 0;
  margin-top: 4px;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 8px;
  padding: 4px 0;
  min-width: 140px;
  z-index: 100;
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.3);
}
.dropdown button {
  display: block;
  width: 100%;
  text-align: left;
  padding: 6px 12px;
  font-size: 13px;
  color: var(--text);
  background: none;
  border: none;
  cursor: pointer;
}
.dropdown button:hover {
  background: var(--bg);
}
.clear-mask {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.55);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 1000;
}
.clear-card {
  width: min(360px, 92vw);
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 20px;
}
.clear-card h3 {
  margin: 0;
}
.pager {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 4px;
  margin-top: 16px;
}
.pager-active {
  background: var(--accent);
  color: #fff;
  border: none;
  border-radius: 6px;
  padding: 4px 10px;
  font-size: 13px;
  cursor: default;
}
.pager-ellipsis {
  color: var(--text-dim);
  font-size: 13px;
  padding: 0 4px;
}
.pager-info {
  color: var(--text-dim);
  font-size: 12px;
  margin-left: 8px;
}
.dc-profit {
  font-weight: 700;
  font-size: 14px;
  margin-left: 4px;
}
.dc-profit.up {
  color: var(--up);
}
.dc-profit.down {
  color: var(--down);
}
.profit-chart-card {
  width: min(800px, 94vw);
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 20px;
}
.profit-chart-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}
.profit-chart-header h3 {
  margin: 0;
}
</style>