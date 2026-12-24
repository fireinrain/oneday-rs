/** 金额转中文单位（万亿 / 亿 / 万），比 $5.03T / $344B 更好读。
 *
 * 入参单位由调用方约定（美股/加密观察都是美元），所以这里只输出数值+中文量级，
 * 页面 banner 统一注明「金额单位：美元」。小数末尾的 .0 去掉，避免 3440.0亿 这种噪声。
 */
export function fmtUsdCn(v: number | null | undefined): string {
  if (v == null || Number.isNaN(v)) return '—'
  const a = Math.abs(v)
  const trim = (s: string): string => s.replace(/\.0$/, '')
  if (a >= 1e12) return `${trim((v / 1e12).toFixed(2))}万亿`
  if (a >= 1e8) return `${trim((v / 1e8).toFixed(1))}亿`
  if (a >= 1e4) return `${trim((v / 1e4).toFixed(1))}万`
  return v.toFixed(2)
}
