<script setup lang="ts">
// 按需引入：全量 `import * as echarts` 会把整个 ECharts（gzip ~344kB）塞进
// 首屏 chunk，而实际只用得到 6 种 series 和 8 个组件。
// 实际用到的（grep 全部 views/components 得出，勿随手加）：
//   series: line / bar / scatter / candlestick / pie / heatmap
//   组件:   TitleComponent TooltipComponent LegendComponent GridComponent
//           DataZoomComponent MarkAreaComponent MarkLineComponent
//           MarkPointComponent VisualMapComponent AxisPointerComponent
// 缺哪个表现就是「图不显示」，改这里前先 grep option 里有没有用到。
import * as echarts from 'echarts/core'
import { BarChart, CandlestickChart, HeatmapChart, LineChart, PieChart, ScatterChart } from 'echarts/charts'
import {
  AxisPointerComponent,
  DataZoomComponent,
  GridComponent,
  LegendComponent,
  MarkAreaComponent,
  MarkLineComponent,
  MarkPointComponent,
  TitleComponent,
  TooltipComponent,
  VisualMapComponent,
} from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import { LabelLayout, UniversalTransition } from 'echarts/features'
import { onBeforeUnmount, onMounted, ref, watch, shallowRef } from 'vue'
import { echartsBaseOf, useTheme } from '../theme'

echarts.use([
  BarChart, CandlestickChart, HeatmapChart, LineChart, PieChart, ScatterChart,
  AxisPointerComponent, DataZoomComponent, GridComponent, LegendComponent,
  MarkAreaComponent, MarkLineComponent, MarkPointComponent, TitleComponent,
  TooltipComponent, VisualMapComponent,
  LabelLayout, UniversalTransition,
  CanvasRenderer,
])

const props = defineProps<{ option: any; height?: string }>()
const emit = defineEmits<{ (e: 'click', params: any): void; (e: 'chart-ready', chart: any): void }>()
const el = ref<HTMLElement | null>(null)
const chart = shallowRef<echarts.ECharts | null>(null)
const { mode } = useTheme()

function render() {
  if (!el.value) return
  if (!chart.value) {
    chart.value = echarts.init(el.value, echartsBaseOf(mode.value), { renderer: 'canvas' })
    chart.value.on('click', (params: any) => emit('click', params))
    emit('chart-ready', chart.value)
  }
  chart.value.setOption(props.option, true)
}

function resize() {
  chart.value?.resize()
}

function remount() {
  if (!el.value) return
  if (chart.value) {
    chart.value.dispose()
    chart.value = null
  }
  render()
}

onMounted(() => {
  render()
  window.addEventListener('resize', resize)
})

watch(() => props.option, render, { deep: true })
watch(mode, remount)

onBeforeUnmount(() => {
  window.removeEventListener('resize', resize)
  chart.value?.dispose()
})
</script>

<template>
  <div ref="el" class="chart" :style="height ? { height } : {}" />
</template>