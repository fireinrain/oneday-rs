import { createRouter, createWebHistory } from 'vue-router'
import { PAGE_PERMISSIONS, can, isAdmin, token, verify } from './auth'

const routes = [
  { path: '/', redirect: '/review' },
  {
    path: '/login', name: 'login', component: () => import('./views/Login.vue'),
    meta: { title: '登录', description: '登录后使用 A 股复盘与选股回测系统。' },
  },
  {
    path: '/review', name: 'review', component: () => import('./views/Review.vue'),
    meta: {
      title: '每日复盘',
      description: 'A股每日涨停情绪复盘：涨停/跌停/炸板家数、封板率、连板梯队与晋级率、主线与龙头，附次日应对策略与防守线。',
    },
  },
  {
    path: '/hot-rank', name: 'hot-rank', component: () => import('./views/HotRank.vue'),
    meta: {
      title: '全网热榜',
      description: 'A股全市场热榜与自选观察：实时行情、涨停排行榜、板块资金动向与自选提醒。',
    },
  },
  {
    path: '/watchlist', name: 'watchlist', component: () => import('./views/Watchlist.vue'), meta: { admin: true, title: '自选观察', description: '自选股实时行情与提醒管理。' },
  },
  {
    path: '/ff', name: 'ff', component: () => import('./views/FundFlow.vue'),
    meta: {
      title: '资金趋势',
      description: 'A股大盘与板块资金流向：主力/超大单/大单实时净流入趋势，识别资金主攻方向。',
    },
  },
  {
    path: '/cloud', name: 'cloud', component: () => import('./views/Cloud.vue'),
    meta: { title: '大盘云图', description: 'A股全市场涨跌云图，一屏纵览市场温度与题材分布。' },
  },
  {
    path: '/live', name: 'live', component: () => import('./views/Live.vue'),
    meta: {
      title: '盘面动态',
      description: '财联社电报快讯、东财盘口异动与昨日涨停今日表现一屏速览，盘中实时刷新。',
    },
  },
  {
    path: '/pick', name: 'pick', component: () => import('./views/Picker.vue'), meta: { admin: true, title: '策略选股', description: '涨停缩量回调低吸选股：可入场信号、评分与建议价。' },
  },
  // 旧独立入口保留重定向：选股回测已并入「策略选股」的第三个页签
  { path: '/backtest', redirect: '/pick?tab=backtest' },
  {
    path: '/game', name: 'game', component: () => import('./views/Game.vue'), meta: { admin: true, title: '模拟游戏', description: 'A股短线模拟交易游戏。' },
  },
  {
    path: '/portfolio', name: 'portfolio', component: () => import('./views/Portfolio.vue'), meta: { admin: true, title: '组合模拟', description: '多策略组合模拟与收益回测。' },
  },
  {
    path: '/diary', name: 'diary', component: () => import('./views/Diary.vue'), meta: { admin: true, title: '复盘日记', description: '每日复盘日记与情绪记录。' },
  },
  {
    path: '/reports', name: 'reports', component: () => import('./views/Reports.vue'), meta: { admin: true, title: '每日报告', description: '收盘复盘报告归档：涨停情绪、涨幅≥5%标的、龙头战法，支持全文检索与目录跳转。' },
  },
  {
    path: '/xuanxue', name: 'xuanxue', component: () => import('./views/Xuanxue.vue'),
    meta: { title: '玄学预测', description: '日干支 × 建除宜忌 × 涨停池五行占比 —— 玄学五行预测盘局：宜攻宜避五行与当日仓位上限。' },
  },
  {
    // 原为「自选观察」的第三个页签，现独立成页；/api/nt/* 本就是公开接口
    path: '/nt', name: 'nt', component: () => import('./views/NationalTm.vue'),
    meta: { title: '国家投资', description: '国家队持仓透视：证金/汇金等机构的持仓变动、成本分布与浮盈表现。' },
  },
  {
    path: '/quotes', name: 'quotes', component: () => import('./views/Quotes.vue'),
    meta: { title: '股市名言', description: 'A股游资与交易哲学名言集：龙头战法、情绪周期、弱转强心法。' },
  },
  {
    path: '/data', name: 'data', component: () => import('./views/DataManage.vue'), meta: { admin: true, title: '数据管理', description: '行情与复盘数据管理。' },
  },
  {
    path: '/track', name: 'track', component: () => import('./views/Track.vue'), meta: { admin: true, title: '涨停跟踪', description: '涨停缩量回调跟踪池：回调状态、可入场信号、凯利仓位与止损。' },
  },
  // 集合竞价已并入「自选观察」的第三个页签；旧书签仍可直达该页签
  { path: '/auction', redirect: '/watchlist?tab=auction' },
]

