<script setup lang="ts">
// 全站预警中心（纯前端）：规则与触发记录都在本机浏览器，页面上每 5s 判一次。
//
// 这里只做「展示与操作」——判定、去重、存储全部在 `src/alerts/localAlerts.ts`。
// 组件同时挂在 App.vue 上，所以任何页面都能收到未读红点、提示音与桌面通知。
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { isAdmin } from '../auth'
import {
  ackAll as ackAllLocal,
  clearEvents,
  cnNow,
  dismissToast,
  enabledRuleCount,
  events,
  fmtDate,
  initVoices,
  langLabel,
  lastScanAt,
  loadVoices,
  marketStatus,
  notifyPermission,
  previewAlert,
  previewFundTrend,
  previewIndexTrend,
  requestNotifyPermission,
  ruleCodeCount,
  ruleLabel,
  rules,
  saveSettings,
  scan,
  scanNote,
  scanning,
  settings,
  speechSupported,
  toasts,
  unreadCount,
  voiceLangs,
  voices,
} from '../alerts/localAlerts'

const open = ref(false)
const notice = ref('')
const testNote = ref('')

const notifyPerm = ref<string>(typeof Notification === 'undefined' ? 'unsupported' : notifyPermission())

const shownEvents = computed(() =>
  settings.value.showRead ? events.value : events.value.filter((e) => !e.ack),
)
const hasUnread = computed(() => unreadCount.value > 0)
const totalRules = computed(() => rules.value.length)
const inWindow = computed(() => marketStatus.value === 'open')
// 午休也是「不判定」，但说成「非交易时段」会让人以为是收盘，单独区分一下
const marketLabel = computed(() =>
  marketStatus.value === 'open' ? '交易时段判定中' : marketStatus.value === 'lunch' ? '午间休市' : '非交易时段',
)

function fmtTime(s: string): string {
  if (!s) return ''
  const today = fmtDate(cnNow())
  // fired_at 存的是北京时间字符串；当天只显示时分秒，跨天带月日
  return s.slice(0, 10).replace(/-/g, '') === today ? s.slice(11) : s.slice(5, 16)
}

