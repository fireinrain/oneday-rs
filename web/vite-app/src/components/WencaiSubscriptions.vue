<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import {
  api,
  type WencaiQueryType,
  type WencaiSubscription,
  type WencaiSubscriptionDetail,
  type WencaiSubscriptionPick,
  type WencaiSubscriptionRun,
  type WencaiRunDetail,
} from '../api'
import { useWatchlistToggle } from '../composables/useWatchlistToggle'
import KlineModal from './KlineModal.vue'
import { openEmKline } from '../klineSwitch'
import { findWencaiRangeIssues, wencaiRangeIssueMessage } from '../utils/wencaiQuestion'

const MAX_PICKS = 100

const props = defineProps<{
  focusId?: number | null
  focusWarning?: string
}>()

const emit = defineEmits<{
  (e: 'count', n: number): void
  (e: 'run-question', question: string, queryType: WencaiQueryType): void
  (e: 'focus-consumed'): void
}>()

const items = ref<WencaiSubscription[]>([])
const listLoading = ref(false)
const listErr = ref('')
const selectedId = ref<number | null>(null)

const detail = ref<WencaiSubscriptionDetail | null>(null)
const detailLoading = ref(false)
const detailErr = ref('')

const activeRunId = ref<number | null>(null)
const runDetail = ref<WencaiRunDetail | null>(null)
const runLoading = ref(false)
const runErr = ref('')

const modal = ref<{ code: string; name: string } | null>(null)
const wl = useWatchlistToggle()

const notice = ref<{ text: string; kind: 'info' | 'warn' | 'err' } | null>(null)

// 新建表单
const createForm = ref({ question: '', name: '' })
const creating = ref(false)
const createErr = ref('')
const createdWarn = ref('')
const createTooLarge = computed(() => /超过策略订阅上限|结果过大|不适合作为策略订阅/.test(createErr.value))

// 详情操作
const running = ref(false)
const toggling = ref(false)
const deleting = ref(false)
const editingName = ref(false)
const renaming = ref(false)
const nameDraft = ref('')
const nameInput = ref<HTMLInputElement | null>(null)

let loaded = false
let detailSeq = 0
let runSeq = 0

const selectedSub = computed<WencaiSubscription | null>(() => {
  if (detail.value && detail.value.subscription.id === selectedId.value) return detail.value.subscription
  return items.value.find((s) => s.id === selectedId.value) || null
})
const runs = computed<WencaiSubscriptionRun[]>(() => detail.value?.runs || [])
const picks = computed<WencaiSubscriptionPick[]>(() => runDetail.value?.picks || [])
const activeRun = computed<WencaiSubscriptionRun | null>(() => {
  if (activeRunId.value != null) {
    const fromDetail = runs.value.find((r) => r.id === activeRunId.value)
    if (fromDetail) return fromDetail
    if (runDetail.value?.run.id === activeRunId.value) return runDetail.value.run
  }
  return runDetail.value?.run || null
})

function errMsg(e: any): string {
  return e?.message || '操作失败，请稍后重试'
}

function fmtDate(d?: string | null): string {
  if (!d) return '—'
  if (/^\d{8}$/.test(d)) return `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}`
  return d.length >= 10 ? d.slice(0, 10) : d
}

function fmtPct(v?: number | null): string {
  if (v == null || Number.isNaN(v)) return '—'
  const sign = v > 0 ? '+' : ''
  return `${sign}${v.toFixed(2)}%`
}

function retClass(v?: number | null): string {
  if (v == null) return 'flat'
  return v > 0 ? 'up' : v < 0 ? 'down' : 'flat'
}

function fmtPrice(v?: number | null): string {
  if (v == null || Number.isNaN(v)) return '—'
  return v.toFixed(2)
}

function statusLabel(s?: string): string {
  switch (s) {
    case 'success': return '成功'
    case 'empty': return '空结果'
    case 'too_large': return '结果过大'
    case 'failed': return '失败'
    default: return s ? s : '待运行'
  }
}

function statusClass(s?: string): string {
  switch (s) {
    case 'success': return 'ok'
    case 'empty': return 'empty'
    case 'too_large': return 'warn'
    case 'failed': return 'err'
    default: return 'empty'
  }
}

function selectRun(r: WencaiSubscriptionRun) {
  if (!selectedId.value) return
  void loadRun(selectedId.value, r.id)
}

function pickLatestRun(list: WencaiSubscriptionRun[]): WencaiSubscriptionRun | null {
  if (!list.length) return null
  const withPicks = list.find((r) => r.picked_count > 0)
  return withPicks || list[0]
}

async function loadRun(sid: number, rid: number) {
  const mySeq = ++runSeq
  runLoading.value = true
  runErr.value = ''
  try {
    const res = await api.wencaiSubscriptionRun(sid, rid)
    if (mySeq !== runSeq) return
    runDetail.value = res
    activeRunId.value = rid
    // 同步详情中该 run 的最新汇总（错误消息/统计）
    if (detail.value && detail.value.subscription.id === sid) {
      const idx = detail.value.runs.findIndex((r) => r.id === rid)
      if (idx >= 0) detail.value.runs[idx] = res.run
    }
  } catch (e: any) {
    if (mySeq !== runSeq) return
    runErr.value = errMsg(e)
    runDetail.value = null
    activeRunId.value = rid
  } finally {
    if (mySeq === runSeq) runLoading.value = false
  }
}

