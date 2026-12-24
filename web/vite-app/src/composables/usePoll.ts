// 轮询治理：页面不可见时自动停，恢复可见时立刻补一次。
//
// 为什么值得抽一个 composable：Review/Watchlist/HotRank/FundFlow 四个页面
// 各自手写 `visibilitychange` 会抄出四份、且必然漏掉某一份——后台标签页
// 里继续 5s 一次地打接口，纯粹在烧用户的电和服务器的 CPU。
//
// 语义（与 Live.vue 原有行为保持一致）：
// - 启动：**立刻拉第一次**，然后按间隔继续。
// - 隐藏：停掉定时器；**不发**在途请求，也不补数据。
// - 恢复：立刻拉一次，然后按原间隔继续。
// - 卸载：一定要停，否则组件销毁后回调仍在跑（会打到已卸载的 ref 上）。
import { onBeforeUnmount, onMounted, ref } from 'vue'

export interface PollOptions {
  /** 间隔毫秒；可传函数以便按市场状态动态调整（返回新的间隔）。 */
  interval: number | (() => number)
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

export function usePoll(fn: () => unknown | Promise<unknown>, opts: PollOptions) {
  const running = ref(false)
  let timer: ReturnType<typeof setTimeout> | null = null
  let disposed = false
  let inFlight = false

  const gap = () => (typeof opts.interval === 'function' ? opts.interval() : opts.interval)

  function clear() {
    if (timer !== null) {
      if (opts.mode === 'interval') clearInterval(timer as ReturnType<typeof setInterval>)
      else clearTimeout(timer)
      timer = null
    }
  }

  async function tick() {
    if (disposed || document.hidden || !running.value) return
    // 在途守卫。`interval` 模式下 setInterval 不管上一轮有没有回来就继续响，
    // 接口一慢（自选行情 5s 轮询碰上腾讯超时就是 20s）就会越叠越多，
    // 旧响应晚到还会覆盖新数据。`kick()`（恢复可见）也可能撞上在途的那一轮。
    // 跳过时**不** schedule：正在跑的那一轮结束时会自己续上，链子不会断。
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
    timer =
      opts.mode === 'interval'
        ? setInterval(tick, gap())
        : setTimeout(tick, gap())
  }

  /** 立即拉一次并重启排期（恢复可见时用）。 */
  async function kick() {
    if (disposed || !running.value) return
    await tick()
  }

  function start() {
    if (disposed || running.value) return
    running.value = true
    // 必须立刻拉第一次：只 schedule() 的话首屏要空等一个完整间隔，
    // 而 Review 的间隔是 indInterval()——它依赖 loadIndices 自己填的
    // market_status，首次调用时 indMinute 还是 null → 返回 60s，
    // 于是指数面板整整 60 秒空白（曾经真的发生过）。
    if (opts.immediate === false) schedule()
    else void kick()
  }

  function stop() {
    running.value = false
    clear()
  }

  function onVisibility() {
    if (document.hidden) clear()
    else if (running.value) kick()
  }

  onMounted(() => {
    document.addEventListener('visibilitychange', onVisibility)
    start()
  })

  onBeforeUnmount(() => {
    disposed = true
    clear()
    document.removeEventListener('visibilitychange', onVisibility)
  })

  return { running, start, stop, kick, reschedule: schedule }
}
