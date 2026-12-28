<script setup lang="ts">
import { RouterView, useRoute, useRouter } from 'vue-router'
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { ADMIN_PAGES, PAGE_PERMISSIONS, ROLE_LABEL, can, displayName, email, isAdmin, login, logout, role, verify } from './auth'
import AlertCenter from './components/AlertCenter.vue'
import KlineSwitchHost from './components/KlineSwitchHost.vue'
import ThemePicker from './components/ThemePicker.vue'
import { startAlertEngine } from './alerts/localAlerts'
import { http } from './api'

const route = useRoute()
const router = useRouter()

const collapsed = ref(localStorage.getItem('ffs-sidebar') === '1')
const isMobile = ref(false)
const mobileMenuOpen = ref(false)

function checkMobile() {
  isMobile.value = window.innerWidth <= 768
  // 只设「首次进入」的默认值：用户手动展开/收起后写进 localStorage，
  // 窗口缩放不应再把他的选择覆盖掉。
  if (!localStorage.getItem('ffs-sidebar')) {
    collapsed.value = window.innerWidth <= 1024
  }
}

function toggleCollapse() {
  if (isMobile.value) {
    mobileMenuOpen.value = !mobileMenuOpen.value
  } else {
    collapsed.value = !collapsed.value
    localStorage.setItem('ffs-sidebar', collapsed.value ? '1' : '0')
  }
}

function closeMobileMenu() {
  mobileMenuOpen.value = false
}

const navs = [
  { path: '/hot-rank', label: '全网热榜', icon: '☀' },
  { path: '/watchlist', label: '自选观察', icon: '☆', perm: 'watchlist:write' },
  { path: '/review', label: '每日复盘', icon: '◧' },
  { path: '/ff', label: '资金趋势', icon: '◉' },
  { path: '/cloud', label: '大盘云图', icon: '☁' },
  { path: '/live', label: '盘面动态', icon: '✳' },
  { path: '/track', label: '涨停跟踪', icon: '⊕', perm: 'data:write' },
  { path: '/pick', label: '策略选股', icon: '◆', perm: 'pick:run' },
  { path: '/game', label: '模拟游戏', icon: '◈', perm: 'game:play' },
  { path: '/portfolio', label: '组合模拟', icon: '▦', perm: 'portfolio:write' },
  { path: '/diary', label: '复盘日记', icon: '✎', perm: 'diary:write' },
  { path: '/reports', label: '每日报告', icon: '▤', perm: 'reports:read' },
  { path: '/xuanxue', label: '玄学预测', icon: '☯' },
  { path: '/nt', label: '国家投资', icon: '⚖' },
  { path: '/quotes', label: '股市名言', icon: '❝' },
  { path: '/data', label: '数据管理', icon: '⛁', perm: 'data:read' },
]

const active = computed(() => route.path)
const isLoginPage = computed(() => route.path === '/login')

// 受限菜单按权限点过滤：只读观察员只看得到有权限的页
const visibleNavs = computed(() => navs.filter((n) => !n.perm || can(n.perm)))

// 登录弹窗
const loginOpen = ref(false)
const loginEmail = ref('')
const pwd = ref('')
const loginErr = ref('')
const loggingIn = ref(false)
let redirect: string | null = null

function go(n: { path: string; admin?: boolean; perm?: string }) {
  const needed = n.perm || (n.admin ? PAGE_PERMISSIONS[n.path] : undefined)
  if (needed && !can(needed)) {
    redirect = n.path
    loginErr.value = ''
    loginOpen.value = true
    return
  }
  router.push(n.path)
  closeMobileMenu()
}

function openLogin() {
  // 游客直接进独立登录页；已登录但缺权限时才用弹窗切换账号。
  if (!isAdmin.value) {
    router.push({ path: '/login', query: route.fullPath === '/' ? {} : { redirect: route.fullPath } })
    return
  }
  redirect = null
  loginErr.value = ''
  loginOpen.value = true
}

function closeLogin() {
  loginOpen.value = false
  pwd.value = ''
  loginErr.value = ''
}

async function submitLogin() {
  if (!loginEmail.value.trim() || !pwd.value) {
    loginErr.value = '请输入邮箱和密码'
    return
  }
  loggingIn.value = true
  loginErr.value = ''
  try {
    await login(loginEmail.value.trim(), pwd.value)
    const to = redirect || route.path
    redirect = null
    closeLogin()
    if (to !== route.path) router.push(to)
  } catch (e: any) {
    loginErr.value = e?.message || '登录失败'
  } finally {
    loggingIn.value = false
  }
}

function doLogout() {
  logout()
  router.push('/login')
}

watch(
  () => route.query.login,
  (v) => {
    if (v === '1' && !isAdmin.value) openLogin()
  },
)

const isFullscreen = ref(false)

