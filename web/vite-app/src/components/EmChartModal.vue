<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useTheme } from '../theme'
import { eastmoneyMarket, type KlineKind } from '../utils/emMarket'
import { openLocalKline } from '../klineSwitch'

const props = withDefaults(defineProps<{
  code: string
  name?: string
  market?: string | number
  show?: boolean
  wide?: boolean
  /** 切换回自绘日K时使用；指数调用方应显式传入 */
  kind?: KlineKind
}>(), {
  show: true,
  wide: false,
})

const emit = defineEmits<{ close: [] }>()
const { isDark } = useTheme()

function srcOf(code: string, market?: string | number): string {
  const m = eastmoneyMarket(code, market, props.kind)
  return `https://quote.eastmoney.com/basic/h5chart-iframe.html?code=${code}&market=${m}`
}

/** 切换到自绘日K：先关闭自己，再由全局 Host 打开本地弹窗。 */
function switchToLocal() {
  emit('close')
  openLocalKline({ code: props.code, name: props.name, kind: props.kind, wide: props.wide })
}

// iframe LRU 缓存：关闭弹窗不销毁 iframe，只隐藏；同一标的再次打开直接复用，
// 避免频繁向东财发起全新嵌入页加载触发滑动验证。上限 4 个，超出淘汰最旧。
//
// 缓存有一个副作用必须兜住：东财页是「一次加载、后续只轮询报价」的结构，
// 若首次加载时 push2 实时报价接口不可用（实测会返回 ERR_EMPTY_RESPONSE，
// 页面头部全是 ----、图表根本不绘制），这个坏页面会被缓存一直留着，之后
// 再打开同一只票也永远空白——而刷新整个页面 / 换一只没缓存过的票却是好的。
// 所以这里给每条缓存记 openedAt：复用一个超过 RELOAD_AFTER_MS 的页面时重建一次
// iframe（gen+1 换 key，顺带关掉旧的 SSE 连接），并额外提供手动「刷新」。
const MAX_CACHE = 4
const RELOAD_AFTER_MS = 10 * 60 * 1000
interface CacheEntry { key: string; src: string; code: string; name: string; gen: number; openedAt: number }
const cache = ref<CacheEntry[]>([])
const activeKey = ref('')

function touch(key: string): void {
  const idx = cache.value.findIndex((e) => e.key === key)
  if (idx < 0) return
  const [entry] = cache.value.splice(idx, 1)
  cache.value.push(entry)
}

function ensureCurrent(): void {
  const code = (props.code || '').trim()
  if (!code) {
    activeKey.value = ''
    return
  }
  const m = eastmoneyMarket(code, props.market, props.kind)
  const key = `${m}:${code}`
  const src = srcOf(code, props.market)
  const name = props.name || code
  const idx = cache.value.findIndex((e) => e.key === key)
  if (idx >= 0) {
    const old = cache.value[idx]
    const stale = Date.now() - old.openedAt > RELOAD_AFTER_MS
    cache.value[idx] = stale
      ? { ...old, name, gen: old.gen + 1, openedAt: Date.now() }
      : { ...old, name }
    touch(key)
  } else {
    cache.value.push({ key, src, code, name, gen: 0, openedAt: Date.now() })
    while (cache.value.length > MAX_CACHE) cache.value.shift()
  }
  activeKey.value = key
}

/** 手动重载当前 iframe：东财首次加载失败（头部全 ----、无图表）时点一下即可恢复 */
function reload(): void {
  const idx = cache.value.findIndex((e) => e.key === activeKey.value)
  if (idx < 0) return
  const old = cache.value[idx]
  cache.value[idx] = { ...old, gen: old.gen + 1, openedAt: Date.now() }
}

watch(() => [props.code, props.market, props.name, props.show] as const, () => {
  if (props.show) ensureCurrent()
}, { immediate: true })

const active = computed(() => cache.value.find((e) => e.key === activeKey.value))
const visible = computed(() => props.show && !!active.value)

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && visible.value) emit('close')
}
onMounted(() => window.addEventListener('keydown', onKey))
onUnmounted(() => window.removeEventListener('keydown', onKey))
</script>

<template>
  <div class="kline-modal" v-show="visible" @click.self="emit('close')">
    <div class="kline-box em-chart-box" :class="{ wide }">
      <div class="em-chart-head">
        <h3>
          {{ active?.name || active?.code || code }} <span class="muted">{{ active?.code || code }}</span>
          <span class="muted em-chart-tip">东方财富行情（分时/日周月K）</span>
        </h3>
        <div class="em-chart-actions">
          <button class="ghost" title="东财页面偶发加载失败（数据全为 -），点此重新加载" @click="reload">刷新</button>
          <button class="ghost" title="切换到自绘日K弹窗" @click="switchToLocal">本地K</button>
          <button class="ghost" @click="emit('close')">关闭</button>
        </div>
      </div>
      <div class="em-chart-frame-wrap">
        <iframe
          v-for="entry in cache"
          :key="`${entry.key}#${entry.gen}`"
          v-show="entry.key === activeKey"
          :src="entry.src"
          frameborder="0"
          :class="{ 'em-invert': isDark }"
          class="em-chart-iframe"
          :title="`${entry.name} 东方财富K线图`"
          referrerpolicy="strict-origin-when-cross-origin"
          loading="eager"
        />
      </div>
    </div>
  </div>
</template>

<style scoped>
.em-chart-box {
  width: min(1180px, 96vw);
}
.em-chart-box.wide {
  width: min(1320px, 96vw);
}
.em-chart-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 14px;
}
.em-chart-head h3 {
  margin: 0;
  font-size: 16px;
}
.em-chart-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}
.em-chart-tip {
  font-size: 12px;
  margin-left: 8px;
}
.em-chart-frame-wrap {
  position: relative;
  width: 100%;
  height: 560px;
}
.em-chart-iframe {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  border: 1px solid var(--border, #30363d);
  border-radius: 8px;
  background: #fff;
}
.em-chart-iframe.em-invert {
  filter: invert(1) hue-rotate(180deg);
}
</style>