import { reactive } from 'vue'
import type { KlineKind } from './utils/emMarket'

/**
 * 自绘日K（KlineModal）与东方财富 iframe 日K（EmChartModal）之间的全局切换状态。
 *
 * 两个弹窗分散在十余个页面里，由各自的父组件持有显示状态。为了让每个弹窗都能
 * 一键切换，而不必逐页改造，切换目标统一交给 App.vue 里的 KlineSwitchHost 渲染：
 *
 *  - 当前弹窗点「切换」时先 emit('close')（父组件或 Host 关闭它），再 openX()；
 *  - Host 自身渲染的弹窗切换时，同样的顺序会先关闭再以新模式打开，不会闪断。
 */
export interface KlineSwitchTarget {
  code: string
  name?: string
  market?: string | number
  kind?: KlineKind
  start?: string
  end?: string
  /** 宽版弹窗（与东财弹窗的 wide 对齐） */
  wide?: boolean
}

interface KlineSwitchState extends KlineSwitchTarget {
  open: boolean
  mode: 'local' | 'em'
}

export const klineSwitch = reactive<KlineSwitchState>({ open: false, mode: 'local', code: '' })

/** 打开自绘日K（Host 渲染）。 */
export function openLocalKline(t: KlineSwitchTarget): void {
  Object.assign(klineSwitch, { ...t, open: true, mode: 'local' })
}

/** 打开东方财富 iframe 日K（Host 渲染）。 */
export function openEmKline(t: KlineSwitchTarget): void {
  Object.assign(klineSwitch, { ...t, open: true, mode: 'em' })
}

/** 关闭 Host 当前弹窗。 */
export function closeKlineSwitch(): void {
  klineSwitch.open = false
}