async function loadDetail(id: number, preferRunId?: number) {
  const mySeq = ++detailSeq
  detailLoading.value = true
  detailErr.value = ''
  runErr.value = ''
  if (!preferRunId) {
    runDetail.value = null
    activeRunId.value = null
  }
  try {
    const d = await api.wencaiSubscriptionDetail(id)
    if (mySeq !== detailSeq || selectedId.value !== id) return
    detail.value = d
    // 同步列表中的订阅视图（最近运行状态可能已变）
    const idx = items.value.findIndex((s) => s.id === id)
    if (idx >= 0) items.value[idx] = d.subscription
    const target = (preferRunId && d.runs.find((r) => r.id === preferRunId)) || pickLatestRun(d.runs)
    if (target) {
      await loadRun(id, target.id)
    } else {
      runDetail.value = null
      activeRunId.value = null
    }
  } catch (e: any) {
    if (mySeq !== detailSeq) return
    detailErr.value = errMsg(e)
  } finally {
    if (mySeq === detailSeq) detailLoading.value = false
  }
}

async function loadList(opts: { preferId?: number; silent?: boolean } = {}) {
  if (!opts.silent || !items.value.length) listLoading.value = true
  listErr.value = ''
  try {
    const list = await api.wencaiSubscriptions()
    items.value = list
    emit('count', list.length)
    const wanted = opts.preferId ?? props.focusId ?? selectedId.value ?? null
    const target = wanted != null ? list.find((s) => s.id === wanted) : null
    if (target) {
      selectedId.value = target.id
      await loadDetail(target.id)
    } else if (list.length) {
      selectedId.value = list[0].id
      await loadDetail(list[0].id)
    } else {
      selectedId.value = null
      detail.value = null
      runDetail.value = null
      activeRunId.value = null
    }
  } catch (e: any) {
    listErr.value = errMsg(e)
  } finally {
    listLoading.value = false
  }
}

function selectSub(id: number) {
  if (selectedId.value === id && detail.value?.subscription.id === id) return
  selectedId.value = id
  detailErr.value = ''
  notice.value = null
  editingName.value = false
  void loadDetail(id)
}

watch(
  () => props.focusId,
  async (id) => {
    if (id) {
      notice.value = props.focusWarning
        ? { text: props.focusWarning, kind: 'warn' }
        : null
      await loadList({ preferId: id })
      loaded = true
      emit('focus-consumed')
    } else if (!loaded) {
      loaded = true
      await loadList()
    }
  },
  { immediate: true },
)

onUnmounted(() => {
  detailSeq++
  runSeq++
})

async function create() {
  if (creating.value) return
  const q = createForm.value.question.trim()
  if (!q) {
    createErr.value = '请输入一个固定问句，例如「今日涨停，非ST，封单额大于1亿」'
    return
  }
  const issues = findWencaiRangeIssues(q)
  if (issues.length) {
    createErr.value = `问句格式有问题：${wencaiRangeIssueMessage(issues[0])}`
    return
  }
  creating.value = true
  createErr.value = ''
  createdWarn.value = ''
  try {
    const res = await api.wencaiCreateSubscription({
      question: q,
      query_type: 'stock',
      name: createForm.value.name.trim() || undefined,
    })
    createForm.value = { question: '', name: '' }
    createdWarn.value = res.warning || ''
    notice.value = { text: `已创建策略订阅「${res.item.name}」，每个交易日 15:40 后自动运行。`, kind: 'info' }
    await loadList({ preferId: res.item.id, silent: true })
    emit('count', items.value.length)
  } catch (e: any) {
    createErr.value = errMsg(e)
  } finally {
    creating.value = false
  }
}

async function runNow() {
  const sub = selectedSub.value
  if (!sub || running.value) return
  running.value = true
  notice.value = { text: '正在查询问财并写入选股结果，请稍候…', kind: 'info' }
  try {
    const { run } = await api.wencaiRunSubscription(sub.id)
    if (run.status === 'too_large') {
      notice.value = { text: run.message || '结果集过大，不适合作为策略订阅', kind: 'warn' }
    } else if (run.status === 'empty') {
      notice.value = { text: run.message || '运行完成：当日没有符合条件的股票', kind: 'info' }
    } else {
      notice.value = { text: `运行完成：入选 ${run.picked_count} 只股票，已保存并计算至今表现。`, kind: 'info' }
    }
    await loadDetail(sub.id, run.id)
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
    // 失败也会记录运行状态，刷新详情把失败记录展示出来
    await loadDetail(sub.id)
  } finally {
    running.value = false
  }
}

