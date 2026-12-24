/** 东方财富 iframe 的 market 推断（个股 / 转债 / 指数共用）。 */

export type KlineKind = 'stock' | 'index'

/**
 * 返回东财 h5chart-iframe 所需的 market 参数。
 *
 * - 显式传入的 market 优先（指数与个股存在同码不同市场，如 000001）；
 * - 指数未传 market 时按板块规律推断：399/980 为深市，其余为沪市；
 * - 个股/转债按代码首位推断，与原先的实现一致。
 */
export function eastmoneyMarket(code: string, market?: string | number, kind?: KlineKind): string {
  if (market === 0 || market === '0') return '0'
  if (market === 1 || market === '1') return '1'
  if (typeof market === 'string' && market) return market
  if (kind === 'index') return /^(?:399|980)/.test(code) ? '0' : '1'
  return /^(?:[69]|11)/.test(code) ? '1' : /^(?:[0348]|12)/.test(code) ? '0' : '1'
}
