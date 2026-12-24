/** 外部行情页链接：美股走东方财富（熟悉的 A 股式 K 线，中文直连），
 *  加密货币走 Coinglass（币价 + 合约持仓/资金费率/爆仓等）。
 *  代码/名称与热力图方块共用这里，新标签页打开，不打断自选观察页的轮询。
 *
 * - 美股：`quote.eastmoney.com/us/{CODE}.html`，带点代码（BRK.B）也可用。
 * - 数字：`coinglass.com/zh/currencies/{CODE}`，走简体中文站，用 CoinLore 的代码（BTC/ETH/USDT），
 *   大小写不敏感；不用名称 slug，避免多币种同名/改名后链接失效。
 */
const EM_US = 'https://quote.eastmoney.com/us'
const CG = 'https://www.coinglass.com/zh/currencies'

export function eastmoneyUsUrl(code: string): string {
  const c = String(code || '').trim().toUpperCase()
  return c ? `${EM_US}/${encodeURIComponent(c)}.html` : EM_US
}

export function coinglassUrl(code: string): string {
  const c = String(code || '').trim().toUpperCase().replace(/[^A-Z0-9]/g, '')
  return c ? `${CG}/${encodeURIComponent(c)}` : CG
}
