<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'

/** 按市值定面积的 treemap：方块严丝合缝拼满一块大矩形，颜色表示涨跌幅。
 *
 * 两个关键点（2026-11 修）：
 * 1. squarify 切带时，带厚度必须是 `行面积 / 短边`，不是「短边」本身。
 *    写反会让带内方块堆叠高度远超容器，后续股票被挤出、只剩十几个方块、
 *    覆盖率不到一半（用户反馈的「大片空白」就是这个）。修正后覆盖率恒为 100%。
 * 2. 312 只美股市值差上千倍，严格按市值面积时最小的方块不到 1px，根本看不见。
 *    这里先对市值开 0.55 次方压缩差距，再给每块保底 25% 的平均面积：
 *    排序仍严格按市值降序、刷新不重排，但小市值票也有可见方块。
 */
// 用宽松类型：两侧的 Quote 都是 interface，带索引签名的 Row 会让 TS 报不可赋值
type Row = any
const props = defineProps<{
  items: Row[]
  valueKey: string
  titleOf: (it: Row) => string
  /** 可选：传入后方块内的代码变成外部 K 线链接（新标签页打开）。 */
  hrefOf?: (it: Row) => string
}>()

const wrap = ref<HTMLElement | null>(null)
const size = ref({ w: 0, h: 0 })
let ro: ResizeObserver | null = null

onMounted(() => {
  if (!wrap.value) return
  const measure = () => {
    size.value = { w: wrap.value?.clientWidth || 0, h: wrap.value?.clientHeight || 0 }
  }
  measure()
  ro = new ResizeObserver(measure)
  ro.observe(wrap.value)
})
onBeforeUnmount(() => ro?.disconnect())

const num = (v: any): number => (typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : 0)
const fmtPct = (v: number | null): string =>
  v == null || Number.isNaN(v) ? '—' : `${v >= 0 ? '+' : ''}${v.toFixed(2)}%`
const tone = (v: number | null): string => (v == null ? '' : v >= 0 ? 'up' : 'down')

function colorOf(pct: number | null): string {
  if (pct == null || Number.isNaN(pct)) return 'var(--bg-soft, transparent)'
  const alpha = Math.min(0.55, 0.12 + Math.abs(pct) / 14).toFixed(2)
  const rgb = pct >= 0 ? '248,81,73' : '63,185,80' // 红涨绿跌，与全站一致
  return `rgba(${rgb}, ${alpha})`
}

// squarify 的「最坏长宽比」：越小说明这一行越接近正方形
function worstRatio(values: number[], side: number): number {
  const s = values.reduce((a, b) => a + b, 0)
  if (s <= 0 || side <= 0) return Infinity
  const side2 = side * side
  let worst = 0
  for (const v of values) {
    const a = v > 0 ? v : 1e-12
    worst = Math.max(worst, (side2 * a) / (s * s), (s * s) / (side2 * a))
  }
  return worst
}

interface Box { x: number; y: number; w: number; h: number; item: Row }

function squarify(items: Row[], x: number, y: number, w: number, h: number): Box[] {
  const n = items.length
  if (!n || w <= 0 || h <= 0) return []

  // 市值开方压缩 + 每块 25% 平均面积保底；仍严格保持市值顺序
  const total = w * h
  const minArea = (total / n) * 0.25
  const pooled = total - minArea * n
  const weights = items.map((it) => Math.pow(num(it[props.valueKey]), 0.55))
  const wsum = weights.reduce((a, b) => a + b, 0)
  const areas = weights.map((v) => minArea + (wsum > 0 ? (pooled * v) / wsum : pooled / n))

  const boxes: Box[] = []
  let i = 0, cx = x, cy = y, cw = w, ch = h
  while (i < items.length) {
    const side = Math.min(cw, ch)
    if (side <= 0) break
    // 贪心吞入下一个方块，直到加入它会让长宽比变差
    let row: number[] = []
    let best = Infinity
    for (let j = i; j < items.length; j++) {
      const trial = [...row, areas[j]]
      const wr = worstRatio(trial, side)
      if (wr <= best) { row = trial; best = wr } else break
    }
    if (!row.length) row = [areas[i]]

    const rowArea = row.reduce((a, b) => a + b, 0)
    if (cw >= ch) {
      // 宽区域：左侧切出一条竖带。带厚度 = 行面积 / 高（关键，不能写成 side）
      const colW = rowArea / ch
      let yy = cy
      for (let k = 0; k < row.length; k++) {
        const hh = row[k] / colW
        boxes.push({ x: cx, y: yy, w: colW, h: hh, item: items[i + k] })
        yy += hh
      }
      cx += colW; cw -= colW
    } else {
      // 高区域：顶部切出一条横带。带厚度 = 行面积 / 宽
      const rowH = rowArea / cw
      let xx = cx
      for (let k = 0; k < row.length; k++) {
        const ww = row[k] / rowH
        boxes.push({ x: xx, y: cy, w: ww, h: rowH, item: items[i + k] })
        xx += ww
      }
      cy += rowH; ch -= rowH
    }
    i += row.length
  }
  return boxes
}

