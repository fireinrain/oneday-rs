<script setup lang="ts">
// 自绘日K / 东财 iframe 的切换宿主：全局只挂一次（App.vue），
// 任一弹窗点「切换」后由这里渲染另一种。
import EmChartModal from './EmChartModal.vue'
import KlineModal from './KlineModal.vue'
import { closeKlineSwitch, klineSwitch } from '../klineSwitch'
</script>

<template>
  <KlineModal
    v-if="klineSwitch.open && klineSwitch.mode === 'local'"
    :code="klineSwitch.code"
    :name="klineSwitch.name"
    :market="klineSwitch.market"
    :kind="klineSwitch.kind"
    :start="klineSwitch.start"
    :end="klineSwitch.end"
    :wide="klineSwitch.wide"
    @close="closeKlineSwitch"
  />
  <EmChartModal
    v-else-if="klineSwitch.open"
    :code="klineSwitch.code"
    :name="klineSwitch.name"
    :market="klineSwitch.market"
    :kind="klineSwitch.kind"
    :wide="klineSwitch.wide"
    @close="closeKlineSwitch"
  />
</template>
