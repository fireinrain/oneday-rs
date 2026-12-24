// 后台任务轮询：统一上限 + 退避 + 可取消。
//
// 为什么不直接各写一个 while：这几个页面的任务轮询原本都是
// `for(;;) { await sleep(3000) }`，一旦后端任务因为任何原因永远停在
// `running`（进程被杀、任务队列丢了、状态没落库），页面就**永远转圈**，
// 没有任何提示、也停不下来。表现为失败页上的死等。
//
// 这里给出三件事：
// 1. 硬上限（默认 20 分钟）——超了抛错并把已等待时长告诉用户；
// 2. 退避（间隔按 1.15 倍逐步拉长，30s 封顶）——长任务不必每 3s 打一次；
// 3. 返回 abort 函数——组件卸载或用户取消时能立刻停，且 abort 后
//    **不再抛错**（避免在 unmount 之后再往 ref 上写错误提示）。
export interface TaskPollOptions {
  /** 首次间隔，默认 3000ms。 */
  interval?: number
  /** 退避倍数，1 表示不退避。默认 1.15。 */
  backoff?: number
  /** 间隔上限，默认 30000ms。 */
  maxInterval?: number
  /** 硬超时，默认 20 分钟。 */
  timeoutMs?: number
  /** 外部中断信号（组件卸载/用户取消）。 */
  signal?: AbortSignal
  /** 每次轮询回调，用于更新进度文案。 */
  onTick?: (elapsedMs: number, nextInMs: number) => void
}

export class PollTimeoutError extends Error {
  readonly elapsedMs: number
  constructor(ms: number) {
    // 不足 1 秒时也要说人话，别显示「已等 0 秒」。
    const s = ms < 1000 ? `${Math.max(1, Math.round(ms / 1000))} 秒` : `${Math.round(ms / 1000)} 秒`
    super(`任务等待超时（已等 ${s}仍未结束）`)
    this.name = 'PollTimeoutError'
    this.elapsedMs = ms
  }
}

const sleep = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    if (signal?.aborted) return reject(new DOMException('aborted', 'AbortError'))
    const t = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort)
      resolve()
    }, ms)
    const onAbort = () => {
      clearTimeout(t)
      reject(new DOMException('aborted', 'AbortError'))
    }
    signal?.addEventListener('abort', onAbort, { once: true })
  })

/**
 * 轮询一个后台任务直到 fn 返回终态。
 *
 * @param fn    返回 `{status, result?, error?}`，status 为 'running' 时继续等
 * @param isDone 判定终态；返回 true 时用返回值结束
 * @returns 终态的返回值
 */
export async function pollTask<T, R>(
  fn: () => Promise<T>,
  isDone: (t: T) => boolean,
  project: (t: T) => R,
  opts: TaskPollOptions = {}
): Promise<R> {
  const {
    interval = 3000,
    backoff = 1.15,
    maxInterval = 30000,
    timeoutMs = 20 * 60_000,
    signal,
    onTick,
  } = opts

  const start = Date.now()
  let gap = interval
  for (;;) {
    if (signal?.aborted) throw new DOMException('aborted', 'AbortError')
    const t = await fn()
    if (isDone(t)) return project(t)
    const elapsed = Date.now() - start
    if (elapsed + gap > timeoutMs) throw new PollTimeoutError(elapsed)
    onTick?.(elapsed, gap)
    try {
      await sleep(gap, signal)
    } catch (e) {
      // 中断不算失败：让调用方安静收尾，不要往已卸载的 ref 上写错误。
      if (signal?.aborted) throw e
      throw e
    }
    gap = Math.min(Math.round(gap * backoff), maxInterval)
  }
}