// 市值降序 + code 兜底：与上游返回顺序无关，刷新不会重排
const ordered = computed(() => [...props.items].sort((a, b) =>
  num(b[props.valueKey]) - num(a[props.valueKey]) ||
  String(a.code).localeCompare(String(b.code)),
))
const boxes = computed(() => squarify(ordered.value, 0, 0, size.value.w, size.value.h))

function styleOf(b: Box): Record<string, string> {
  const { w, h } = size.value
  return {
    left: `${((b.x / w) * 100).toFixed(3)}%`,
    top: `${((b.y / h) * 100).toFixed(3)}%`,
    width: `${((b.w / w) * 100).toFixed(3)}%`,
    height: `${((b.h / h) * 100).toFixed(3)}%`,
    background: colorOf(b.item.pct),
  }
}
// 保底后最小边约 20px，阈值放宽让中小市值票也能看到代码
const showCode = (b: Box): boolean => b.w >= 30 && b.h >= 16
const showPct = (b: Box): boolean => b.w >= 52 && b.h >= 32
const fontSize = (b: Box): string => (b.w >= 100 && b.h >= 64 ? '13px' : '9px')
</script>

<template>
  <div ref="wrap" class="tm-wrap">
    <div
      v-for="b in boxes"
      :key="b.item.code"
      class="tm-tile"
      :style="styleOf(b)"
      :title="titleOf(b.item)"
    >
      <a
        v-if="showCode(b) && hrefOf"
        class="tm-code tm-link"
        :href="hrefOf(b.item.code)"
        target="_blank"
        rel="noopener noreferrer"
        :style="{ fontSize: fontSize(b) }"
      >{{ b.item.code }}</a>
      <span v-else-if="showCode(b)" class="tm-code" :style="{ fontSize: fontSize(b) }">{{ b.item.code }}</span>
      <span v-if="showPct(b)" class="tm-pct" :class="tone(b.item.pct)" :style="{ fontSize: fontSize(b) }">
        {{ fmtPct(b.item.pct) }}
      </span>
    </div>
    <div v-if="!boxes.length" class="tm-empty">暂无行情</div>
  </div>
</template>

<style scoped>
.tm-wrap {
  position: relative; width: 100%; height: 440px; overflow: hidden;
  border: 1px solid var(--border); border-radius: 8px;
  background: var(--bg-soft, transparent);
}
.tm-tile {
  position: absolute; box-sizing: border-box;
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 1px;
  border: 1px solid var(--bg, #0d1117);
  overflow: hidden; cursor: default;
}
.tm-tile:hover { outline: 1px solid var(--text, #fff); outline-offset: -1px; z-index: 1; }
.tm-code { font-family: ui-monospace, monospace; font-weight: 700; line-height: 1.15; white-space: nowrap; }
.tm-link { color: inherit; text-decoration: none; }
.tm-link:hover { color: var(--accent, #58a6ff); text-decoration: underline; }
.tm-pct { font-variant-numeric: tabular-nums; line-height: 1.15; white-space: nowrap; }
.tm-empty { display: grid; place-items: center; width: 100%; height: 100%; font-size: 12px; color: var(--text-dim); }
.up { color: var(--up, #f85149); }
.down { color: var(--down, #3fb950); }
@media (max-width: 768px) { .tm-wrap { height: 320px; } }
</style>
