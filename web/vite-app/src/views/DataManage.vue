<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { api, type AdminBackfill, type BackupJobState, type DataStatus, type FetchJobState } from '../api'
import TradeDatePicker from '../components/TradeDatePicker.vue'
import UserManage from '../components/UserManage.vue'
import { isSuperAdmin } from '../auth'

type DataTab = 'ops' | 'users'
const activeTab = ref<DataTab>('ops')

const status = ref<DataStatus | null>(null)
const start = ref('')
const end = ref('')
const busy = ref(false)
const msg = ref('')
// 备份是两段式：先在服务端打包（轮询进度），再在浏览器下载（XHR 进度）。
// 用一个 phase 表达「现在到底在干什么」，避免按钮在下载时还写着「备份中」。
type BackupPhase = 'idle' | 'packing' | 'downloading'
const backupPhase = ref<BackupPhase>('idle')
const backupMsg = ref('')
const backupProgress = ref(0)
const backupTaskId = ref<string | null>(null)
const backupResult = ref<{ raw: number; zip: number } | null>(null)
// SQLite 打包的是数据库文件快照；MySQL / PostgreSQL 打包的是逻辑导出
// （data.sql + schema.sql + manifest.json），界面据此给出不同的说明文案。
const backupKind = ref<'snapshot' | 'logical'>('snapshot')
const dlLoaded = ref(0)
const dlTotal = ref(0)
const dlSpeed = ref(0)  // bytes/s
const dlEta = ref(-1)   // 秒，-1 表示还没测出速度
let backupPollTimer: ReturnType<typeof setInterval> | null = null

const backupBusy = computed(() => backupPhase.value !== 'idle')

// ---- 清理北交所存量（手工触发，先 dry-run 预览行数再确认删除） ----
type BjPhase = 'idle' | 'previewing' | 'preview' | 'running'
const bjPhase = ref<BjPhase>('idle')
const bjMsg = ref('')
const bjPreview = ref<{ deleted: number; tables: Record<string, number> } | null>(null)
const bjResult = ref<{
  deleted: number
  tables: Record<string, number>
  rebuilt_call_auction_days: number
  rebuilt_kline_year: boolean
  cache_cleared: number
} | null>(null)
const bjTaskId = ref<string | null>(null)
let bjPollTimer: ReturnType<typeof setInterval> | null = null
const bjBusy = computed(() => bjPhase.value !== 'idle')

function stopBjPoll() {
  if (bjPollTimer) { clearInterval(bjPollTimer); bjPollTimer = null }
}

function bjTableText(tables: Record<string, number> | null | undefined): string {
  if (!tables) return ''
  return Object.entries(tables)
    .filter(([, n]) => n > 0)
    .sort((a, b) => b[1] - a[1])
    .map(([k, n]) => `${k} ${n} 行`)
    .join('、')
}

function pollBjTask(tid: string, dryRun: boolean) {
  stopBjPoll()
  bjPollTimer = setInterval(async () => {
    try {
      const s = await api.bjPurgePoll(tid)
      if (!s.finished) return
      stopBjPoll()
      bjTaskId.value = null
      if (s.status === 'failed' || s.error) {
        bjMsg.value = `清理失败：${s.error || '未知错误'}`
        bjPhase.value = 'idle'
        return
      }
      const tables = s.tables || {}
      if (dryRun) {
        const deleted = s.deleted || 0
        if (!deleted) {
          bjPreview.value = null
          bjMsg.value = '库里没有北交所存量数据，无需清理'
          bjPhase.value = 'idle'
        } else {
          bjPreview.value = { deleted, tables }
          bjMsg.value = ''
          bjPhase.value = 'preview'
        }
      } else {
        const deleted = s.deleted || 0
        bjResult.value = {
          deleted,
          tables,
          rebuilt_call_auction_days: s.rebuilt_call_auction_days || 0,
          rebuilt_kline_year: !!s.rebuilt_kline_year,
          cache_cleared: s.cache_cleared || 0,
        }
        bjPreview.value = null
        bjMsg.value = deleted ? `已清理北交所存量 ${deleted} 行` : '没有可清理的北交所数据'
        bjPhase.value = 'idle'
        loadStatus()
      }
    } catch (e: any) {
      stopBjPoll()
      bjTaskId.value = null
      bjPhase.value = 'idle'
      bjMsg.value = '查询清理进度失败：' + (e?.response?.data?.detail || e?.message || '请刷新页面确认')
    }
  }, 800)
}

async function bjStartPreview() {
  if (bjBusy.value || backupBusy.value) return
  bjMsg.value = ''
  bjPreview.value = null
  bjResult.value = null
  bjPhase.value = 'previewing'
  try {
    const r = await api.bjPurgeStart(true)
    bjTaskId.value = r.task_id
    pollBjTask(r.task_id, true)
  } catch (e: any) {
    bjPhase.value = 'idle'
    bjMsg.value = '统计失败：' + (e?.response?.data?.message || e?.message || '请重试')
  }
}

async function bjConfirmPurge() {
  if (bjPhase.value !== 'preview') return
  bjPhase.value = 'running'
  bjMsg.value = ''
  try {
    const r = await api.bjPurgeStart(false)
    bjTaskId.value = r.task_id
    pollBjTask(r.task_id, false)
  } catch (e: any) {
    bjPhase.value = 'preview'
    bjMsg.value = '清理失败：' + (e?.response?.data?.message || e?.message || '请重试')
  }
}