async function toggleEnabled() {
  const sub = selectedSub.value
  if (!sub || toggling.value) return
  toggling.value = true
  notice.value = null
  try {
    const res = await api.wencaiUpdateSubscription(sub.id, { enabled: !sub.enabled })
    if (detail.value) detail.value.subscription = res.item
    const idx = items.value.findIndex((s) => s.id === sub.id)
    if (idx >= 0) items.value[idx] = res.item
    notice.value = {
      text: res.item.enabled ? '已启用订阅：后续交易日收盘后会自动运行。' : '已暂停订阅：暂停期间不会自动运行，历史记录保留。',
      kind: 'info',
    }
    if (res.warning) notice.value = { text: res.warning, kind: 'warn' }
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
  } finally {
    toggling.value = false
  }
}

function startRename() {
  const sub = selectedSub.value
  if (!sub) return
  nameDraft.value = sub.name || ''
  editingName.value = true
  void nextTick(() => nameInput.value?.focus())
}

async function saveRename() {
  const sub = selectedSub.value
  if (!sub || renaming.value) return
  const name = nameDraft.value.trim()
  if (!name) {
    notice.value = { text: '订阅名称不能为空', kind: 'err' }
    return
  }
  if (name === sub.name) {
    editingName.value = false
    return
  }
  renaming.value = true
  notice.value = null
  try {
    const res = await api.wencaiUpdateSubscription(sub.id, { name })
    if (detail.value) detail.value.subscription = res.item
    const idx = items.value.findIndex((s) => s.id === sub.id)
    if (idx >= 0) items.value[idx] = res.item
    editingName.value = false
    notice.value = { text: '已重命名订阅。', kind: 'info' }
    if (res.warning) notice.value = { text: res.warning, kind: 'warn' }
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
  } finally {
    renaming.value = false
  }
}

async function deleteSub() {
  const sub = selectedSub.value
  if (!sub || deleting.value) return
  if (!window.confirm(`删除策略订阅「${sub.name || sub.question}」？其历史运行记录与入选明细也会一起删除。`)) return
  deleting.value = true
  notice.value = null
  try {
    await api.wencaiDeleteSubscription(sub.id)
    const removedId = sub.id
    items.value = items.value.filter((s) => s.id !== removedId)
    emit('count', items.value.length)
    detail.value = null
    runDetail.value = null
    activeRunId.value = null
    selectedId.value = items.value.length ? items.value[0].id : null
    if (selectedId.value != null) await loadDetail(selectedId.value)
    notice.value = { text: '已删除订阅。', kind: 'info' }
  } catch (e: any) {
    notice.value = { text: errMsg(e), kind: 'err' }
  } finally {
    deleting.value = false
  }
}

function openQuestion() {
  const sub = selectedSub.value
  if (!sub) return
  const t: WencaiQueryType = sub.query_type === 'zhishu' || sub.query_type === 'fund' ? sub.query_type : 'stock'
  emit('run-question', sub.question, t)
}

// 点击股票代码：打开自绘日K
function openKline(p: WencaiSubscriptionPick) {
  modal.value = { code: p.code, name: p.name }
}

// 点击股票名称：打开东方财富 iframe 日K
function openEastmoneyKline(p: WencaiSubscriptionPick) {
  openEmKline({ code: p.code, name: p.name, kind: 'stock' })
}
</script>

