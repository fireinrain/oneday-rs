<script setup lang="ts">
import { ref } from 'vue'

const src = 'https://52etf.site/'
const loading = ref(true)
</script>

<template>
  <div class="cloud-page">
    <div class="cloud-frame">
      <div v-if="loading" class="empty"><span class="spin" />云图加载中…</div>
      <div class="site-mask" />
      <div class="promo-mask" />
      <iframe
        :src="src"
        title="大盘云图 · A股热力图"
        allow="clipboard-read; clipboard-write; fullscreen"
        allowfullscreen
        @load="loading = false"
      />
    </div>
  </div>
</template>

<style scoped>
.cloud-page {
  height: 100%;
  min-height: 100vh;
}
.cloud-frame {
  position: relative;
  height: 100%;
  min-height: 100vh;
}
.cloud-frame iframe {
  width: 100%;
  height: 100%;
  border: 0;
  border-radius: 0;
  background: #fff;
  display: block;
}
/* 遮住 iframe 内站点左上角的「收藏网址/52ETF.site」元素（跨域无法直接删除，同色遮盖） */
.site-mask {
  position: absolute;
  top: 0;
  left: calc(155px + 0.5em);
  width: 115px;
  height: 56px;
  background: #363a46;
  z-index: 2;
  pointer-events: none;
}
/* 遮住 iframe 内站点左侧栏的「万0.85免五开户」推广链接（同色遮盖；实测坐标 x20 y523 117x26 @1440x900） */
.promo-mask {
  position: absolute;
  top: calc(520px - 1em);
  left: 20px;
  width: 117px;
  height: 26px;
  background: #232324;
  z-index: 2;
  pointer-events: none;
}
.empty {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  z-index: 1;
}
</style>