function bjCancelPreview() {
  if (bjPhase.value !== 'preview') return
  bjPreview.value = null
  bjPhase.value = 'idle'
  bjMsg.value = ''
}
const dlPercent = computed(() => {
  if (!dlTotal.value) return 0
  return Math.min(100, (dlLoaded.value / dlTotal.value) * 100)
})
const backupRatio = computed(() => {
  const r = backupResult.value
  if (!r?.raw || !r.zip) return ''
  return ((r.zip / r.raw) * 100).toFixed(1)
})

function fmtDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return '0 秒'
  if (sec < 60) return `${Math.round(sec)} 秒`
  const m = Math.floor(sec / 60)
  const s = Math.round(sec % 60)
  return s ? `${m} 分 ${s} 秒` : `${m} 分`
}

function stopBackupPoll() {
  if (backupPollTimer) { clearInterval(backupPollTimer); backupPollTimer = null }
}

async function downloadBackup(tid: string, stamp?: string, zipSize?: number) {
  backupPhase.value = 'downloading'
  backupMsg.value = ''
  dlLoaded.value = 0
  dlTotal.value = zipSize || 0
  dlSpeed.value = 0
  dlEta.value = -1
  let lastT = performance.now()
  let lastLoaded = 0
  try {
    const blob = await api.backupDownload(tid, (p) => {
      dlLoaded.value = p.loaded
      // FileResponse 会带 Content-Length，正常能拿到 total；若被代理改成
      // 分块传输（total=0），退回轮询里拿到的 zip 大小，进度和剩余时间仍可算。
      dlTotal.value = p.total || zipSize || 0
      const now = performance.now()
      const dt = (now - lastT) / 1000
      // 进度事件很密集，采样窗口太短速度会剧烈抖动，≥300ms 才重算一次
      if (dt >= 0.3) {
        const inst = (p.loaded - lastLoaded) / dt
        // EMA 平滑：瞬时速度受 TCP 窗口和网络抖动影响，直接用会让剩余时间乱跳
        dlSpeed.value = dlSpeed.value ? dlSpeed.value * 0.7 + inst * 0.3 : inst
        const remain = dlTotal.value - p.loaded
        dlEta.value = dlSpeed.value > 0 ? Math.max(0, remain / dlSpeed.value) : -1
        lastT = now
        lastLoaded = p.loaded
      }
    })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = `stock_backup_${stamp || new Date().toISOString().slice(0, 10).replace(/-/g, '')}.zip`
    document.body.appendChild(a)
    a.click()
    a.remove()
    URL.revokeObjectURL(url)
    dlEta.value = 0
    backupMsg.value = '备份已下载（服务端产物已清理）'
  } catch (e: any) {
    backupMsg.value = '下载失败：' + (e?.response?.data?.message || e?.message || '请重试（需重新备份，服务端产物已删除）')
  } finally {
    backupPhase.value = 'idle'
  }
}

async function cancelBackup() {
  const tid = backupTaskId.value
  if (!tid) return
  backupMsg.value = '正在取消…'
  try {
    await api.backupCancel(tid)
  } catch (e: any) {
    backupMsg.value = '取消失败：' + (e?.response?.data?.message || e?.message || '请重试')
  }
}

async function backupDatabase() {
  backupPhase.value = 'packing'
  backupMsg.value = ''
  backupProgress.value = 0
  backupResult.value = null
  backupKind.value = 'snapshot'
  stopBackupPoll()
  try {
    const r = await api.backupStart()
    const tid: string = r.task_id
    if (r.backup_type === 'logical') backupKind.value = 'logical'
    backupTaskId.value = tid
    // 轮询进度，完成后直接触发下载
    backupPollTimer = setInterval(async () => {
      try {
        const s = await api.backupPoll(tid)
        backupProgress.value = s.progress ?? 0
        if (s.backup_type === 'logical') backupKind.value = 'logical'
        if (!s.finished) return
        stopBackupPoll()
        backupTaskId.value = null
        if (s.cancelled) {
          backupMsg.value = '已取消备份，服务端临时文件已清理'
          backupPhase.value = 'idle'
          return
        }
        if (s.error) {
          backupMsg.value = `备份失败：${s.error}`
          backupPhase.value = 'idle'
          return
        }
        // 压缩前后体积在下载开始前就展示出来，下载过程中一直可见
        backupResult.value = { raw: s.raw_size ?? 0, zip: s.zip_size ?? 0 }
        await downloadBackup(tid, s.stamp, s.zip_size)
      } catch (e: any) {
        stopBackupPoll()
        backupTaskId.value = null
        backupMsg.value = '进度查询失败：' + (e?.response?.data?.detail || e?.message || '请刷新页面确认状态')
        backupPhase.value = 'idle'
      }
    }, 2000)
  } catch (e: any) {
    backupMsg.value = e?.response?.data?.message || e?.message || '备份启动失败'
    backupPhase.value = 'idle'
  }
}
const job = ref<FetchJobState | null>(null)
let pollTimer: ReturnType<typeof setInterval> | null = null

// ---- 日更补跑（手工兜底，替代「等次日」） ----
// 自动重试只覆盖门禁失败与秒级步骤失败；重活步骤失败当天不自动重跑，用这里补。
const dailyRun = ref(false)
const dailyMode = ref<string>('')
const dailyMsg = ref('')
let dailyPoll: ReturnType<typeof setInterval> | null = null