function toggleFullscreen() {
  if (!document.fullscreenElement) {
    document.documentElement.requestFullscreen().catch(() => {})
  } else {
    document.exitFullscreen().catch(() => {})
  }
}

const nowTime = ref('')
const isTradingDay = ref<boolean | null>(null)
let clockTimer: ReturnType<typeof setInterval> | null = null

// A股盘面状态：交易日 9:15-11:30/13:00-15:00=交易，11:30-13:00=午休，其余/非交易日=休市。
// 依赖 nowTime 的秒级 tick，确保边界自动切换。
const marketStatus = computed<'trading' | 'lunch' | 'closed' | null>(() => {
  if (isTradingDay.value !== true) return isTradingDay.value === false ? 'closed' : null
  void nowTime.value
  const now = new Date()
  const hm = now.getHours() * 100 + now.getMinutes()
  if ((hm >= 915 && hm < 1130) || (hm >= 1300 && hm < 1500)) return 'trading'
  if (hm >= 1130 && hm < 1300) return 'lunch'
  return 'closed'
})

const marketStatusLabel = computed(() => {
  if (marketStatus.value === 'trading') return '交易'
  if (marketStatus.value === 'lunch') return '午休'
  if (marketStatus.value === 'closed') return '休市'
  return ''
})

function updateClock() {
  const now = new Date()
  const y = now.getFullYear()
  const mo = String(now.getMonth() + 1).padStart(2, '0')
  const d = String(now.getDate()).padStart(2, '0')
  const h = String(now.getHours()).padStart(2, '0')
  const m = String(now.getMinutes()).padStart(2, '0')
  const s = String(now.getSeconds()).padStart(2, '0')
  nowTime.value = `${y}-${mo}-${d} ${h}:${m}:${s}`
}

async function fetchTradingDay() {
  try {
    const res = await http.get('/api/trading-day')
    const data = res.data
    if (typeof data?.is_trading_day === 'boolean') {
      isTradingDay.value = data.is_trading_day
    }
  } catch {}
}

let tradingTimer: ReturnType<typeof setInterval> | null = null

function stopTradingDayPoll() {
  if (tradingTimer) clearInterval(tradingTimer)
  tradingTimer = null
}

function startTradingDayPoll() {
  if (tradingTimer) return
  fetchTradingDay()
  tradingTimer = setInterval(fetchTradingDay, 300_000)
}

// 交易日历需登录才能访问：仅在已登录时拉取并轮询，游客不发请求；退出登录立刻停止并清空角标。
watch(
  isAdmin,
  (v) => {
    if (v) startTradingDayPoll()
    else {
      stopTradingDayPoll()
      isTradingDay.value = null
    }
  },
  { immediate: true },
)

onMounted(() => {
  verify()
  updateClock()
  clockTimer = setInterval(updateClock, 1000)
  document.addEventListener('fullscreenchange', () => {
    isFullscreen.value = !!document.fullscreenElement
  })
  checkMobile()
  window.addEventListener('resize', checkMobile)
  // 预警判定是纯前端的：页面打开时每 5s 跑一轮，切回标签页立刻补一轮。
  // 只启动一次（模块内部幂等），与登录状态无关——游客没有规则，扫描会直接跳过。
  startAlertEngine()
})

onUnmounted(() => {
  if (clockTimer) clearInterval(clockTimer)
  stopTradingDayPoll()
  window.removeEventListener('resize', checkMobile)
})
</script>

