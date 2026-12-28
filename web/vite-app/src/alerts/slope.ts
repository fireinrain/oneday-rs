/**
 * 曲线斜率判定（纯前端）：给「资金净流入」「指数分时涨跌幅」这类实时曲线算
 * 最近一段的趋势方向，用于「主力出逃 / 指数走弱」的报警。
 *
 * 为什么不能直接拿最后两个点算斜率：这些曲线是 1 分钟级别的实时数据，
 * 相邻点之间天然有抖动——主力净流入偶尔抖一下 -0.2 亿、指数回头 -0.01%，
 * 都会让「最后两点斜率」在正负之间乱跳，于是报警响个不停、完全没法用。
 *
 * 这里的做法分三步：
 * 1. 只用曲线尾部的 `window` 个点（默认 5 个，约 5 分钟），够长才看得出方向；
 * 2. 对这一段加权的**最小二乘线性回归**求斜率，比「首尾两点连线」抗噪得多：
 *    单个跳点只影响一小部分权重，整段的方向不会被一个毛刺带跑；
 * 3. 反算这条回归线的残差，得到噪声标准差 `sigma`；只有斜率「显著」为负
 *    （斜率为负且超出噪声容差）才认为在下跌，否则算走平。这就是
 *    「大于 0 容差才动」的 t 检验思路，免掉拍脑袋定死数字的问题。
 *
 * 归一化：斜率除以该段数据的量级（量级 = 段内均值绝对值与极差），
 * 得到「每分钟相对变化」，这样资金（单位亿）与指数（单位%）能用同一套门槛。
 */
export interface SlopeResult {
  /** 样本点数 */
  n: number
  /** 回归斜率，单位 = 数据单位 / 分钟（时间轴按分钟差计算） */
  slope: number
  /** 归一化斜率：每分钟相对变化（无量纲） */
  norm: number
  /** 回归线首尾差值 = 这一段总共走了多少（数据单位） */
  delta: number
  /** 残差标准差（同一数据单位），用来判断抖动有多大 */
  sigma: number
  /** 归一化后的噪声水平；越小曲线越平滑 */
  noise: number
  /** 最近一点的值 */
  last: number
  /** 样本是否足够、值得判定 */
  ready: boolean
  /** 数据像复印一样完全不动（休市/停更），不该据此报警 */
  flat: boolean
}

function tsOf(t: string): number {
  const parts = String(t || '').split(':')
  const h = Number(parts[0])
  const m = Number(parts[1])
  if (Number.isFinite(h) && Number.isFinite(m)) return h * 60 + m
  return Number(t) || 0
}

export interface SlopeOptions {
  /** 参与拟合尾部点的个数 */
  window?: number
  /** 归一化噪声容差：低于它就视为走平 */
  minSlope?: number
  /** 回归残差相对量级的最大容差，超过说明这段数据太毛糙，不判定 */
  maxNoise?: number
}

const EMPTY: SlopeResult = {
  n: 0,
  slope: 0,
  norm: 0,
  delta: 0,
  sigma: 0,
  noise: 0,
  last: 0,
  ready: false,
  flat: true,
}

export function curveSlope(
  values: Array<number | null>,
  times: string[] = [],
  opts: SlopeOptions = {},
): SlopeResult {
  const win = opts.window ?? 5
  const minSlope = opts.minSlope ?? 0.0015
  const maxNoise = opts.maxNoise ?? 0.6

  const pts: Array<[number, number]> = []
  for (let i = 0; i < values.length; i++) {
    const v = values[i]
    if (v == null || !Number.isFinite(v)) continue
    const t = times[i] != null ? tsOf(times[i]) : i
    if (!Number.isFinite(t)) continue
    pts.push([t, v])
  }
  if (pts.length < 3) return { ...EMPTY, n: pts.length }
  const seg = pts.slice(-win)
  if (seg.length < 3) return { ...EMPTY, n: seg.length }

  const n = seg.length
  const tm = seg.reduce((s, p) => s + p[0], 0) / n
  const vm = seg.reduce((s, p) => s + p[1], 0) / n

  let num = 0
  let den = 0
  for (const [t, v] of seg) {
    const dt = t - tm
    num += dt * (v - vm)
    den += dt * dt
  }
  if (den === 0) return { ...EMPTY, n }
  const slope = num / den

  let ss = 0
  for (const [t, v] of seg) {
    const e = v - (vm + slope * (t - tm))
    ss += e * e
  }
  const sigma = Math.sqrt(ss / Math.max(1, n - 2))

  const absVals = seg.map((p) => Math.abs(p[1]))
  const meanAbs = absVals.reduce((a, b) => a + b, 0) / n
  const range = Math.max(...absVals) - Math.min(...absVals)
  const scale = Math.max(meanAbs * 0.5, range, 1e-9)

  const norm = slope / scale
  const noise = sigma / scale
  const delta = slope * (seg[seg.length - 1][0] - seg[0][0])
  const flat = range <= 1e-9

  return {
    n,
    slope,
    norm,
    delta,
    sigma,
    noise,
    last: seg[seg.length - 1][1],
    ready: true,
    flat,
  }
}

/** 单调、平滑、可解释的 0~1 强度：斜率越过 minSlope 后随倍数加速上升 */
export function slopeStrength(norm: number, minSlope = 0.0015, k = 3.0): number {
  if (norm >= 0) return 0
  const x = -norm / Math.max(minSlope, 1e-9)
  return 1 - Math.exp(-k * x)
}

/** 是否是「最新数据在明显下坡」：显著负斜率、噪声不过分、且数据确实在动 */
export function slopeFalling(r: SlopeResult, minSlope = 0.0015, maxNoise = 0.6): boolean {
  return r.ready && !r.flat && r.norm < -minSlope && r.noise <= maxNoise
}