function stopDailyPoll() {
  if (dailyPoll) { clearInterval(dailyPoll); dailyPoll = null }
}

async function runDaily(lightOnly: boolean) {
  if (dailyRun.value) return
  dailyRun.value = true
  dailyMode.value = lightOnly ? 'light' : 'full'
  dailyMsg.value = lightOnly ? '正在补跑秒级步骤…' : '正在补跑日更（全流程，约 20 分钟以上）…'
  stopDailyPoll()
  try {
    const r = await api.backfillDailyRun(lightOnly)
    dailyPoll = setInterval(async () => {
      try {
        const st = await api.backfillDailyTask(r.task_id)
        if (st.status === 'running' || st.status === 'queued') return
        stopDailyPoll()
        dailyRun.value = false
        const res = st.result
        dailyMsg.value = st.error
          ? `补跑失败：${st.error}`
          : Array.isArray(res)
            ? (res.length ? `秒级补跑完成，但仍有失败步骤：${res.join('、')}` : '秒级补跑完成，全部成功')
            : `日更补跑完成：${res ?? '未知'}`
        loadStatus()
      } catch (e: any) {
        stopDailyPoll()
        dailyRun.value = false
        dailyMsg.value = '轮询失败：' + (e?.response?.data?.detail || e.message)
      }
    }, 3000)
  } catch (e: any) {
    dailyRun.value = false
    dailyMsg.value = '提交失败：' + (e?.response?.data?.detail || e.message)
  }
}

// ---- K线历史回补（按年、随开随关） ----
const bfYear = ref(new Date().getFullYear())
const bfAutoAll = ref(false)
const bfForce = ref(false)
const bfMsg = ref('')
const bfStatus = ref<AdminBackfill | null>(null)
let bfTimer: ReturnType<typeof setInterval> | null = null

function stopBfPoll() {
  if (bfTimer) { clearInterval(bfTimer); bfTimer = null }
}

function startBfPoll() {
  if (bfTimer) return
  bfTimer = setInterval(async () => {
    try {
      bfStatus.value = await api.backfillStatus()
      if (!bfStatus.value.on && !bfStatus.value.running.on) {
        stopBfPoll()
        bfMsg.value = '回补已结束（开关已自动关闭）'
      }
    } catch (e: any) {
      // 轮询断了要让用户知道进度已不可信，而不是进度条静静停住。
      stopBfPoll()
      bfMsg.value = '回补进度查询失败，已停止轮询：' + (e?.response?.data?.detail || e.message)
    }
  }, 5000)
}

async function loadBfStatus() {
  try {
    const prev = bfStatus.value?.coverage ?? null
    const r = await api.backfillStatus()
    // 便宜档不返回覆盖度，别把之前加载好的覆盖度冲掉
    bfStatus.value = { ...r, coverage: r.coverage ?? prev }
    if (bfStatus.value.on || bfStatus.value.running.on) startBfPoll()
  } catch (e: any) {
    // 静默失败会让用户以为「回补没开」而反复点开始，必须说出来。
    bfMsg.value = '读取回补状态失败：' + (e?.response?.data?.detail || e.message)
  }
}

const bfCovLoading = ref(false)

/** 覆盖度读的是物化汇总表，日更/回补后重算；这里显式展示统计时间，
 *  免得把昨天的数字当成刚算的。 */
async function loadCoverage() {
  bfCovLoading.value = true
  bfMsg.value = ''
  try {
    const r = await api.backfillStatus(true)
    bfStatus.value = { ...(bfStatus.value ?? r), coverage: r.coverage, refreshed_at: r.refreshed_at }
  } catch (e: any) {
    bfMsg.value = '加载覆盖度失败（该查询是全表聚合，库大时可能超过网关超时）：'
      + (e?.response?.data?.detail || e.message)
  } finally {
    bfCovLoading.value = false
  }
}

async function bfRebuildCoverage() {
  bfCovLoading.value = true
  bfMsg.value = ''
  try {
    const r = await api.backfillRebuildCoverage()
    bfMsg.value = r.message
    await loadCoverage()
  } catch (e: any) {
    bfMsg.value = '重算失败：' + (e?.response?.data?.detail || e.message)
  } finally {
    bfCovLoading.value = false
  }
}

async function bfStart() {
  bfMsg.value = ''
  try {
    const body = bfAutoAll.value
      ? { action: 'start' as const, auto: true, force: bfForce.value }
      : { action: 'start' as const, year_from: bfYear.value, year_to: bfYear.value, force: bfForce.value }
    const r = await api.backfillControl(body)
    bfMsg.value = r.message
    await loadBfStatus()
  } catch (e: any) {
    bfMsg.value = '启动失败：' + (e.message || '')
  }
}

async function bfStop() {
  bfMsg.value = ''
  try {
    const r = await api.backfillControl({ action: 'stop' })
    bfMsg.value = r.message
    if (!r.on) stopBfPoll()
    await loadBfStatus()
  } catch (e: any) {
    bfMsg.value = '停止失败：' + (e.message || '')
  }
}

async function bfBackfillYear(year: number) {
  bfMsg.value = ''
  try {
    const r = await api.backfillControl({ action: 'start', year_from: year, year_to: year, force: bfForce.value })
    bfMsg.value = r.message + `（{year} 年）`.replace('{year}', String(year))
    await loadBfStatus()
  } catch (e: any) {
    bfMsg.value = '启动失败：' + (e.message || '')
  }
}