<template>
  <RouterView v-if="isLoginPage" />
  <div v-else class="app-shell">
    <aside class="sidebar" :class="{ collapsed }">
      <div class="logo">
        <span class="dot" :class="marketStatus ?? ''" />
        <span class="nav-label">日盈一个点</span>
        <span v-if="!collapsed && marketStatus" class="market-tag" :class="marketStatus">{{ marketStatusLabel }}</span>
      </div>
      <div v-if="!collapsed" class="logo-sub">
        <span class="clock">{{ nowTime }}</span>
      </div>
      <nav>
        <div
          v-for="n in visibleNavs"
          :key="n.path"
          class="nav-item"
          :class="{ active: active === n.path }"
          @click="go(n)"
          :title="collapsed ? n.label : undefined"
        >
          <span>{{ n.icon }}</span>
          <span class="nav-label">{{ n.label }}</span>
        </div>
      </nav>
      <div class="account">
        <div v-if="isAdmin" class="acct-row">
          <span class="acct-name nav-label" :title="email">
            {{ ROLE_LABEL[role] }}<template v-if="displayName || email"> · {{ displayName || email }}</template>
          </span>
          <button class="ghost acct-btn" @click="doLogout">退出</button>
        </div>
        <div v-else class="acct-row">
          <span class="acct-name muted nav-label">游客</span>
          <button class="ghost acct-btn" @click="openLogin">登录</button>
        </div>
      </div>
      <div class="sidebar-footer">
        <button
          class="ghost fs-btn"
          @click="toggleFullscreen"
          :title="isFullscreen ? '退出全屏' : '全屏'"
        >
          <svg v-if="!isFullscreen" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
            <path d="M2 6V2h4M10 2h4v4M14 10v4h-4M6 14H2v-4"/>
          </svg>
          <svg v-else viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
            <path d="M6 2v4H2M10 2v4h4M14 10v4h-4M2 10v4h4"/>
          </svg>
        </button>
        <ThemePicker compact />
        <button
          class="fold-btn ghost"
          @click="toggleCollapse"
          :title="isMobile ? '菜单' : (collapsed ? '展开侧边栏' : '收起侧边栏')"
        >
          {{ isMobile ? '☰' : (collapsed ? '»' : '«') }}
        </button>
      </div>
    </aside>
    <main class="main" :class="{ tight: route.path === '/cloud' }">
      <header v-if="isMobile" class="mobile-topbar">
        <button class="ghost topbar-btn" @click="toggleCollapse" aria-label="菜单">☰</button>
        <span class="topbar-title">日盈一个点</span>
        <div class="topbar-right">
          <span
            v-if="marketStatus"
            class="topbar-market"
            :class="marketStatus"
          >{{ marketStatusLabel }}</span>
          <ThemePicker compact :up="false" />
        </div>
      </header>
      <RouterView />
    </main>

    <div v-if="loginOpen" class="login-mask" @click.self="closeLogin">
      <div class="login-card">
        <h3>用户/管理员登录</h3>
        <div class="muted" style="font-size: 12px; margin-bottom: 12px">
          使用管理员分配的用户名或邮箱登录；游客可直接浏览其它页面。
        </div>
        <input
          v-model="loginEmail"
          type="email"
          placeholder="用户或管理员邮箱/用户名"
          autocomplete="username"
          autofocus
          @keyup.enter="submitLogin"
        />
        <input
          v-model="pwd"
          type="password"
          placeholder="用户或管理员密码"
          autocomplete="current-password"
          style="margin-top: 8px"
          @keyup.enter="submitLogin"
        />
        <div v-if="loginErr" class="down" style="font-size: 12px; margin-top: 8px">{{ loginErr }}</div>
        <div class="flex gap8" style="justify-content: flex-end; margin-top: 16px">
          <button class="ghost" @click="closeLogin">取消</button>
          <button :disabled="loggingIn" @click="submitLogin">
            {{ loggingIn ? '登录中…' : '登录' }}
          </button>
        </div>
      </div>
    </div>

    <div v-if="isMobile && mobileMenuOpen" class="mobile-overlay" @click="closeMobileMenu">
      <div class="mobile-menu" @click.stop>
        <div class="mobile-menu-header">
          <span class="dot" style="width:9px;height:9px;border-radius:50%;background:var(--up);box-shadow:0 0 10px var(--up);display:inline-block"></span>
          <span style="font-weight:700;margin-left:8px">日盈一个点</span>
          <button class="ghost" style="margin-left:auto;padding:4px 10px" @click="closeMobileMenu">✕</button>
        </div>
        <nav class="mobile-nav">
          <div
            v-for="n in visibleNavs"
            :key="n.path"
            class="nav-item"
            :class="{ active: active === n.path }"
            @click="go(n)"
          >
            <span>{{ n.icon }}</span>
            <span>{{ n.label }}</span>
          </div>
        </nav>
        <!-- 账号与主题以前只在桌面侧边栏，手机抽屉里没有 → 移动端根本登不上也切不了主题 -->
        <div class="mobile-account">
          <div v-if="isAdmin" class="acct-row">
            <span class="acct-name" :title="email">
              {{ ROLE_LABEL[role] }}<template v-if="displayName || email"> · {{ displayName || email }}</template>
            </span>
            <button class="ghost acct-btn" @click="doLogout(); closeMobileMenu()">退出</button>
          </div>
          <div v-else class="acct-row">
            <span class="acct-name muted">游客</span>
            <button class="ghost acct-btn" @click="openLogin(); closeMobileMenu()">登录</button>
          </div>
        </div>
        <div class="mobile-actions">
          <button class="ghost" @click="toggleFullscreen">{{ isFullscreen ? '退出全屏' : '全屏' }}</button>
          <ThemePicker />
        </div>
      </div>
    </div>
    <!-- 全站预警中心：规则存浏览器本地，页面打开时每 5s 判定 + 铃铛/未读/提示音/桌面通知 -->
    <AlertCenter />
    <KlineSwitchHost />
  </div>
</template>