<template>
  <div class="ws">
    <div class="ws-layout">
      <!-- 左栏：新建 + 订阅列表 -->
      <aside class="ws-side">
        <div class="panel ws-create">
          <div class="ws-side-head">
            <div class="ws-side-title">策略订阅 <span class="muted ws-count">{{ items.length }}</span></div>
            <button class="ghost sm" :disabled="listLoading" title="刷新订阅列表" @click="loadList()">↻</button>
          </div>
          <div class="ws-explain">
            <span>每个交易日 <b>15:40 ~ 23:55</b> 自动运行固定问句，把选出的股票写入数据库；次日可回看「入选至今表现」。</span>
            <span class="ws-explain-warn">单次结果超过 {{ MAX_PICKS }} 只视为结果集过大，不适合作为策略订阅，会明确提示且不落库。</span>
          </div>
          <div class="ws-form">
            <input
              v-model="createForm.question"
              class="ws-input"
              type="text"
              maxlength="200"
              autocomplete="off"
              placeholder="固定问句（仅 A 股），如：今日涨停，非ST，封单额大于1亿"
              :disabled="creating"
              @keydown.enter.prevent="create"
            />
            <div class="ws-form-row">
              <input
                v-model="createForm.name"
                class="ws-input"
                type="text"
                maxlength="60"
                autocomplete="off"
                placeholder="订阅名称（可选）"
                :disabled="creating"
                @keydown.enter.prevent="create"
              />
              <button type="button" class="ws-primary" :disabled="creating" @click="create">
                <span v-if="creating" class="spin" />
                {{ creating ? '校验中…' : '创建订阅' }}
              </button>
            </div>
            <div v-if="createErr" class="ws-alert err" role="alert">
              <div>{{ createErr }}</div>
              <div v-if="createTooLarge" class="ws-alert-sub">
                建议补充「非ST」「成交额大于X亿」「涨跌幅大于X%」「市盈率小于X」等条件收窄结果集，控制在 {{ MAX_PICKS }} 只以内：
                <button type="button" class="ws-link" @click="createErr = ''; createForm.question = ''">清空后重新输入</button>
              </div>
            </div>
            <div v-if="createdWarn" class="ws-alert warn">{{ createdWarn }}</div>
          </div>
        </div>

        <div v-if="listErr" class="panel ws-empty" role="alert">
          <div class="ws-alert err">{{ listErr }}</div>
          <button class="ghost sm" @click="loadList()">重试</button>
        </div>
        <div v-else-if="listLoading && !items.length" class="panel ws-empty">
          <span class="spin" /> 正在加载策略订阅…
        </div>
        <div v-else-if="!items.length" class="panel ws-empty">
          <div class="ws-empty-title">还没有策略订阅</div>
          <div class="ws-empty-sub">在上方输入固定问句创建订阅；或到「问财选股」结果里点「＋ 设为策略订阅」，每个交易日收盘后会自动选股并记录。</div>
        </div>
        <div v-else class="ws-list">
          <button
            v-for="s in items"
            :key="s.id"
            type="button"
            class="panel ws-card"
            :class="{ on: s.id === selectedId, off: !s.enabled }"
            @click="selectSub(s.id)"
          >
            <div class="ws-card-top">
              <span class="ws-card-name">{{ s.name || s.question }}</span>
              <span class="ws-state" :class="s.enabled ? 'on' : 'off'">{{ s.enabled ? '启用中' : '已暂停' }}</span>
            </div>
            <div class="ws-card-q muted" :title="s.question">{{ s.question }}</div>
            <div class="ws-card-meta">
              <template v-if="s.last_run_date">
                <span class="ws-badge" :class="statusClass(s.last_status)">
                  {{ fmtDate(s.last_run_date) }} · {{ statusLabel(s.last_status) }}
                  <template v-if="s.last_status === 'success'"> · {{ s.last_row_count }} 只</template>
                </span>
              </template>
              <span v-else class="muted ws-pending">尚未运行</span>
              <span v-if="s.last_status === 'too_large'" class="ws-inline-warn" :title="s.last_message || ''">结果集过大</span>
            </div>
          </button>
        </div>
      </aside>

      <!-- 右栏：订阅详情 + 回测 -->
      <section class="ws-main">
        <div v-if="!selectedSub" class="panel ws-empty ws-main-empty">
          <div class="ws-empty-title">选择一个策略订阅</div>
          <div class="ws-empty-sub">右侧会展示每次运行的入选股票、入选价与「至今表现」回测；也可以点「立即运行」手动测试。</div>
        </div>

        <div v-else class="ws-main-panel">
          <div class="panel ws-head">
            <div class="ws-head-top">
              <div class="ws-head-title">
                <template v-if="!editingName">
                  <h3 class="ws-name" :title="selectedSub.name">{{ selectedSub.name || selectedSub.question }}</h3>
                  <button class="ghost sm" title="重命名订阅" @click="startRename">✎ 改名</button>
                </template>
                <template v-else>
                  <input
                    ref="nameInput"
                    v-model="nameDraft"
                    class="ws-input ws-name-input"
                    type="text"
                    maxlength="60"
                    :disabled="renaming"
                    @keydown.enter.prevent="saveRename"
                    @keydown.esc.prevent="editingName = false"
                  />
                  <button class="ghost sm" :disabled="renaming" @click="saveRename">保存</button>
                  <button class="ghost sm" :disabled="renaming" @click="editingName = false">取消</button>
                </template>
              </div>
              <div class="ws-head-actions">
                <button class="ghost sm ws-primary-ghost" :disabled="running" title="忽略收盘窗口，立即查询并写入今日（非交易日归入最近交易日）结果" @click="runNow">
                  <span v-if="running" class="spin" />
                  {{ running ? '运行中…' : '▶ 立即运行' }}
                </button>
                <button class="ghost sm" :disabled="toggling" @click="toggleEnabled">
                  {{ selectedSub.enabled ? '⏸ 暂停' : '▶ 启用' }}
                </button>
                <button class="ghost sm" @click="openQuestion">去查询</button>
                <button class="ghost sm ws-danger" :disabled="deleting" @click="deleteSub">
                  {{ deleting ? '删除中…' : '删除' }}
                </button>
              </div>
            </div>
            <button class="ws-question" :title="`${selectedSub.question}（点击去问财选股查询）`" @click="openQuestion">「{{ selectedSub.question }}」</button>
            <div class="ws-head-meta muted">
              <span>{{ selectedSub.enabled ? '每个交易日 15:40 ~ 23:55 自动运行' : '已暂停：暂停期间不自动运行，历史记录保留' }}</span>
              <span v-if="selectedSub.updated_at"> · 更新于 {{ selectedSub.updated_at }}</span>
            </div>
          </div>

          <div v-if="notice" class="panel ws-alert-panel" :class="notice.kind" role="status">
            <span>{{ notice.text }}</span>
            <button class="ws-x" title="关闭" @click="notice = null">×</button>
          </div>
          <div v-if="detailErr" class="panel ws-alert-panel err" role="alert">
            <span>{{ detailErr }}</span>
            <button class="ghost sm" @click="selectedSub && loadDetail(selectedSub.id)">重试</button>
          </div>

          <template v-if="detail && detail.subscription.id === selectedSub.id">
            <!-- 回测总览 -->
            <div class="ws-stats">
              <div class="panel ws-stat">
                <div class="ws-stat-k">运行次数</div>
                <div class="ws-stat-v">{{ detail.stats.runs }}</div>
                <div class="ws-stat-sub">最近 60 次</div>
              </div>
              <div class="panel ws-stat">
                <div class="ws-stat-k">累计入选</div>
                <div class="ws-stat-v">{{ detail.stats.pick_count }}<small>只</small></div>
                <div class="ws-stat-sub">已有行情 {{ detail.stats.priced_count }} 只</div>
              </div>
              <div class="panel ws-stat">
                <div class="ws-stat-k">平均至今表现</div>
                <div class="ws-stat-v" :class="retClass(detail.stats.avg_return)">{{ fmtPct(detail.stats.avg_return) }}</div>
                <div class="ws-stat-sub">等权 · 入选价 → 最新收盘</div>
              </div>
              <div class="panel ws-stat">
                <div class="ws-stat-k">胜率</div>
                <div class="ws-stat-v">{{ detail.stats.win_rate == null ? '—' : `${detail.stats.win_rate.toFixed(1)}%` }}</div>
                <div class="ws-stat-sub">至今上涨占比</div>
              </div>
              <div class="panel ws-stat ws-stat-wide">
                <div class="ws-stat-k">最佳 / 最差</div>
                <div class="ws-stat-v ws-stat-pair">
                  <span class="up">{{ fmtPct(detail.stats.best_return) }}</span>
                  <span class="muted">/</span>
                  <span class="down">{{ fmtPct(detail.stats.worst_return) }}</span>
                </div>
                <div class="ws-stat-sub">单只至今表现</div>
              </div>
            </div>

            <!-- 运行记录 -->
            <div class="panel ws-runs">
              <div class="ws-sec-head">
                <span class="ws-sec-title">运行记录与回测</span>
                <span class="muted ws-sec-sub">点击某次运行，查看当期入选明细与至今表现</span>
              </div>
              <div v-if="!runs.length" class="ws-empty-inline">
                尚未运行：每个交易日 15:40 后自动运行；也可以点右上角「▶ 立即运行」手动测试。
              </div>
              <div v-else class="ws-table-wrap">
                <table class="ws-table ws-runs-table">
                  <thead>
                    <tr>
                      <th>选出日期</th>
                      <th>状态</th>
                      <th class="num">入选</th>
                      <th class="num">平均至今</th>
                      <th class="num">胜率</th>
                      <th class="num">最佳 / 最差</th>
                      <th></th>
                    </tr>
                  </thead>
                  <tbody>
                    <tr
                      v-for="r in runs"
                      :key="r.id"
                      :class="{ on: r.id === activeRunId }"
                      @click="selectRun(r)"
                    >
                      <td class="ws-td-date">{{ fmtDate(r.trade_date) }}</td>
                      <td>
                        <span class="ws-badge" :class="statusClass(r.status)" :title="r.message || ''">
                          {{ statusLabel(r.status) }}<template v-if="r.attempts > 1"> · 第{{ r.attempts }}次</template>
                        </span>
                      </td>
                      <td class="num">{{ r.picked_count }}</td>
                      <td class="num" :class="retClass(r.stats.avg_return)">{{ fmtPct(r.stats.avg_return) }}</td>
                      <td class="num">{{ r.stats.win_rate == null ? '—' : `${r.stats.win_rate.toFixed(1)}%` }}</td>
                      <td class="num ws-best-worst">
                        <span class="up">{{ fmtPct(r.stats.best_return) }}</span>
                        <span class="muted"> / </span>
                        <span class="down">{{ fmtPct(r.stats.worst_return) }}</span>
                      </td>
                      <td class="num">
                        <button class="ghost sm" @click.stop="selectRun(r)">查看</button>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
              <div v-if="activeRun && activeRun.message" class="ws-run-msg" :class="statusClass(activeRun.status)">
                {{ activeRun.message }}
              </div>
            </div>

            <!-- 入选明细 -->
            <div class="panel ws-picks">
              <div class="ws-sec-head">
                <span class="ws-sec-title">
                  {{ activeRun ? `${fmtDate(activeRun.trade_date)} 入选明细` : '入选明细' }}
                </span>
                <span v-if="activeRun && activeRun.stats.latest_date" class="muted ws-sec-sub">
                  行情截至 {{ fmtDate(activeRun.stats.latest_date) }} · 至今表现 = 最新收盘 vs 入选价
                </span>
              </div>
              <div v-if="runLoading" class="ws-empty-inline"><span class="spin" /> 正在加载入选明细…</div>
              <div v-else-if="runErr" class="ws-alert err" role="alert">
                <span>{{ runErr }}</span>
                <button class="ghost sm" @click="activeRun && selectedSub && loadRun(selectedSub.id, activeRun.id)">重试</button>
              </div>
              <div v-else-if="!activeRun" class="ws-empty-inline">请选择上方的一次运行查看明细。</div>
              <div v-else-if="!picks.length" class="ws-empty-inline">
                {{ activeRun.status === 'too_large'
                  ? '结果集过大，不适合作为策略订阅，本次没有保存股票列表。请收紧问句条件后重新创建订阅。'
                  : activeRun.status === 'failed'
                    ? '本次运行失败，可稍后重试或调整问句。'
                    : activeRun.status === 'empty'
                      ? '本次运行没有选出符合条件的股票。'
                      : '本次运行没有入选明细。' }}
              </div>
              <template v-else>
                <div class="ws-table-wrap">
                  <table class="ws-table ws-picks-table">
                    <thead>
                      <tr>
                        <th class="ws-idx">序号</th>
                        <th>股票</th>
                        <th class="num">入选价</th>
                        <th class="num">入选日涨跌</th>
                        <th class="num">最新价</th>
                        <th class="num">至今表现</th>
                        <th class="ws-td-opt">自选</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr v-for="(p, idx) in picks" :key="p.code">
                        <td class="ws-idx">{{ idx + 1 }}</td>
                        <td class="ws-stock-cell">
                          <a class="ws-stock-link" title="查看东方财富日K" @click="openEastmoneyKline(p)">{{ p.name || p.code }}</a>
                          <a class="ws-code ws-code-link" title="查看自绘日K" @click="openKline(p)">{{ p.code }}</a>
                        </td>
                        <td class="num">{{ fmtPrice(p.pick_price) }}</td>
                        <td class="num" :class="retClass(p.change_pct)">{{ fmtPct(p.change_pct) }}</td>
                        <td class="num">
                          {{ fmtPrice(p.latest_price) }}
                          <div v-if="p.latest_date" class="ws-small muted">{{ fmtDate(p.latest_date) }}</div>
                        </td>
                        <td class="num ws-ret-cell" :class="retClass(p.return_pct)">
                          {{ fmtPct(p.return_pct) }}
                          <div v-if="p.return_pct == null" class="ws-small muted">暂无行情</div>
                        </td>
                        <td class="ws-td-opt">
                          <button
                            type="button"
                            class="ghost ws-wl-btn"
                            :class="{ on: wl.isAdded(p.code) }"
                            :disabled="wl.isPending(p.code)"
                            :title="wl.isAdded(p.code) ? '再点一次移出自选' : '加入自选观察'"
                            @click.stop="wl.toggle(p.code, p.name)"
                          >{{ wl.labelFor(p.code) }}</button>
                        </td>
                      </tr>
                    </tbody>
                  </table>
                </div>
                <div v-if="wl.note" class="ws-alert" :class="wl.noteIsError ? 'err' : 'info'">{{ wl.note }}</div>
              </template>
            </div>
          </template>

          <div v-else-if="detailLoading" class="panel ws-empty">
            <span class="spin" /> 正在加载订阅详情…
          </div>
        </div>
      </section>
    </div>

    <KlineModal v-if="modal" :code="modal.code" :name="modal.name" @close="modal = null" />
  </div>
