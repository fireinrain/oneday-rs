// 「后到的旧请求不能覆盖新结果」的守卫。
//
// 典型场景：复盘页快速连点日期选择器，`overview(0910)` 比 `overview(0915)`
// 慢，于是**先发的请求后到，把新日期的数据覆盖成旧日期的**——
// 页面显示的是 A 日期的内容，标题却写着 B 日期，很难被发现。
//
// 用法：
//   const latest = useLatest()
//   async function load(date: string) {
//     const t = latest.begin()          // 拿到本次的票号
//     const r = await api.overview(date)
//     if (!latest.isCurrent(t)) return  // 期间又有新请求了，丢弃本次结果
//     overview.value = r
//   }
//
// 关键点：**必须先判 `isCurrent` 再写 ref**。只在 await 之后判断是不够的，
// 多个 await 之间也可能被插队。
import { onBeforeUnmount } from 'vue'

export function useLatest() {
  let seq = 0
  let disposed = false

  /** 标记一次新请求开始，返回它的票号。 */
  function begin() {
    seq += 1
    return seq
  }

  /** 该票号是否仍是最新的一次请求。 */
  function isCurrent(ticket: number) {
    return !disposed && ticket === seq
  }

  /** 作废所有在飞请求（如组件卸载、切页）。 */
  function cancel() {
    seq += 1
  }

  onBeforeUnmount(cancel)

  return { begin, isCurrent, cancel }
}