async function bfDeleteYear(year: number) {
  bfMsg.value = ''
  if (!window.confirm(`确定删除 ${year} 年的全部日K数据吗？删除后可重新按年补全。`)) return
  try {
    const r = await api.backfillDeleteYear(year)
    bfMsg.value = r.message
    await loadBfStatus()
  } catch (e: any) {
    bfMsg.value = '删除失败：' + (e.message || '')
  }
}

const bfCoverPct = (c: { covered: number; total_codes: number }) =>
  c.total_codes ? Math.min(100, Math.round((c.covered / c.total_codes) * 100)) : 0

/** 年份下拉不再依赖覆盖度：覆盖度要按需加载，加载前也得能选年份。
 *  最早年份与后端 backfill.BF_YEAR_FROM 保持一致，改动时两处一起改。 */
const BF_YEAR_FROM = 2008
const bfYearList = computed(() => {
  const now = new Date().getFullYear()
  const out: number[] = []
  for (let y = now; y >= BF_YEAR_FROM; y--) out.push(y)
  return out
})
const bfYears = computed(() => bfYearList.value)

const bfSelected = computed(() =>
  bfStatus.value?.coverage?.find((c) => c.year === bfYear.value) ?? null
)

const bfCoverageLoaded = computed(() => !!bfStatus.value?.coverage)

const bfRangeText = computed(() => {
  const y = bfYears.value
  return y.length ? `${y[y.length - 1]}~${y[0]}` : ''
})

const bfPending = computed(() => bfStatus.value?.pending ?? [])

const bfDoneCount = computed(() => bfStatus.value?.coverage?.filter((c) => c.done).length ?? 0)

function defaultRange() {
  const today = new Date()
  const fmt = (d: Date) => {
    const y = d.getFullYear()
    const m = String(d.getMonth() + 1).padStart(2, '0')
    const dd = String(d.getDate()).padStart(2, '0')
    return `${y}${m}${dd}`
  }
  end.value = fmt(today)
  const s = new Date(today)
  s.setDate(s.getDate() - 30)
  start.value = fmt(s)
}

// ---- 资金趋势：导入历史补全 ----
const ffImporting = ref(false)
const ffImportMsg = ref('')

async function ffImportHistoryFile(file: File) {
  ffImporting.value = true
  ffImportMsg.value = ''
  try {
    let buf = await file.arrayBuffer()
    if (/\.gz$/i.test(file.name)) {
      const ds = new DecompressionStream('gzip')
      buf = await new Response(new Blob([buf]).stream().pipeThrough(ds)).arrayBuffer()
    }
    const j = JSON.parse(new TextDecoder().decode(buf))
    const rows = Array.isArray(j) ? j : j.rows
    if (!Array.isArray(rows) || !rows.length) throw new Error('文件内容不是板块资金数据（[{rows:[...]}]）')
    const r: any = await api.ffImport(rows)
    await loadStatus()
    ffImportMsg.value = `已导入 ${r.imported} 条历史快照` + (r.dropped ? `，忽略 ${r.dropped} 条无效行` : '')
  } catch (e: any) {
    ffImportMsg.value = '导入失败：' + (e?.response?.data?.detail || e?.message || e)
  } finally {
    ffImporting.value = false
  }
}

async function loadStatus() {
  status.value = await api.dataStatus()
}

onMounted(() => {
  defaultRange()
  loadStatus()
  loadBfStatus()
})

onUnmounted(() => {
  stopPoll()
  stopBfPoll()
  stopDailyPoll()
  stopBackupPoll()
  stopBjPoll()
})

function stopPoll() {
  if (pollTimer) { clearInterval(pollTimer); pollTimer = null }
}

async function fetchData() {
  busy.value = true
  msg.value = ''
  job.value = null
  try {
    const r = await api.fetchJobStart(start.value, end.value)
    if (!r.job_id || !r.requested) {
      msg.value = '该区间无需抓取（可能为空或已全部缓存）'
      busy.value = false
      return
    }
    const jid: string = r.job_id
    const initState = await api.fetchJobPoll(jid)
    job.value = initState
    pollTimer = setInterval(async () => {
      try {
        const s = await api.fetchJobPoll(jid)
        job.value = s
        if (s.finished) {
          stopPoll()
          msg.value = s.cancelled
            ? `已取消：完成 ${s.done}/${s.requested}，新增 ${s.fetched}，缓存 ${s.cached}，失败 ${s.failed_count}`
            : `抓取完成：新增 ${s.fetched} 天，命中缓存 ${s.cached} 天，失败 ${s.failed_count} 天`
          busy.value = false
          await loadStatus()
        }
      } catch {
        stopPoll()
        msg.value = '进度查询失败，请刷新状态确认'
        busy.value = false
      }
    }, 1200)
  } catch (e: any) {
    msg.value = '创建任务失败：' + (e?.response?.data?.detail || e.message)
    busy.value = false
  }
}

async function cancelFetch() {
  if (!job.value) return
  try {
    await api.fetchJobCancel(job.value.job_id)
  } catch (e: any) {
    // 取消失败如果不说，用户会以为已取消然后离开，抓取其实还在跑。
    msg.value = '取消失败，任务可能仍在运行：' + (e?.response?.data?.detail || e.message)
  }
}