<style scoped>
.account {
  margin-top: auto;
  padding: 8px 12px;
  border-top: 1px solid var(--line, #30363d);
}
.acct-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
}
.sidebar.collapsed .account {
  padding: 8px 6px;
}
.acct-btn {
  padding: 2px 8px;
  font-size: 12px;
}
.login-mask {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.55);
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 1000;
}
.login-card {
  width: min(360px, 92vw);
  background: var(--panel, #161b22);
  border: 1px solid var(--line, #30363d);
  border-radius: 10px;
  padding: 20px;
}
.login-card h3 {
  margin: 0 0 8px;
}
.login-card input {
  width: 100%;
  box-sizing: border-box;
}
.logo {
  display: flex;
  align-items: center;
  flex-wrap: nowrap;
}
.market-tag {
  font-size: 11px;
  font-weight: 600;
  padding: 1px 6px;
  border-radius: 4px;
  margin-left: 8px;
  white-space: nowrap;
}
.market-tag.trading {
  color: var(--up);
  background: color-mix(in srgb, var(--up) 12%, transparent);
}
.market-tag.lunch {
  color: var(--gold);
  background: color-mix(in srgb, var(--gold) 12%, transparent);
}
.market-tag.closed {
  color: var(--down);
  background: color-mix(in srgb, var(--down) 12%, transparent);
}
.logo-sub {
  display: flex;
  align-items: center;
  margin: -14px 8px 16px 25px;
  font-size: 11px;
}
.clock {
  font-weight: 400;
  color: var(--text-dim);
  font-variant-numeric: tabular-nums;
}
.mobile-overlay {
  position: fixed;
  inset: 0;
  background: rgba(0, 0, 0, 0.5);
  z-index: 900;
  display: flex;
  align-items: flex-start;
  justify-content: flex-start;
}
.mobile-topbar {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  background: var(--bg-soft);
  border-bottom: 1px solid var(--border);
}
.topbar-btn {
  padding: 4px 10px;
  font-size: 16px;
  line-height: 1;
}
/* 移动顶栏里的主题按钮和 topbar-btn 等高 */
.topbar-right .theme-picker :deep(.theme-trigger) {
  padding: 4px 10px;
  font-size: 16px;
}
/* 侧栏底栏三按钮严格等宽等高：用 grid 避免 flex 对「按钮」和「包裹主题的 div」分配不一致 */
.sidebar-footer {
  display: grid;
  grid-template-columns: repeat(3, 1fr);
}
.sidebar-footer > button,
.sidebar-footer .theme-picker :deep(.theme-trigger) {
  height: 34px;
  width: 100%;
  justify-content: center;
}
.sidebar-footer .theme-picker {
  min-width: 0;
}
/* 折叠态侧栏底栏仍是纵向排列 */
.sidebar.collapsed .sidebar-footer {
  display: flex;
  flex-direction: column;
}
.topbar-title {
  font-weight: 700;
  font-size: 15px;
}
.topbar-right {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 8px;
}
.topbar-market {
  font-size: 11px;
  font-weight: 600;
  padding: 1px 6px;
  border-radius: 4px;
  white-space: nowrap;
  color: var(--text-dim);
  background: var(--panel);
}
.topbar-market.trading {
  color: var(--up);
  background: color-mix(in srgb, var(--up) 12%, transparent);
}
.topbar-market.lunch {
  color: var(--gold);
  background: color-mix(in srgb, var(--gold) 12%, transparent);
}
.topbar-market.closed {
  color: var(--down);
  background: color-mix(in srgb, var(--down) 12%, transparent);
}
.mobile-menu {
  width: min(260px, 82vw);
  /* 100dvh：iOS 地址栏收起/展开时 100vh 会高于可视区，底部按钮被顶出屏幕 */
  height: 100vh;
  height: 100dvh;
  background: var(--bg-soft);
  border-right: 1px solid var(--border);
  padding: 16px 12px;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}
/* 只让菜单列表滚动，账号与主题按钮常驻底部（16 个菜单项在手机上必然超出屏高） */
.mobile-nav {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  -webkit-overflow-scrolling: touch;
  margin: 0 -4px;
  padding: 0 4px;
}
.mobile-account {
  flex: 0 0 auto;
  margin-top: 10px;
  padding-top: 10px;
  border-top: 1px solid var(--border);
}
.mobile-menu .acct-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.mobile-actions {
  flex: 0 0 auto;
  display: flex;
  gap: 8px;
  margin-top: 8px;
}
.mobile-actions button {
  flex: 1;
}
.mobile-menu-header {
  display: flex;
  align-items: center;
  margin-bottom: 16px;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--border);
}
.mobile-menu .nav-item {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 12px;
  border-radius: 8px;
  color: var(--text-dim);
  margin-bottom: 4px;
  cursor: pointer;
  font-weight: 500;
}
.mobile-menu .nav-item:hover {
  background: var(--panel);
  color: var(--text);
}
.mobile-menu .nav-item.active {
  background: rgba(88, 166, 255, 0.14);
  color: var(--accent);
}
</style>