function fmtLastScan(ts: number | null): string {
  if (!ts) return '尚未判定'
  // 模块里存的是「已平移到北京时间的时间戳」，这里直接读本地 getter 就是北京时间
  const d = new Date(ts)
  const p = (n: number) => String(n).padStart(2, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
}

function toggleSetting(k: 'sound' | 'notify' | 'toast' | 'showRead' | 'voice'): void {
  saveSettings({ [k]: !settings.value[k] })
  if (k === 'notify' && settings.value.notify) void requestNotify()
  // 打开语音时顺手念一句，省得用户还要再点一次「测试预警」
  if (k === 'voice' && settings.value.voice) runTest()
}

/** 曲线趋势报警的两路开关（资金走势 / 指数分时）。默认开，但只在明显下坡时响一次 */
function toggleTrend(k: 'fundTrendAlert' | 'indexTrendAlert'): void {
  saveSettings({ [k]: !settings.value[k] })
  if (settings.value[k]) trendTest(k)
}

/** 趋势试听：显式点击不受开关限制，文案与真实播报一致 */
function trendTest(k: 'fundTrendAlert' | 'indexTrendAlert'): void {
  const r = k === 'fundTrendAlert' ? previewFundTrend() : previewIndexTrend()
  if (!r.speech) {
    testNote.value = `已播提示音；${r.reason}`
    return
  }
  const who = r.voice ? `音色 ${r.voice}` : '浏览器默认音色'
  const offs: string[] = []
  if (!settings.value.sound) offs.push('提示音')
  if (!settings.value.voice) offs.push('语音')
  const tail = offs.length ? `　（${offs.join(' / ')}开关关着，真实报警不会播）` : ''
  testNote.value = `已试听：${r.sample.name} · ${r.sample.message}（${who}）${tail}`
}

/** 「自动」时列出中文音色，让用户仍能挑具体声音；选定语言后只列该语言 */
const voicesOfLang = computed(() => {
  const lang = settings.value.voiceLang
  if (lang) return voices.value.filter((v) => v.lang === lang)
  return voices.value.filter((v) => v.lang.toLowerCase().startsWith('zh'))
})

function onVoiceLang(e: Event): void {
  const lang = (e.target as HTMLSelectElement).value
  // 换语言时同时把音色落到该语言第一个：只改语言不改 URI 会让两者互相矛盾
  const first = voices.value.find((v) => v.lang === lang)
  saveSettings({ voiceLang: lang, voiceURI: first ? first.uri : '' })
  // 旧试听结论对新音色不成立，清掉免得看着像「切了没生效」
  testNote.value = ''
}

function onVoice(e: Event): void {
  const uri = (e.target as HTMLSelectElement).value
  const v = voices.value.find((x) => x.uri === uri)
  saveSettings(v ? { voiceURI: uri, voiceLang: v.lang } : { voiceURI: uri })
  testNote.value = ''
}

/**
 * 试听：优先用最近一条真实触发记录（名字与条件都是真的），
 * 其次第一条规则，都没有就用内置样例（贵州茅台）。
 */
function runTest(): void {
  const ev = events.value[0]
  const rule = rules.value.find((r) => r.enabled) || rules.value[0]
  const sample = ev
    ? { name: ev.name, message: ev.message }
    : rule
      ? { name: rule.name || rule.code, message: ruleLabel(rule) }
      : undefined
  const r = previewAlert(sample)
  if (!r.speech) {
    testNote.value = `已播提示音；${r.reason}`
    return
  }
  const who = r.voice ? `音色 ${r.voice}` : '浏览器默认音色'
  // 试听不受开关限制，所以这里必须说清「真实预警会不会播」，否则会有落差
  const offs: string[] = []
  if (!settings.value.sound) offs.push('提示音')
  if (!settings.value.voice) offs.push('语音')
  const tail = offs.length ? `　（${offs.join(' / ')}开关关着，真实预警不会播）` : ''
  testNote.value = `已试听：${r.sample.name} · ${r.sample.message}（${who}）${tail}`
}

async function requestNotify(): Promise<void> {
  const ok = await requestNotifyPermission()
  notifyPerm.value = notifyPermission()
  if (!ok) saveSettings({ notify: false })
}

function openPanel(): void {
  open.value = !open.value
  if (open.value) {
    // 音色列表在 Chrome 里是异步就绪的，打开面板时再补读一次
    initVoices()
    loadVoices()
  }
  if (open.value && hasUnread.value) {
    // 打开面板 = 已读（同花顺的「查看即已读」）。记录本身不删。
    ackAllLocal()
  }
}

function clearAll(): void {
  if (!window.confirm('清空全部预警记录？规则不受影响，此操作不可撤销。')) return
  clearEvents()
  notice.value = '已清空触发记录'
}

async function manualScan(): Promise<void> {
  notice.value = ''
  const r = await scan(true)
  notice.value = r.skipped
    ? `未判定：${scanNote.value}`
    : `已检查 ${r.checked} 只（${r.rules} 条启用条件），触发 ${r.fired} 条`
}

let closeOnEsc: ((e: KeyboardEvent) => void) | null = null
onMounted(() => {
  if (typeof Notification !== 'undefined') notifyPerm.value = notifyPermission()
  closeOnEsc = (e: KeyboardEvent) => {
    if (e.key === 'Escape') open.value = false
  }
  window.addEventListener('keydown', closeOnEsc)
})
onBeforeUnmount(() => {
  if (closeOnEsc) window.removeEventListener('keydown', closeOnEsc)
})
</script>

<template>
  <div v-if="isAdmin" class="ac-root">
    <!-- 浮动铃铛：桌面与手机同一套，不依赖侧边栏/抽屉菜单 -->
    <button
      class="ac-bell"
      :class="{ unread: hasUnread }"
      :title="hasUnread ? `${unreadCount} 条未读预警` : '预警中心'"
      aria-label="预警中心"
      @click="openPanel"
    >
      <span class="ac-bell-icon">🔔</span>
      <span v-if="hasUnread" class="ac-badge">{{ unreadCount > 99 ? '99+' : unreadCount }}</span>
    </button>

    <div v-if="open" class="ac-mask" @click.self="open = false">
      <div class="ac-panel">
        <div class="ac-head">
          <div>
            <div class="ac-title">预警中心</div>
            <div class="ac-sub">
              <span class="ac-dot" :class="inWindow ? 'on' : ''"></span>
              <span>
                本机浏览器盯盘 · {{ marketLabel }} ·
                条件 {{ enabledRuleCount }}/{{ totalRules }} · {{ ruleCodeCount }} 只
              </span>
            </div>
          </div>
          <button class="ghost ac-close" @click="open = false">✕</button>
        </div>

        <div class="ac-actions">
          <button class="ghost ac-mini" :disabled="scanning" @click="manualScan">
            {{ scanning ? '检测中…' : '立即检测' }}
          </button>
          <button class="ghost ac-mini" :disabled="!hasUnread" @click="ackAllLocal">全部已读</button>
          <button class="ghost ac-mini" @click="clearAll">清空记录</button>
          <button class="ghost ac-mini" :class="{ on: settings.showRead }" @click="toggleSetting('showRead')">
            {{ settings.showRead ? '含已读' : '仅未读' }}
          </button>
        </div>

        <div class="ac-toggles">
          <button class="ac-toggle" :class="{ on: settings.sound }" @click="toggleSetting('sound')">
            {{ settings.sound ? '♪ 声音开' : '♪ 声音关' }}
          </button>
          <button
            class="ac-toggle"
            :class="{ on: settings.notify && notifyPerm === 'granted' }"
            @click="notifyPerm === 'granted' ? toggleSetting('notify') : requestNotify()"
          >
            {{ notifyPerm === 'granted' ? (settings.notify ? '桌面通知开' : '桌面通知关') : '允许桌面通知' }}
          </button>
          <button class="ac-toggle" :class="{ on: settings.toast }" @click="toggleSetting('toast')">
            {{ settings.toast ? '页面弹窗开' : '页面弹窗关' }}
          </button>
        </div>

        <!-- 语音播报：本机 TTS，念「股票名 + 触发条件」，不用看屏也知道是哪只 -->
        <div class="ac-voice">
          <button
            class="ac-toggle"
            :class="{ on: settings.voice && speechSupported }"
            :title="speechSupported ? '用浏览器本机语音合成念出股票名与条件' : '当前浏览器不支持语音合成'"
            @click="toggleSetting('voice')"
          >
            {{ !speechSupported ? '🔇 不支持语音' : settings.voice ? '🔊 语音播报开' : '🔇 语音播报关' }}
          </button>
          <template v-if="speechSupported && settings.voice">
            <select class="ac-select" :value="settings.voiceLang" title="播报语言" @change="onVoiceLang">
              <option value="">自动（中文优先）</option>
              <option v-for="l in voiceLangs" :key="l" :value="l">{{ langLabel(l) }}</option>
            </select>
            <select
              v-if="voicesOfLang.length"
              class="ac-select"
              :value="settings.voiceURI"
              title="音色"
              @change="onVoice"
            >
              <option value="">默认音色</option>
              <option v-for="v in voicesOfLang" :key="v.uri" :value="v.uri">{{ v.name }}</option>
            </select>
          </template>
          <button class="ghost ac-mini ac-test" @click="runTest">▶ 测试预警</button>
        </div>

        <!-- 曲线趋势报警：资金走势 / 指数分时，各自独立开关与试听，文案前缀不同 -->
        <div class="ac-voice ac-trend">
          <button
            class="ac-toggle"
            :class="{ on: settings.fundTrendAlert }"
            title="资金趋势页：主力/大单净流入曲线最新一段明显下坡时提醒"
            @click="toggleTrend('fundTrendAlert')"
          >
            {{ settings.fundTrendAlert ? '▼ 资金走势报警开' : '▼ 资金走势报警关' }}
          </button>
          <button class="ghost ac-mini ac-test" @click="trendTest('fundTrendAlert')">▶ 试听</button>
          <button
            class="ac-toggle"
            :class="{ on: settings.indexTrendAlert }"
            title="每日复盘：三大指数分时最新一段明显下坡时提醒"
            @click="toggleTrend('indexTrendAlert')"
          >
            {{ settings.indexTrendAlert ? '▼ 指数分时报警开' : '▼ 指数分时报警关' }}
          </button>
          <button class="ghost ac-mini ac-test" @click="trendTest('indexTrendAlert')">▶ 试听</button>
        </div>
        <div v-if="testNote" class="ac-notice ac-test-note">{{ testNote }}</div>

        <div class="ac-note">
          页面打开时每 5 秒判定一次（后台标签页会被浏览器降到约 1 分钟）。
          关闭页面 / 关掉浏览器就不再提醒——规则与记录保存在这台设备的浏览器里。
          多个标签页同时打开时只由其中一个出提醒，避免同一条条件重复响。
          语音由浏览器本机合成，中文名能否念准取决于系统里装的中文音色，预警与异动共用这套音色。
          盘口异动的播报在「盘面动态」页单独开关（以「盘口异动」开头），两类提醒互不影响。
          资金走势 / 指数分时报警由页面数据驱动：对着资金趋势页、每日复盘页时，
          曲线最新一段（约 5 分钟，做过平滑去噪）明显下坡才提醒一次，随后至少冷却 3 分钟，
          文案分别以「资金走势」「指数分时」开头，关掉这两个页面就不再提醒。
        </div>
        <div v-if="notice" class="ac-notice">{{ notice }}</div>
        <div v-else class="ac-notice">
          {{ scanNote || `上次判定 ${fmtLastScan(lastScanAt)}` }}
        </div>

        <div class="ac-list">
          <div v-if="!shownEvents.length" class="empty" style="padding: 24px 12px">
            <div style="font-size: 13px">{{ settings.showRead ? '暂无预警记录' : '暂无未读预警' }}</div>
            <div class="muted" style="font-size: 11px; margin-top: 6px">
              在「自选观察 → 预警」里添加条件，页面打开期间自动判定
            </div>
          </div>
          <div v-for="ev in shownEvents" :key="ev.id" class="ac-item" :class="{ unread: !ev.ack }">
            <div class="ac-item-top">
              <span class="ac-item-name">{{ ev.name || ev.code }}</span>
              <span class="muted ac-item-code">{{ ev.code }}</span>
              <span class="ac-item-time muted">{{ fmtTime(ev.fired_at) }}</span>
            </div>
            <div class="ac-item-msg">{{ ev.message }}</div>
            <div class="ac-item-meta muted">
              <span v-if="ev.price != null">现价 {{ ev.price.toFixed(2) }}</span>
              <span v-if="ev.pct != null" :class="ev.pct >= 0 ? 'up' : 'down'">
                {{ ev.pct >= 0 ? '+' : '' }}{{ ev.pct.toFixed(2) }}%
              </span>
            </div>
          </div>
        </div>
      </div>
    </div>

    <div class="ac-toasts">
      <div v-for="t in toasts" :key="t.id" class="ac-toast" @click="dismissToast(t.id)">
        <div class="ac-toast-top">
          <span class="ac-toast-name">{{ t.name || t.code }}</span>
          <span class="muted" style="font-size: 11px">{{ t.code }}</span>
        </div>
        <div class="ac-toast-msg">{{ t.message }}</div>
        <div class="muted" style="font-size: 11px; margin-top: 2px">
          {{ fmtTime(t.fired_at) }} · 点击关闭
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.ac-root {
  position: fixed;
  right: 18px;
  bottom: 22px;
  z-index: 900;
}
.ac-bell {
  position: relative;
  width: 44px;
  height: 44px;
  border-radius: 50%;
  border: 1px solid var(--line, #30363d);
  background: var(--panel, #161b22);
  color: inherit;
  cursor: pointer;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.28);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 18px;
}
.ac-bell:hover {
  border-color: var(--accent, #58a6ff);
}
.ac-bell.unread {
  border-color: var(--up, #f85149);
  animation: ac-pulse 1.8s ease-in-out infinite;
}
@keyframes ac-pulse {
  0%, 100% { box-shadow: 0 0 0 0 rgba(248, 81, 73, 0.35); }
  50% { box-shadow: 0 0 0 8px rgba(248, 81, 73, 0); }
}
.ac-badge {
  position: absolute;
  top: -4px;
  right: -4px;
  min-width: 18px;
  height: 18px;
  padding: 0 5px;
  border-radius: 9px;
  background: var(--up, #f85149);
  color: #fff;
  font-size: 11px;
  line-height: 18px;
  text-align: center;
}
.ac-mask {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.4);
  display: flex;
  align-items: flex-end;
  justify-content: flex-end;
  z-index: 950;
}
.ac-panel {
  width: min(400px, 94vw);
  max-height: min(74vh, 680px);
  margin: 0 16px 78px 0;
  background: var(--panel, #161b22);
  border: 1px solid var(--line, #30363d);
  border-radius: 12px;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  box-shadow: 0 18px 48px rgba(0, 0, 0, 0.45);
}
.ac-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  padding: 12px 14px 6px;
}
.ac-title {
  font-weight: 700;
  font-size: 15px;
}
.ac-sub {
  margin-top: 3px;
  font-size: 11px;
  color: var(--muted, #8b949e);
  display: flex;
  align-items: center;
  gap: 5px;
}
.ac-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--muted, #8b949e);
}
.ac-dot.on {
  background: var(--up, #f85149);
  box-shadow: 0 0 6px var(--up, #f85149);
}
.ac-close {
  padding: 2px 8px;
}
.ac-actions,
.ac-toggles {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  padding: 6px 14px;
}
.ac-toggles {
  padding-top: 0;
}
/* 语音这一行比开关行多出两个下拉框，单独一行免得挤成一团 */
.ac-voice {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  padding: 0 14px 6px;
}
/* 趋势报警行：两个开关 + 两个试听，与语音行同样横向排布 */
.ac-trend {
  padding-top: 0;
}
.ac-trend .ac-test {
  margin-left: 0;
}
.ac-select {
  max-width: 132px;
  padding: 2px 4px;
  font-size: 11px;
  color: var(--text, inherit);
  background: var(--bg-soft, rgba(255, 255, 255, 0.04));
  border: 1px solid var(--line, #30363d);
  border-radius: 6px;
  cursor: pointer;
}
.ac-select:hover {
  border-color: var(--accent, #58a6ff);
}
.ac-test {
  margin-left: auto;
}
.ac-test-note {
  margin-top: -2px;
}
.ac-mini,
.ac-toggle {
  padding: 3px 8px;
  font-size: 11px;
}
.ac-toggle {
  border: 1px solid var(--line, #30363d);
  border-radius: 999px;
  background: transparent;
  color: var(--muted, #8b949e);
  cursor: pointer;
}
.ac-toggle.on {
  color: var(--accent, #58a6ff);
  border-color: color-mix(in srgb, var(--accent, #58a6ff) 45%, transparent);
  background: color-mix(in srgb, var(--accent, #58a6ff) 10%, transparent);
}
.ac-mini.on {
  color: var(--accent, #58a6ff);
}
.ac-note {
  margin: 0 14px 6px;
  padding: 6px 8px;
  font-size: 11px;
  line-height: 1.5;
  color: var(--muted, #8b949e);
  border: 1px dashed var(--line, #30363d);
  border-radius: 6px;
}
.ac-notice {
  margin: 0 14px 6px;
  font-size: 11px;
  color: var(--muted, #8b949e);
}
.ac-list {
  overflow-y: auto;
  border-top: 1px solid var(--line, #30363d);
  padding: 6px 8px 10px;
}
.ac-item {
  padding: 8px 9px;
  border-radius: 8px;
  border: 1px solid transparent;
  margin-bottom: 4px;
}
.ac-item:hover {
  background: var(--bg-soft, rgba(255, 255, 255, 0.04));
}
.ac-item.unread {
  border-color: color-mix(in srgb, var(--up, #f85149) 28%, transparent);
  background: color-mix(in srgb, var(--up, #f85149) 6%, transparent);
}
.ac-item-top {
  display: flex;
  align-items: baseline;
  gap: 6px;
}
.ac-item-name {
  font-weight: 600;
  font-size: 13px;
}
.ac-item-code,
.ac-item-time {
  font-size: 11px;
}
.ac-item-time {
  margin-left: auto;
}
.ac-item-msg {
  font-size: 12px;
  margin-top: 3px;
}
.ac-item-meta {
  display: flex;
  gap: 10px;
  font-size: 11px;
  margin-top: 2px;
}
.ac-toasts {
  position: fixed;
  right: 18px;
  bottom: 78px;
  z-index: 940;
  display: flex;
  flex-direction: column;
  gap: 8px;
  width: min(320px, 88vw);
}
.ac-toast {
  background: var(--panel, #161b22);
  border: 1px solid var(--up, #f85149);
  border-radius: 10px;
  padding: 9px 11px;
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.4);
  cursor: pointer;
  animation: ac-in 0.18s ease-out;
}
@keyframes ac-in {
  from { opacity: 0; transform: translateY(6px); }
  to { opacity: 1; transform: translateY(0); }
}
.ac-toast-top {
  display: flex;
  align-items: baseline;
  gap: 6px;
}
.ac-toast-name {
  font-weight: 700;
  font-size: 13px;
}
.ac-toast-msg {
  font-size: 12px;
  margin-top: 2px;
}
@media (max-width: 768px) {
  .ac-root {
    right: 12px;
    bottom: 14px;
  }
  .ac-panel {
    margin: 0 8px 66px;
    width: calc(100vw - 16px);
    max-height: 76vh;
  }
  .ac-toasts {
    right: 10px;
    bottom: 64px;
  }
}
</style>