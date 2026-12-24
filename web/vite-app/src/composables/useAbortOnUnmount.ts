// 组件卸载时中断在飞的后台任务轮询。
//
// 背景：Game / Backtest / Track / Picker 四处都是「提交任务 → pollTask 轮询到
// 终态」。`pollTask` 本身就支持 `signal`，但**没有任何一个组件在卸载时 abort**：
//
// - 离开页面后轮询仍继续，每 3~30s 打一次接口，直到任务自己结束或 20 分钟超时；
// - 卸载后 `err.value` / `loading.value` 这些 ref 已无人渲染，往里写是纯浪费；
// - 连续切页会叠加多个轮询，最坏同时挂着 4 条。
//
// 为什么抽成 composable 而不是每个组件写一遍 `onUnmounted`：
// 这个坑我这次是在 4 个文件里同时发现的，说明它是被**复制**出来的，
// 复制出来的东西会继续被复制。抽一个 `make()` 出来，漏写就没有地方可漏。
//
// 注意区分两类中断，语义不同、都不要当失败：
//   - **被取代**：用户又点了一次/换了筛选条件，用序号守卫识别，不报错；
//   - **被卸载**：组件已经没了，用 `e.name === 'AbortError'` 识别，安静收尾。
// 只有「既没被取代、也不是 abort」才是真错误，要写 `err.value`。
import { onUnmounted } from 'vue'

export interface AbortRegistry {
  /** 新建一个受管的 AbortController（卸载时会被 abort）。 */
  make(): AbortController
  /** 轮询结束/取代表项后释放，避免 Set 持有已完成任务。 */
  release(ac: AbortController): void
  /** 手动中断全部（供「取消」按钮用）。 */
  abortAll(): void
  /** 当前在飞数量，仅用于调试与测试。 */
  size(): number
}

export function useAbortOnUnmount(): AbortRegistry {
  const live = new Set<AbortController>()

  function make(): AbortController {
    const ac = new AbortController()
    live.add(ac)
    return ac
  }

  function release(ac: AbortController): void {
    live.delete(ac)
  }

  function abortAll(): void {
    for (const ac of live) ac.abort()
    live.clear()
  }

  onUnmounted(abortAll)
  return { make, release, abortAll, size: () => live.size }
}