const pct = (s: FetchJobState) => s.requested ? Math.round((s.done / s.requested) * 100) : 0

function diffDays(a: string, b: string) {
  const t = (d: string) => new Date(`${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6)}`).getTime()
  return Math.round((t(b) - t(a)) / 86400000)
}

/** 将有序交易日序列压缩为连续范围（跳过周末/节假日，间隔 ≤3 天然日视为连续）。 */
function ranges(ds: string[]): { text: string; title: string }[] {
  const sorted = [...ds].sort()
  const segs: string[][] = []
  let cur: string[] = []
  const fmt = (d: string) => `${d.slice(0, 4)}-${d.slice(4, 6)}-${d.slice(6, 8)}`
  for (const d of sorted) {
    if (cur.length && diffDays(cur[cur.length - 1], d) > 3) {
      segs.push(cur)
      cur = []
    }
    cur.push(d)
  }
  if (cur.length) segs.push(cur)
  return segs.map((seg) =>
    seg.length === 1
      ? { text: seg[0], title: fmt(seg[0]) }
      : { text: `${seg[0]} ~ ${seg[seg.length - 1]}（${seg.length}天）`, title: `${fmt(seg[0])} ~ ${fmt(seg[seg.length - 1])}` },
  )
}

function fmtBytes(n: number): string {
  if (!n) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  let v = n
  let i = 0
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024
    i += 1
  }
  return `${v >= 100 || i === 0 ? Math.round(v) : v.toFixed(1)} ${units[i]}`
}

const dbSizeText = computed(() => {
  const s = status.value?.db_size
  if (!s || s.bytes === null) return '—'
  return fmtBytes(s.bytes)
})
const dbSizeNote = computed(() => {
  const s = status.value?.db_size
  if (!s) return ''
  if (s.source === 'unavailable') return `服务端未返回${s.error ? `：${s.error}` : ''}`
  return s.dialect === 'sqlite' ? `精确 · ${s.file ?? 'stock.db'}` : '精确 · 服务端统计'
})
</script>

