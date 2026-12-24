// 行情明细表的三态排序：未排序 → 逆向(desc) → 正向(asc) → 取消(恢复接口原序)。
//
// 两个场景共用：美股观察 / 加密观察的热股明细。表头与右上角按钮共用同一份状态，
// 点哪一处都会同步另一处，避免「按钮显示按市值、表头箭头却在成交额上」这种分叉。
//
// 三条口径：
// 1. 首次点击为**降序**：沿用原来「按成交额 / 按市值」按钮点一次就是降序的语义，
//    用户第一次点不会看到和自己预期相反的顺序；再点一次转升序，第三次取消。
// 2. 取消 = `sortKey` 置空，直接返回接口数组的原始顺序（美股后端按成交额降序、
//    加密后端按市值降序），按钮 / 表头都不高亮。不是「回到某个固定排序字段」。
// 3. 空值（行情缺失、字段为 null 或 NaN）永远排末尾，不随升降序翻转；相同值保持
//    接口原序（Array.prototype.sort 稳定），15s 轮询刷新时不会无故跳行。
import { computed, ref } from 'vue'

export type QuoteSortKey = 'price' | 'change' | 'pct' | 'amount' | 'market_cap'
export type QuoteSortDir = 'desc' | 'asc'

export const SORT_TIP = '点击排序：降序 → 升序 → 取消（空值始终排末尾）'

export function useQuoteSort<T>(
  items: () => readonly T[],
  valueOf: (item: T, key: QuoteSortKey) => number | null | undefined,
) {
  const sortKey = ref<QuoteSortKey | ''>('')
  const sortDir = ref<QuoteSortDir>('desc')

  function toggleSort(k: QuoteSortKey) {
    if (sortKey.value !== k) {
      sortKey.value = k
      sortDir.value = 'desc'
      return
    }
    if (sortDir.value === 'desc') {
      sortDir.value = 'asc'
      return
    }
    // 已是升序 → 取消，恢复接口默认顺序
    sortKey.value = ''
    sortDir.value = 'desc'
  }

  function clearSort() {
    sortKey.value = ''
    sortDir.value = 'desc'
  }

  function arrow(k: QuoteSortKey): string {
    return sortKey.value !== k ? '' : sortDir.value === 'desc' ? ' ▼' : ' ▲'
  }

  const sorted = computed(() => {
    const base = items()
    const k = sortKey.value
    if (!k) return [...base]
    const sign = sortDir.value === 'desc' ? -1 : 1
    return [...base].sort((a, b) => {
      const va = valueOf(a, k)
      const vb = valueOf(b, k)
      const na = va == null || Number.isNaN(va)
      const nb = vb == null || Number.isNaN(vb)
      if (na && nb) return 0
      if (na) return 1
      if (nb) return -1
      return va! < vb! ? -sign : va! > vb! ? sign : 0
    })
  })

  return { sortKey, sortDir, toggleSort, clearSort, arrow, sorted }
}
