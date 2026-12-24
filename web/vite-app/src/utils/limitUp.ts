/**
 * 涨停判定：全项目唯一口径。
 *
 * 分档按**板块**（主板 10 / 300·301·688·689 为 20），ST 不再单独降档：
 * 现行规则下 ST/*ST 的涨跌幅与其未被警示前一致（主板 ST 仍是 10%，
 * 创业板/科创 ST 仍是 20%）。实测 600053 *ST九鼎 20260825 收 7.76 / 昨收
 * 7.05 = +10.07% 且高=收（封板），若按 5% 档则根本不可能出现该涨幅。
 * 与 `alerts/localAlerts.ts` 原内置实现同价差容差（0.001）。
 * 自绘日K、本地预警、游戏K线共用这一份，避免每处各写一份分叉。
 *
 * 口径说明：
 * - 涨停价基于**前一根K线收盘**（不是当日开盘），四舍五入到分；
 * - 交易所公布的涨停价本身就四舍五入到分，故留 0.001 的浮点容差，
 *   不放宽到 0.02（那样 2 元股的 +9.5% 会被误判成涨停）。
 */
export interface LimitUpInfo {
  /** 当日涨停价（基于昨收，四舍五入到分）；无昨收为 null */
  price: number | null
  /** 收盘封板（收盘价触及涨停价） */
  sealed: boolean
  /** 盘中触板（最高价触及涨停价，含封板） */
  touched: boolean
}

/**
 * 涨跌停幅度（%），只按板块分档：主板 10 / 创业板·科创 20。
 * ST/*ST/退市警示**不降档**——现行规则下 ST 与未被警示前幅度相同。
 * 与后端 `factors.limit_pct` 同口径，前端显示/预警与后端策略共用这一分档，
 * 避免一处改了另一处没改导致标注与信号互相矛盾。
 */
export function limitPct(code: string, _name = ''): number {
  if (/^(300|301|688|689)/.test(code)) return 20
  return 10
}

/** 涨停价：基于昨收，四舍五入到分 */
export function limitUpPrice(prevClose: number | null | undefined, code: string, name = ''): number | null {
  if (prevClose == null || !isFinite(prevClose) || prevClose <= 0) return null
  return Math.round(prevClose * (1 + limitPct(code, name) / 100) * 100) / 100
}

const EPS = 0.001

/** 判定一根K线是否涨停（prevClose 为前一根K线收盘） */
export function limitUpOf(
  prevClose: number | null | undefined,
  bar: { close: number; high: number },
  code: string,
  name = '',
): LimitUpInfo {
  const price = limitUpPrice(prevClose, code, name)
  if (price == null) return { price: null, sealed: false, touched: false }
  const close = Number(bar.close)
  const high = Number(bar.high)
  const touched = isFinite(high) && high >= price - EPS
  const sealed = isFinite(close) && close >= price - EPS
  return { price, sealed, touched }
}

/** 板块代码归一化：国家队 ts_code 形如 600519.SH，取前 6 位纯数字 */
export function plainCode(code: string): string {
  return (code || '').trim().slice(0, 6)
}