<template>
  <div>
    <h1 class="page-title">数据管理</h1>
    <div class="page-sub">抓取涨跌停池与个股日线到本地 SQLite，回测与复盘均基于本地缓存</div>

    <div class="dm-tabs">
      <button class="dm-tab" :class="{ active: activeTab === 'ops' }" @click="activeTab = 'ops'">数据运维</button>
      <button v-if="isSuperAdmin" class="dm-tab" :class="{ active: activeTab === 'users' }" @click="activeTab = 'users'">用户管理</button>
    </div>

    <div v-show="activeTab === 'ops'">
    <div class="panel mb16">
      <h3>抓取行情</h3>
      <div class="toolbar align-end" style="margin-bottom: 0">
        <label class="field">
          <span>开始日期</span>
          <TradeDatePicker v-model="start" :dates="[]" />
        </label>
        <label class="field">
          <span>结束日期</span>
          <TradeDatePicker v-model="end" :dates="[]" />
        </label>
        <button :disabled="busy" @click="fetchData">
          <span v-if="busy" class="spin" />{{ busy ? '抓取中…' : '抓取涨跌停池' }}
        </button>
        <button v-if="busy" class="ghost" @click="cancelFetch">取消</button>
        <button class="ghost" :disabled="busy" @click="loadStatus">刷新状态</button>
      </div>

      <div class="toolbar mt12" style="margin-bottom: 0">
        <span class="muted" style="font-size:12px">日更（每日 15:25 北京时间自动跑，失败当天自动重试）：</span>
        <button class="ghost" :disabled="dailyRun" @click="runDaily(true)">
          <span v-if="dailyRun && dailyMode === 'light'" class="spin" />
          {{ dailyRun && dailyMode === 'light' ? '补跑中…' : '仅补秒级步骤' }}
        </button>
        <button class="ghost" :disabled="dailyRun" @click="runDaily(false)">
          <span v-if="dailyRun && dailyMode === 'full'" class="spin" />
          {{ dailyRun && dailyMode === 'full' ? '全流程补跑中…' : '重跑日更全流程' }}
        </button>
      </div>
      <div v-if="dailyMsg" class="mt8 muted" style="font-size:12px">{{ dailyMsg }}</div>

      <div v-if="job" class="mt16 fetch-progress">
        <div class="progress">
          <div class="progress-bar" :style="{ width: pct(job) + '%' }" />
        </div>
        <div class="progress-row">
          <span>进度 <b>{{ job.done }}</b>/{{ job.requested }}（{{ pct(job) }}%）</span>
          <span class="up">新增 {{ job.fetched }}</span>
          <span class="muted">缓存 {{ job.cached }}</span>
          <span v-if="job.failed_count" class="gold">失败 {{ job.failed_count }}</span>
          <span v-if="job.current" class="muted">{{ job.current }}</span>
        </div>
      </div>

      <div v-if="msg" class="mt16" :class="msg.includes('失败') ? 'up' : 'accent'">{{ msg }}</div>
      <div v-if="job?.failed?.length" class="mt8 muted" style="font-size:12px; max-height:120px; overflow-y:auto">
        <div v-for="f in job.failed" :key="(f.date || f.code || '')" class="up">{{ f.date || f.code || '' }}：{{ f.error }}</div>
      </div>
    </div>

    <div class="panel mb16">
      <h3>K线历史回补（按年）</h3>
      <div class="muted mb12" style="font-size:12px">
        后台按年份逐只补齐日K线（每只只拉已有数据之后的增量段，重复补全无副作用）。选中年份只补该年；勾选「自动依次补全全部年份」会先检测 {{ bfRangeText || '全部' }} 区间内哪些年份还没补全，再把待补年份按正序依次补完，已补全的年份自动跳过。
      </div>
      <div class="toolbar align-end" style="margin-bottom: 0">
        <label class="field">
          <span>年份</span>
          <select v-model="bfYear" style="min-width: 110px">
            <option v-for="y in bfYears" :key="y" :value="y">{{ y }} 年</option>
          </select>
        </label>
        <label class="pill" style="cursor: pointer" title="先检测哪些年份没补全，再按年份正序依次补全；已补全的年份自动跳过">
          <input v-model="bfAutoAll" type="checkbox" /> 自动依次补全全部年份
        </label>
        <label class="pill" style="cursor: pointer" title="已完成的年份也会重拉一遍">
          <input v-model="bfForce" type="checkbox" /> 强制重拉
        </label>
        <button :disabled="bfStatus?.on" @click="bfStart">开始补全</button>
        <button class="ghost" :disabled="!bfStatus?.on && !bfStatus?.running?.on" @click="bfStop">停止</button>
        <button class="ghost" :disabled="bfCovLoading" @click="loadCoverage">
          <span v-if="bfCovLoading" class="spin" />{{ bfCovLoading ? '统计中…' : (bfCoverageLoaded ? '刷新覆盖度' : '加载覆盖度') }}
        </button>
      </div>
      <div v-if="bfStatus" class="mt12" style="font-size: 12px">
        <span class="muted">区间 {{ bfRangeText }}：</span>
        <span v-if="bfCoverageLoaded" class="accent">已补全 {{ bfDoneCount }} 年</span>
        <span class="gold">待补 {{ bfPending.length }} 年</span>
        <span v-if="bfPending.length" class="muted">（{{ bfPending.join('、') }}）</span>
        <span v-else class="muted">（全部年份均已补全）</span>
        <span v-if="!bfCoverageLoaded" class="muted">（覆盖度未统计，点「加载覆盖度」按需计算）</span>
      </div>
      <div v-if="bfMsg" class="mt12 accent">{{ bfMsg }}</div>
      <div v-if="bfCoverageLoaded && bfStatus?.refreshed_at" class="mt8 muted" style="font-size:11px">
        统计于 {{ bfStatus.refreshed_at }}（日更收尾与每次回补后自动重算）
        <button class="ghost" style="margin-left:8px; font-size:11px" :disabled="bfCovLoading" @click="bfRebuildCoverage">重算</button>
      </div>

      <!-- 运行进度 -->
      <div v-if="bfStatus?.running?.on" class="mt16 fetch-progress">
        <div class="progress">
          <div class="progress-bar" :style="{ width: (bfStatus?.running.total ? bfStatus.running.done / bfStatus.running.total * 100 : 0) + '%' }" />
        </div>
        <div class="progress-row">
          <span>正在补 <b>{{ bfStatus?.running.year }}</b> 年：{{ bfStatus?.running.done }}/{{ bfStatus?.running.total }}</span>
          <span v-if="bfStatus?.running.code" class="muted">{{ bfStatus.running.code }}</span>
          <span v-if="bfStatus.force" class="gold">强制模式</span>
        </div>
      </div>

      <!-- 选中年份详情 -->
      <div v-if="bfStatus && bfSelected" class="mt16" style="padding: 10px 12px; border: 1px dashed var(--border, #444)">
        <div class="toolbar" style="margin-bottom: 0; align-items: center">
          <b style="font-size: 15px">{{ bfSelected.year }} 年</b>
          <span class="muted">交易日 {{ bfSelected.trading_days ?? '-' }}</span>
          <span>有数据 {{ bfSelected.present }}/{{ bfSelected.total_codes }}</span>
          <span>满覆盖 {{ bfSelected.covered }}</span>
          <span :class="bfCoverPct(bfSelected) >= 100 ? 'accent' : 'gold'">覆盖度 {{ bfCoverPct(bfSelected) }}%</span>
          <span v-if="bfSelected.done" class="pill" style="background: var(--down, #26a69a); color: #fff">已补全</span>
          <span v-else-if="bfStatus?.running.on && bfStatus?.running.year === bfSelected.year" class="pill gold">补全中</span>
          <span v-else class="muted" style="font-size: 11px">未补全</span>
          <span style="flex: 1" />
          <button :disabled="bfStatus?.on" @click="bfBackfillYear(bfSelected.year)">补全本年</button>
          <button class="ghost" style="color: var(--up, #f05654)" title="删除该年全部日K数据，可之后重建" :disabled="bfStatus?.on" @click="bfDeleteYear(bfSelected.year)">删除</button>
        </div>
        <div class="coverage-bar" style="margin-top: 8px">
          <div class="coverage-fill" :style="{ width: bfCoverPct(bfSelected) + '%' }" :class="{ full: bfSelected.done }" />
        </div>
      </div>
      <div v-else-if="!bfStatus" class="mt16 empty">加载中…</div>
      <div v-else-if="!bfCoverageLoaded" class="mt16 empty">
        覆盖度读的是物化汇总表（约 6 万行，毫秒级），日更与回补后自动重算。点上方「加载覆盖度」查看。
      </div>
    </div>

    <div class="panel mb16">
      <h3>资金趋势：导入历史补全</h3>
      <div class="muted mb12" style="font-size:12px">将历史板块资金数据 JSON/gz 文件导入本地库，用于资金趋势页的长期历史回溯（数据在「资金趋势」页面展示）。</div>
      <div class="toolbar" style="margin-bottom: 0">
        <label class="ghost" style="cursor: pointer" :class="{ disabled: ffImporting }">
          <span v-if="ffImporting" class="spin" />{{ ffImporting ? '导入中…' : '导入历史补全' }}
          <input type="file" accept=".json,.gz,application/json,application/gzip" hidden @change="ffImportHistoryFile(($event.target as HTMLInputElement).files![0])" />
        </label>
      </div>
      <div v-if="ffImportMsg" class="mt16" :class="ffImportMsg.includes('失败') ? 'up' : 'accent'">{{ ffImportMsg }}</div>
    </div>

    <div class="panel mb16">
      <div class="dm-panel-head">
        <h3>本地状态</h3>
        <div style="display: flex; gap: 8px; align-items: center">
          <button v-if="isSuperAdmin" class="ghost" :disabled="backupBusy || bjBusy" @click="backupDatabase">
            {{ backupPhase === 'packing' ? '备份中…' : backupPhase === 'downloading' ? '下载中…' : '数据备份' }}
          </button>
          <button
            v-if="isSuperAdmin"
            class="ghost"
            style="color: var(--up, #f05654)"
            title="统计并物理删除库内北交所（4/8/92，含 .BJ）存量数据，删除前会先预览行数"
            :disabled="bjBusy || backupBusy"
            @click="bjStartPreview"
          >
            <span v-if="bjPhase === 'previewing' || bjPhase === 'running'" class="spin" />
            {{ bjPhase === 'previewing' ? '统计中…' : bjPhase === 'running' ? '清理中…' : '清理北交所' }}
          </button>
        </div>
      </div>

      <!-- 打包阶段：服务端打包（SQLite 快照 / MySQL·PostgreSQL 逻辑导出）+ 压缩，进度来自轮询 -->
      <div v-if="backupPhase === 'packing'" class="mt12">
        <div class="progress" style="height:6px; border-radius:3px; background:var(--muted-bg,#eee); overflow:hidden">
          <div class="progress-bar" :style="{ width: backupProgress + '%', background: 'var(--accent,#4a90d9)' }" />
        </div>
        <div class="muted" style="font-size:12px; margin-top:4px; display:flex; align-items:center; gap:8px">
          <span>{{ backupProgress > 0 ? `备份中 ${backupProgress}%` : '正在启动…' }}</span>
          <button v-if="backupTaskId" class="ghost" style="font-size:12px; padding:1px 8px" @click="cancelBackup">取消</button>
        </div>
      </div>

      <!-- 下载阶段：进度来自浏览器 XHR 事件，速度/剩余时间均为实测估算 -->
      <div v-else-if="backupPhase === 'downloading'" class="mt12">
        <div class="progress" style="height:6px; border-radius:3px; background:var(--muted-bg,#eee); overflow:hidden">
          <div class="progress-bar" :style="{ width: dlPercent + '%', background: 'var(--accent,#4a90d9)' }" />
        </div>
        <div class="muted" style="font-size:12px; margin-top:4px">
          下载中 {{ dlPercent.toFixed(0) }}%
          <span v-if="dlTotal"> · {{ fmtBytes(dlLoaded) }} / {{ fmtBytes(dlTotal) }}</span>
          <span v-if="dlSpeed > 0"> · {{ fmtBytes(dlSpeed) }}/s</span>
          <span v-if="dlEta >= 0"> · 剩余约 {{ fmtDuration(dlEta) }}</span>
        </div>
      </div>

      <!-- 压缩前后体积对比（下载开始前就已可知，下载过程中一直可见） -->
      <div v-if="backupResult" class="mt12" style="font-size:12px">
        <span class="muted">备份体积：</span>
        <span>原始 {{ fmtBytes(backupResult.raw) }}</span>
        <span class="muted"> → 压缩后</span>
        <span class="accent"> {{ fmtBytes(backupResult.zip) }}</span>
        <span v-if="backupRatio" class="muted">（压缩至 {{ backupRatio }}%）</span>
        <div v-if="backupKind === 'logical'" class="muted" style="margin-top:2px">
          逻辑备份包：data.sql（数据）+ schema.sql（建表）+ manifest.json（清单），可恢复到空库
        </div>
      </div>

      <div v-if="backupMsg" :class="backupMsg.includes('失败') ? 'up' : 'accent'" style="font-size:12px; margin-bottom:8px">{{ backupMsg }}</div>

      <!-- 清理北交所：先 dry-run 统计 → 列出各表行数并二次确认 → 删除 + 重算派生汇总 -->
      <div v-if="bjPhase === 'previewing'" class="mt12 muted" style="font-size:12px">
        正在统计库内北交所存量（4/8/92 代码，含 .BJ），不会修改数据…
      </div>
      <div v-else-if="bjPhase === 'running'" class="mt12 muted" style="font-size:12px">
        正在删除北交所存量并重算竞价/日线派生汇总，期间会短暂锁库，请稍候…
      </div>
      <div
        v-else-if="bjPhase === 'preview' && bjPreview"
        class="mt12"
        style="font-size:12px; padding: 10px 12px; border: 1px solid var(--border, #e5e7eb); border-radius: 6px; background: var(--muted-bg, #fafafa)"
      >
        <div><b>将删除北交所存量 {{ bjPreview.deleted }} 行</b>（4/8/92 开头，含 .BJ）：</div>
        <div class="muted" style="margin-top: 4px; line-height: 1.6; word-break: break-all">{{ bjTableText(bjPreview.tables) }}</div>
        <div class="muted" style="margin-top: 6px">
          删除范围覆盖日线、复权因子、涨停池、竞价、热榜、跟踪池、自选、组合持仓/交易、国家队等表；
          自选与跟踪的历史记录会一并删除且不可恢复。建议先点「数据备份」，并避开 15:25 日更时段。
        </div>
        <div style="display: flex; gap: 8px; margin-top: 8px">
          <button style="color: var(--up, #f05654)" @click="bjConfirmPurge">确认清理</button>
          <button class="ghost" @click="bjCancelPreview">取消</button>
        </div>
      </div>
      <div v-if="bjPhase === 'idle' && bjResult" class="mt12" style="font-size:12px">
        <div class="accent">
          清理完成：共删除 {{ bjResult.deleted }} 行
          <span v-if="bjResult.rebuilt_call_auction_days">，重算 {{ bjResult.rebuilt_call_auction_days }} 天竞价日汇总</span>
          <span v-if="bjResult.rebuilt_kline_year">，重算日线按年统计</span>
          <span v-if="bjResult.cache_cleared">，清理缓存 {{ bjResult.cache_cleared }} 个 key</span>
        </div>
        <div v-if="bjResult.deleted" class="muted" style="margin-top: 2px; line-height: 1.6; word-break: break-all">{{ bjTableText(bjResult.tables) }}</div>
      </div>
      <div v-if="bjMsg" :class="bjMsg.includes('失败') ? 'up' : 'accent'" style="font-size:12px; margin-bottom:8px">{{ bjMsg }}</div>
      <div v-if="!status" class="empty">加载中…</div>
      <template v-else>
        <div class="metric-row">
          <div class="metric">
            <div class="label">已抓交易日</div>
            <div class="value accent">{{ status.pool_dates.length }}</div>
          </div>
          <div class="metric">
            <div class="label">日线日期数</div>
            <div class="value">{{ status.kline_count }}</div>
          </div>
          <div class="metric">
            <div class="label">已入库股票数</div>
            <div class="value">{{ status.kline_codes }}</div>
          </div>
          <div class="metric">
            <div class="label">数据库占用</div>
            <div class="value">{{ dbSizeText }}</div>
            <div class="muted" style="font-size: 11px; margin-top: 4px">{{ dbSizeNote }}</div>
          </div>
        </div>
        <div class="mt12 muted" style="font-size:12px">
          涨跌停池日期：
          <span v-for="seg in ranges(status.pool_dates)" :key="seg.title" class="pill accent" :title="seg.text.length > 1 ? seg.title : undefined">{{ seg.text }}</span>
          <span v-if="!status.pool_dates.length">暂无数据，请先抓取</span>
        </div>
        <div class="mt8 muted" style="font-size:12px">
          最近日线日期：
          <span v-for="seg in ranges(status.kline_dates)" :key="seg.title" class="pill" :title="seg.text.length > 1 ? seg.title : undefined">{{ seg.text }}</span>
        </div>
      </template>
    </div>
    </div>

    <div v-if="activeTab === 'users'">
      <UserManage v-if="isSuperAdmin" />
    </div>
  </div>
