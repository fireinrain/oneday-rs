import { computed, reactive, ref, type ComputedRef, type Ref } from 'vue'

/**
 * 配色主题系统。
 *
 * 两套定义必须同步维护：
 *   1. 本文件的 PALETTES —— 供 ECharts 图表用（CSS 无法注入到 canvas）；
 *   2. styles.css 的 `:root[data-theme='xxx']` —— 供 DOM/CSS 变量用。
 * 新增主题时两处都要加，字段名一一对应，否则图表和界面会串色。
 *
 * A 股口径硬约束：所有主题 up 必须是红系、down 必须是绿系，不可反转。
 */
export type Mode = 'dark' | 'light' | 'midnight' | 'dracula' | 'sepia' | 'sage'

/**
 * 设计规范：每套主题都用同样 6 个角色定义，色值顺序固定——
 * [页面背景, 卡片背景, 次级背景, 品牌主色, 标题文字, 边框]
 * 对应 CSS 变量 --bg / --panel / --bg-soft / --accent / --text / --border。
 * theme.ts 与 styles.css 必须同步，菜单 tooltip 直接展示这份说明。
 */
export interface ThemeBrief {
  use: string
  roles: [string, string, string, string, string, string]
  feature: string
}

export interface ThemeMeta {
  id: Mode
  label: string
  /** 是否深色：决定东财 iframe 反色、热力图配色、color-scheme */
  dark: boolean
  /** 传给 echarts.init 的内置主题（只认 dark/light，具体颜色由 palette 覆盖） */
  echarts: 'dark' | 'light'
  /** 色块预览 [背景, 涨色, 跌色]，同时用于 meta theme-color */
  swatch: [string, string, string]
  /** 6 角色设计规范 + 用途/特点 */
  brief: ThemeBrief
}

/** 供 UI 渲染的清单，顺序即展示顺序 */
export const THEMES: ThemeMeta[] = [
  {
    id: 'dark', label: '经典深空', dark: true, echarts: 'dark', swatch: ['#0d1117', '#f85149', '#3fb950'],
    brief: {
      use: '夜间通用 · GitHub Dark 血统',
      roles: ['#0d1117', '#1c2128', '#161b22', '#58a6ff', '#e6edf3', '#30363d'],
      feature: '深空灰蓝底 + 高对比亮字，长时间盯盘不刺眼；涨红跌绿饱和克制、辨识度高',
    },
  },
  {
    id: 'light', label: '经典浅色', dark: false, echarts: 'light', swatch: ['#ffffff', '#cf222e', '#1a7f37'],
    brief: {
      use: '白天通用 · 亮光环境',
      roles: ['#ffffff', '#ffffff', '#f6f8fa', '#0969da', '#1f2328', '#d0d7de'],
      feature: '纯白底 + 冷灰分隔，最贴近传统后台；卡片靠边框分层，红涨绿跌克制不刺眼',
    },
  },
  {
    id: 'midnight', label: '午夜蓝', dark: true, echarts: 'dark', swatch: ['#0f1117', '#e06c75', '#5fbf87'],
    brief: {
      use: '夜间盯盘 · 冷色专注',
      roles: ['#0f1117', '#1c2030', '#161923', '#61afef', '#d7dae0', '#363b52'],
      feature: '冷蓝灰四层递进 + 蓝/黄/紫点缀，层次分明；比纯黑更耐看，适合长时间盯盘',
    },
  },
  {
    id: 'dracula', label: '暗夜紫', dark: true, echarts: 'dark', swatch: ['#282a36', '#ff6b6b', '#50fa7b'],
    brief: {
      use: '夜间偏好撞色 · Dracula 风格',
      roles: ['#282a36', '#343746', '#21232e', '#8be9fd', '#f8f8f2', '#6272a4'],
      feature: '紫粉青高辨识撞色，图表分区最醒目；喜欢强风格、需要一眼区分数据时选它',
    },
  },
  {
    id: 'sepia', label: '羊皮纸', dark: false, echarts: 'light', swatch: ['#fdf6e3', '#dc322f', '#4d9e5f'],
    brief: {
      use: '白天阅读 · Solarized Light 风格',
      roles: ['#fdf6e3', '#fffdf7', '#eee8d5', '#268bd2', '#3d3a33', '#d9cdb4'],
      feature: '暖米黄纸感、低蓝光柔和，长时间看复盘文字不累眼；蓝色品牌色与暖底对比清晰',
    },
  },
  {
    id: 'sage', label: '鼠尾草绿', dark: false, echarts: 'light', swatch: ['#F1F4EE', '#C0533F', '#4E7C5A'],
    brief: {
      use: '通用护眼 · 鼠尾草绿（Sage Green）',
      roles: ['#F1F4EE', '#FAFBF8', '#DDE5D8', '#71866E', '#354638', '#D3DCCF'],
      feature: '自然温和、低视觉刺激，适合工具站与后台；涨用柔和砖红、跌用深鼠尾草绿，与品牌绿区分开',
    },
  },
]