const router = createRouter({ history: createWebHistory(), routes })

const DEFAULT_TITLE = '日盈一个点 · A股复盘与选股回测'
const DEFAULT_DESC =
  'A股每日涨停情绪复盘、涨幅≥5%强标分析、涨停缩量回调跟踪、策略选股与回测。'
const SITE_BASE = 'https://oneday.furina.in'

let cachedDescMeta: HTMLMetaElement | null = null
let cachedCanonical: HTMLLinkElement | null = null

function upsertMeta(selector: string, attr: 'name' | 'property', key: string, content: string) {
  const el = document.querySelector(selector) as HTMLMetaElement | null
  if (el) {
    el.setAttribute('content', content)
    return el
  }
  const created = document.createElement('meta')
  created.setAttribute(attr, key)
  created.setAttribute('content', content)
  document.head.appendChild(created)
  return created
}

function upsertCanonical(href: string) {
  if (cachedCanonical) {
    cachedCanonical.setAttribute('href', href)
    return
  }
  cachedCanonical = document.createElement('link')
  cachedCanonical.setAttribute('rel', 'canonical')
  cachedCanonical.setAttribute('href', href)
  document.head.appendChild(cachedCanonical)
}

function applySeo(to: { meta: Record<string, unknown>; path: string }) {
  const m = to.meta && typeof to.meta.title === 'string' && to.meta.title ? to.meta as { title: string; description?: string } : null
  const title = m ? `${m.title} · 日盈一个点` : DEFAULT_TITLE
  const desc = (m?.description as string | undefined) || DEFAULT_DESC
  const url = to.path && to.path !== '/' ? `${SITE_BASE}${to.path}` : `${SITE_BASE}/review`
  document.title = title
  cachedDescMeta = (cachedDescMeta || upsertMeta('meta[name="description"]', 'name', 'description', desc)) as HTMLMetaElement
  cachedDescMeta.setAttribute('content', desc)
  upsertMeta('meta[property="og:title"]', 'property', 'og:title', title)
  upsertMeta('meta[property="og:description"]', 'property', 'og:description', desc)
  upsertMeta('meta[property="og:url"]', 'property', 'og:url', url)
  upsertCanonical(url)
}

router.afterEach((to) => applySeo(to))

let authChecked = false
router.beforeEach(async (to) => {
  // 旧版 localStorage 只有 token、没有权限点；先等服务端下发角色再判断，
  // 否则直接以书签访问受保护页会被「空权限」误拦到登录页。
  if (!authChecked && token.value) {
    await verify()
    authChecked = true
  }

  // 未登录只能停留在登录页；登录页对已登录用户直接回首页。
  if (to.path === '/login') {
    return isAdmin.value ? { path: '/review' } : true
  }
  if (!isAdmin.value) {
    return { path: '/login', query: to.fullPath === '/' ? {} : { redirect: to.fullPath } }
  }

  // 已登录但缺权限：打开切换账号弹窗（与原行为一致）。
  const perm = (to.meta.perm as string | undefined) || PAGE_PERMISSIONS[to.path]
  if (perm && !can(perm)) {
    return { path: '/review', query: { login: '1' } }
  }
})

export default router