</template>

<style scoped>
.dm-panel-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  margin-bottom: 8px;
}
.dm-panel-head h3 {
  margin: 0;
}

.dm-tabs {
  display: flex;
  gap: 4px;
  border-bottom: 1px solid var(--border, #30363d);
  margin-bottom: 16px;
}
.dm-tab {
  border: none;
  background: transparent;
  color: var(--text-dim, #8b949e);
  padding: 8px 16px;
  font-size: 14px;
  cursor: pointer;
  border-bottom: 2px solid transparent;
  margin-bottom: -1px;
  border-radius: 0;
}
.dm-tab:hover {
  color: var(--text, #e6edf3);
}
.dm-tab.active {
  color: var(--accent, #58a6ff);
  border-bottom-color: var(--accent, #58a6ff);
  font-weight: 600;
}

.fetch-progress {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.progress {
  height: 6px;
  border-radius: 3px;
  background: var(--bg);
  overflow: hidden;
}

.progress-bar {
  height: 100%;
  border-radius: 3px;
  background: var(--accent);
  transition: width 0.3s ease;
}

.progress-row {
  display: flex;
  gap: 12px;
  flex-wrap: wrap;
  align-items: center;
  font-size: 12px;
  color: var(--text-dim);
}

.progress-row b {
  color: var(--text);
}

.coverage-bar {
  display: inline-block;
  width: 100px;
  height: 8px;
  border-radius: 4px;
  background: var(--border, #30363d);
  vertical-align: middle;
  margin-right: 6px;
  overflow: hidden;
}
.coverage-fill {
  height: 100%;
  background: var(--up, #ef5350);
}
.coverage-fill.full {
  background: var(--down, #26a69a);
}

.mt8 {
  margin-top: 8px;
}
</style>