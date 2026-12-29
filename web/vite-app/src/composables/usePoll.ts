// 轮询治理：页面不可见时自动停，恢复可见时立刻补一次；
// 另提供 useMarketPoll：按全站共享的市场时钟（open / lunch / closed）动态启停与调频。
//
// 语义：
// - 启动：默认**立刻拉第一次**，然后按间隔继续。
// - 隐藏：停掉定时器；**不发**在途请求，也不补数据。
// - 恢复：立刻拉一次，然后按原间隔继续。
// - 卸载：一定要停，否则组件销毁后回调仍在跑。
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { phase, type MarketPhase } from './useMarketClock'

export type PollInterval = number | null | (() => number | null)

export interface PollOptions {
  /** 间隔毫秒；可传函数以便按行情状态动态调整；返回 null 表示暂停定时器。 */
  interval: PollInterval
  /** 定时器是递归 setTimeout 还是 setInterval。递归模式每次都重新排期，
   *  动态间隔场景必须用它（setInterval 无法改变周期）。 */
  mode?: 'timeout' | 'interval'
  /** 拉取失败是否要停止轮询（例如后端已下线，转为手动重试）。 */
  stopOnError?: boolean
  /** 启动时是否立刻拉第一次，默认 true。
   *
   *  只有「首屏已经自己加载过了、只想接着轮询」的页面才传 false，
   *  否则会与它自己的首载重复打一次接口。 */
  immediate?: boolean
}

export interface MarketPollOptions {
  open: number
  lunch: number
  closed: number | null
  stopOnError?: boolean
  immediate?: boolean
}

function usePollInternal(fn: () => unknown | Promise<unknown>, opts: PollOptions, marketAware: boolean) {
  const running = ref(false)
  let timer: ReturnType<typeof setTimeout> | null = null
  let disposed = false
  let inFlight = false
  let stopPhaseWatch: (() => void) | null = null

  const gap = (): number | null => {
    const raw = typeof opts.interval === 'function' ? opts.interval() : opts.interval
    if (raw == null || !Number.isFinite(raw) || raw <= 0) return null
    return raw
  }

  function clear() {
    if (timer !== null) {
      if (opts.mode === 'interval') clearInterval(timer as ReturnType<typeof setInterval>)
      else clearTimeout(timer)
      timer = null
    }
  }

  async function tick(allowPaused = false) {
    if (disposed || document.hidden || !running.value) return
    const ms = gap()
    // closed 且间隔为 null 时正常轮询不执行；仅首屏允许强制拉一次展示最后数据。
    if (ms === null && !allowPaused) {
      clear()
      return
    }
    // 在途守卫：接口慢时避免请求越叠越多，旧响应覆盖新数据。
    // 跳过时不 schedule：正在跑的那一轮结束时会自己续上。
    if (inFlight) return
    inFlight = true
    try {
      await fn()
    } catch {
      if (opts.stopOnError) {
        running.value = false
        clear()
        return
      }
    } finally {
      inFlight = false
    }
    schedule()
  }

  function schedule() {
    clear()
    if (disposed || document.hidden || !running.value) return
    const ms = gap()
    if (ms === null) return
    timer =
      opts.mode === 'interval'
        ? setInterval(tick, ms)
        : setTimeout(tick, ms)
  }

  /** 立即拉一次并重启排期（恢复可见/进入交易时段时用）。 */
  async function kick() {
    if (disposed || !running.value) return
    await tick()
  }

  function start() {
    if (disposed || running.value) return
    running.value = true
    // 首屏必须立刻拉一次，否则要空等一个完整间隔（past bug：indInterval 依赖首拉填的 market_status）。
    if (opts.immediate === false) {
      schedule()
      return
    }
    if (gap() === null) void tick(true)
    else void kick()
  }

  function stop() {
    running.value = false
    clear()
  }

  function onVisibility() {
    if (document.hidden) {
      clear()
      return
    }
    if (!running.value) return
    if (gap() === null) return
    void kick()
  }

  onMounted(() => {
    document.addEventListener('visibilitychange', onVisibility)
    start()
  })

  if (marketAware) {
    stopPhaseWatch = watch(phase, () => {
      if (disposed || !running.value) return
      clear()
      if (gap() === null) return
      void tick()
    })
  }

  onBeforeUnmount(() => {
    disposed = true
    clear()
    if (stopPhaseWatch) {
      stopPhaseWatch()
      stopPhaseWatch = null
    }
    document.removeEventListener('visibilitychange', onVisibility)
  })

  return { running, start, stop, kick, reschedule: schedule }
}

export function usePoll(fn: () => unknown | Promise<unknown>, opts: PollOptions) {
  return usePollInternal(fn, opts, false)
}

/**
 * 市场时段感知轮询：open / lunch / closed 各自指定间隔，closed 传 null 表示收盘停止轮询
 * （首屏仍会立即拉一次展示最后数据）。进入 open/lunch 自动立刻补一次并重排定时器；
 * 页面隐藏暂停、恢复可见且当前处于可轮询时段时补一次。
 */
export function useMarketPoll(fn: () => unknown | Promise<unknown>, opts: MarketPollOptions) {
  const interval = (): number | null => {
    const p: MarketPhase = phase.value
    if (p === 'open') return opts.open
    if (p === 'lunch') return opts.lunch
    return opts.closed
  }
  return usePollInternal(
    fn,
    {
      interval,
      mode: 'timeout',
      stopOnError: opts.stopOnError,
      immediate: opts.immediate,
    },
    true,
  )
}