const META = Object.fromEntries(THEMES.map((t) => [t.id, t])) as Record<Mode, ThemeMeta>
const VALID = new Set<string>(THEMES.map((t) => t.id))

/** 图表专用调色板，字段与 styles.css 的 --chart-* / --up / --down 等保持一致 */
const PALETTES: Record<Mode, Record<string, string>> = {
  dark: {
    text: '#8b949e', axis: '#8b949e', line: '#30363d', split: '#21262d',
    panel: '#1c2128', tooltipBg: '#21262d',
    up: '#f85149', down: '#3fb950', accent: '#58a6ff',
    gold: '#d29922', purple: '#bc8cff',
  },
  light: {
    text: '#59636e', axis: '#59636e', line: '#d0d7de', split: '#eaeef2',
    panel: '#ffffff', tooltipBg: '#f6f8fa',
    up: '#cf222e', down: '#1a7f37', accent: '#0969da',
    gold: '#9a6700', purple: '#8250df',
  },
  midnight: {
    text: '#9299ad', axis: '#9299ad', line: '#363b52', split: '#252a3a',
    panel: '#1c2030', tooltipBg: '#252a3a',
    up: '#e06c75', down: '#5fbf87', accent: '#61afef',
    gold: '#e5c07b', purple: '#c678dd',
  },
  dracula: {
    text: '#a4a4c0', axis: '#a4a4c0', line: '#6272a4', split: '#44475a',
    panel: '#343746', tooltipBg: '#44475a',
    up: '#ff6b6b', down: '#50fa7b', accent: '#8be9fd',
    gold: '#f1fa8c', purple: '#bd93f9',
  },
  sepia: {
    text: '#8a8272', axis: '#8a8272', line: '#d9cdb4', split: '#eee8d5',
    panel: '#fffdf7', tooltipBg: '#f5ecd9',
    up: '#dc322f', down: '#4d9e5f', accent: '#268bd2',
    gold: '#b58900', purple: '#6c71c4',
  },
  sage: {
    text: '#6E7E70', axis: '#6E7E70', line: '#C7D2C1', split: '#E1E8DB',
    panel: '#FAFBF8', tooltipBg: '#DDE5D8',
    up: '#C0533F', down: '#4E7C5A', accent: '#71866E',
    gold: '#A3873F', purple: '#8C7391',
  },
}

const STORAGE_KEY = 'ffs-theme'
const stored = localStorage.getItem(STORAGE_KEY) as Mode | null
const mode: Ref<Mode> = ref(stored && VALID.has(stored) ? stored : 'dark')

const palette = reactive<Record<string, string>>({ ...PALETTES[mode.value] })
/** 当前主题是否深色（iframe 反色 / 热力图 / color-scheme 共用） */
const isDark: ComputedRef<boolean> = computed(() => META[mode.value].dark)

export function applyTheme() {
  const meta = META[mode.value]
  document.documentElement.dataset.theme = mode.value
  document.body.style.colorScheme = meta.dark ? 'dark' : 'light'
  Object.assign(palette, PALETTES[mode.value])
  const metaColor = document.querySelector('meta[name="theme-color"]')
  if (metaColor) metaColor.setAttribute('content', meta.swatch[0])
}

applyTheme() // 模块加载即生效（main.ts 引入后、首屏渲染前）

export function setTheme(next: Mode) {
  if (!VALID.has(next) || next === mode.value) return
  mode.value = next
  localStorage.setItem(STORAGE_KEY, next)
  applyTheme()
}

/** 循环到下一套主题，供单一按钮快速切换 */
export function toggleTheme() {
  const i = THEMES.findIndex((t) => t.id === mode.value)
  setTheme(THEMES[(i + 1) % THEMES.length].id)
}

/** ECharts 只认 dark/light 两个内置主题名，具体颜色由 option 里的 palette 覆盖 */
export function echartsBaseOf(m: Mode): 'dark' | 'light' {
  return META[m].echarts
}

export function useTheme() {
  return {
    mode,
    isDark,
    themes: THEMES,
    setTheme: (m: Mode) => setTheme(m),
    toggleTheme: () => toggleTheme(),
  }
}

export function usePalette() {
  return palette
}