</template>

<style scoped>
.ws { display: flex; flex-direction: column; }
.ws-layout { display: grid; grid-template-columns: 360px minmax(0, 1fr); gap: 14px; align-items: start; }
.ws-side { display: flex; flex-direction: column; gap: 12px; min-width: 0; }
.ws-main { min-width: 0; }
.ws-main-panel { display: flex; flex-direction: column; gap: 12px; }

/* 新建表单 */
.ws-create { padding: 14px 15px; }
.ws-side-head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
.ws-side-title { font-size: 15px; font-weight: 700; }
.ws-count { font-size: 12px; font-weight: 500; margin-left: 4px; }
.ws-explain { font-size: 11.5px; color: var(--text-dim); line-height: 1.65; display: flex; flex-direction: column; gap: 3px; margin-bottom: 10px; }
.ws-explain b { color: var(--text); font-weight: 600; }
.ws-explain-warn { color: #d9a13a; }
.ws-form { display: flex; flex-direction: column; gap: 8px; }
.ws-form-row { display: flex; gap: 8px; }
.ws-form-row .ws-input { flex: 1; min-width: 0; }
.ws-input {
  width: 100%; box-sizing: border-box; padding: 8px 10px; border-radius: 8px;
  border: 1px solid var(--border); background: var(--bg); color: var(--text);
  font-size: 13px; outline: none; transition: border-color 0.15s;
}
.ws-input:focus { border-color: var(--accent); }
.ws-input::placeholder { color: var(--text-dim); }
.ws-primary {
  flex: none; padding: 8px 14px; border-radius: 8px; border: 1px solid transparent;
  background: var(--accent); color: #fff; font-size: 13px; font-weight: 600; cursor: pointer;
  display: inline-flex; align-items: center; gap: 6px; white-space: nowrap;
}
.ws-primary:hover { filter: brightness(1.08); }
.ws-primary:disabled { opacity: 0.6; cursor: not-allowed; }
.ws-alert { padding: 8px 10px; border-radius: 8px; font-size: 12.5px; line-height: 1.6; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; border: 1px solid var(--border); }
.ws-alert.err { color: var(--down); border-color: color-mix(in srgb, var(--down) 45%, var(--border)); background: color-mix(in srgb, var(--down) 8%, var(--panel)); display: block; }
.ws-alert.warn { color: #e5b45a; border-color: color-mix(in srgb, #d99a1f 45%, var(--border)); background: color-mix(in srgb, #d99a1f 9%, var(--panel)); display: block; }
.ws-alert.info { color: var(--text); }
.ws-alert-sub { margin-top: 4px; font-size: 12px; color: var(--text-dim); line-height: 1.65; }
.ws-link { background: transparent; border: none; padding: 0; color: var(--accent); cursor: pointer; font-size: 12px; text-decoration: underline; }

/* 列表 */
.ws-empty { padding: 30px 16px; text-align: center; color: var(--text-dim); font-size: 13px; display: flex; flex-direction: column; align-items: center; gap: 8px; }
.ws-empty-title { font-size: 14.5px; font-weight: 600; color: var(--text); }
.ws-empty-sub { line-height: 1.7; max-width: 420px; font-size: 12.5px; }
.ws-main-empty { min-height: 220px; justify-content: center; }
.ws-list { display: flex; flex-direction: column; gap: 8px; }
.ws-card {
  display: block; width: 100%; text-align: left; padding: 11px 12px; cursor: pointer;
  color: var(--text); background: var(--panel); border: 1px solid var(--border);
  border-radius: 10px; transition: border-color 0.15s, background 0.15s;
}
.ws-card:hover { border-color: color-mix(in srgb, var(--accent) 45%, var(--border)); }
.ws-card.on { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, var(--panel)); }
.ws-card.off { opacity: 0.78; }
.ws-card-top { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
.ws-card-name { font-size: 13.5px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
.ws-state { flex: none; font-size: 11px; padding: 1px 7px; border-radius: 999px; border: 1px solid var(--border); }
.ws-state.on { color: #2fbf71; border-color: color-mix(in srgb, #2fbf71 45%, var(--border)); background: color-mix(in srgb, #2fbf71 10%, transparent); }
.ws-state.off { color: var(--text-dim); }
.ws-card-q { margin-top: 4px; font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ws-card-meta { margin-top: 7px; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 11px; }
.ws-pending { font-size: 11px; }
.ws-inline-warn { color: #e5b45a; font-size: 11px; }

/* 状态徽标 */
.ws-badge { display: inline-block; padding: 1px 7px; border-radius: 999px; font-size: 11px; border: 1px solid var(--border); white-space: nowrap; }
.ws-badge.ok { color: #2fbf71; border-color: color-mix(in srgb, #2fbf71 45%, var(--border)); background: color-mix(in srgb, #2fbf71 10%, transparent); }
.ws-badge.empty { color: var(--text-dim); }
.ws-badge.warn { color: #e5b45a; border-color: color-mix(in srgb, #d99a1f 45%, var(--border)); background: color-mix(in srgb, #d99a1f 10%, transparent); }
.ws-badge.err { color: var(--down); border-color: color-mix(in srgb, var(--down) 45%, var(--border)); background: color-mix(in srgb, var(--down) 8%, transparent); }

/* 详情头 */
.ws-head { padding: 14px 16px; }
.ws-head-top { display: flex; align-items: flex-start; justify-content: space-between; gap: 10px; flex-wrap: wrap; }
.ws-head-title { display: flex; align-items: center; gap: 8px; min-width: 0; flex-wrap: wrap; }
.ws-name { margin: 0; font-size: 16.5px; font-weight: 700; line-height: 1.4; overflow-wrap: anywhere; }
.ws-name-input { width: 220px; padding: 5px 8px; font-size: 14px; }
.ws-head-title .sm, .ws-head-actions .sm { font-size: 12px; padding: 5px 10px; white-space: nowrap; }
.ws-head-actions { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
.ws-primary-ghost { border-color: color-mix(in srgb, var(--accent) 55%, var(--border)) !important; color: var(--accent) !important; }
.ws-danger:hover { border-color: var(--down) !important; color: var(--down) !important; }
.ws-question {
  display: block; margin-top: 6px; padding: 0; background: transparent; border: none; cursor: pointer;
  text-align: left; color: var(--text); font-size: 14px; font-weight: 600; line-height: 1.6; overflow-wrap: anywhere;
}
.ws-question:hover { color: var(--accent); }
.ws-head-meta { margin-top: 4px; font-size: 11.5px; }
.ws-alert-panel { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 13px; font-size: 12.5px; line-height: 1.6; }
.ws-alert-panel.info { border-color: color-mix(in srgb, var(--accent) 40%, var(--border)); background: color-mix(in srgb, var(--accent) 8%, var(--panel)); }
.ws-alert-panel.warn { border-color: color-mix(in srgb, #d99a1f 45%, var(--border)); background: color-mix(in srgb, #d99a1f 9%, var(--panel)); color: #e5b45a; }
.ws-alert-panel.err { border-color: color-mix(in srgb, var(--down) 45%, var(--border)); background: color-mix(in srgb, var(--down) 8%, var(--panel)); color: var(--down); }
.ws-x { background: transparent; border: none; color: inherit; font-size: 16px; cursor: pointer; padding: 0 4px; opacity: 0.75; }
.ws-x:hover { opacity: 1; }

/* 统计卡 */
.ws-stats { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 10px; }
.ws-stat { padding: 11px 13px; min-width: 0; }
.ws-stat-k { font-size: 11.5px; color: var(--text-dim); }
.ws-stat-v { margin-top: 5px; font-size: 20px; font-weight: 700; line-height: 1.25; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
.ws-stat-v small { font-size: 11px; font-weight: 500; color: var(--text-dim); margin-left: 2px; }
.ws-stat-sub { margin-top: 4px; font-size: 10.5px; color: var(--text-dim); line-height: 1.45; }
.ws-stat-pair { font-size: 16px; display: flex; align-items: baseline; gap: 4px; flex-wrap: wrap; }

/* 区块 */
.ws-runs, .ws-picks { padding: 14px 16px; }
.ws-sec-head { display: flex; align-items: baseline; justify-content: space-between; gap: 10px; flex-wrap: wrap; margin-bottom: 10px; }
.ws-sec-title { font-size: 14px; font-weight: 700; }
.ws-sec-sub { font-size: 11.5px; }
.ws-empty-inline { padding: 20px 8px; text-align: center; color: var(--text-dim); font-size: 12.5px; line-height: 1.7; }
.ws-run-msg { margin-top: 10px; padding: 8px 11px; border-radius: 8px; font-size: 12.5px; line-height: 1.6; border: 1px solid var(--border); color: var(--text-dim); }
.ws-run-msg.warn { color: #e5b45a; border-color: color-mix(in srgb, #d99a1f 45%, var(--border)); background: color-mix(in srgb, #d99a1f 8%, var(--panel)); }
.ws-run-msg.err { color: var(--down); border-color: color-mix(in srgb, var(--down) 45%, var(--border)); background: color-mix(in srgb, var(--down) 7%, var(--panel)); }
.ws-table-wrap { overflow-x: auto; border: 1px solid var(--border); border-radius: 10px; max-height: 340px; overflow-y: auto; }
.ws-table { width: 100%; border-collapse: collapse; font-size: 12.5px; }
.ws-table th {
  position: sticky; top: 0; z-index: 1; text-align: left; padding: 8px 10px; font-size: 11.5px; font-weight: 500;
  color: var(--text-dim); background: color-mix(in srgb, var(--panel) 92%, var(--bg)); border-bottom: 1px solid var(--border); white-space: nowrap;
}
.ws-table td { padding: 8px 10px; border-bottom: 1px solid color-mix(in srgb, var(--border) 55%, transparent); vertical-align: middle; }
.ws-table tbody tr:last-child td { border-bottom: none; }
.ws-table th.num, .ws-table td.num { text-align: right; font-variant-numeric: tabular-nums; }
.ws-runs-table tbody tr { cursor: pointer; transition: background 0.12s; }
.ws-runs-table tbody tr:hover { background: color-mix(in srgb, var(--accent) 6%, transparent); }
.ws-runs-table tbody tr.on { background: color-mix(in srgb, var(--accent) 11%, transparent); }
.ws-td-date { white-space: nowrap; font-weight: 600; }
.ws-best-worst { white-space: nowrap; font-size: 12px; }
.ws-runs-table .sm, .ws-picks-table .sm { font-size: 11.5px; padding: 3px 8px; }
.ws-stock-cell { white-space: nowrap; }
.ws-stock-link { color: var(--text); font-weight: 600; cursor: pointer; text-decoration: none; }
.ws-stock-link:hover { color: var(--accent); }
.ws-table th.ws-idx, .ws-table td.ws-idx {
  width: 46px; min-width: 46px; text-align: right; color: var(--text-dim); font-variant-numeric: tabular-nums;
}
.ws-code { display: block; margin-top: 1px; font-size: 11px; color: var(--text-dim); font-variant-numeric: tabular-nums; }
.ws-code-link { cursor: pointer; text-decoration: none; }
.ws-code-link:hover { color: var(--accent); text-decoration: underline; }
.ws-small { font-size: 10.5px; line-height: 1.4; margin-top: 1px; }
.ws-ret-cell { font-weight: 700; font-size: 13.5px; }
.ws-td-opt { text-align: center; white-space: nowrap; }
.ws-wl-btn { font-size: 11px; padding: 2px 8px; border-radius: 6px; }
.ws-wl-btn.on { color: var(--accent) !important; border-color: var(--accent) !important; }
.ws-wl-btn:disabled { opacity: 0.55; cursor: not-allowed; }

.flat { color: var(--text); }
.up { color: var(--up); }
.down { color: var(--down); }

@media (max-width: 1100px) {
  .ws-layout { grid-template-columns: 1fr; }
  .ws-stats { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  .ws-stat-wide { grid-column: span 2; }
}
@media (max-width: 640px) {
  .ws-stats { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .ws-stat-wide { grid-column: span 2; }
  .ws-form-row { flex-direction: column; }
  .ws-head-actions { width: 100%; }
}
</style>