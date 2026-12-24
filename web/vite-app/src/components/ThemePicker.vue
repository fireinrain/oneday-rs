<script setup lang="ts">
/**
 * 配色主题选择器：一个触发按钮 + 弹出菜单，列出全部主题（含色块预览）。
 * 桌面侧栏 / 移动顶栏 / 移动抽屉三处复用同一个组件，切换入口保持一致。
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useTheme, type Mode, type ThemeMeta } from '../theme'

const props = withDefaults(defineProps<{ compact?: boolean; up?: boolean }>(), { compact: false, up: true })

const { mode, themes, setTheme } = useTheme()
const open = ref(false)
const root = ref<HTMLElement | null>(null)
const current = computed(() => themes.find((t) => t.id === mode.value) ?? themes[0])

function pick(id: Mode) {
  setTheme(id)
  open.value = false
}

/** 菜单项 tooltip：展示该主题的 6 角色设计规范与用途/特点 */
function briefOf(t: ThemeMeta) {
  const [bg, card, soft, brand, heading, border] = t.brief.roles
  return [
    `${t.label} · ${t.brief.use}`,
    `页面背景 ${bg}　卡片背景 ${card}　次级背景 ${soft}`,
    `品牌主色 ${brand}　标题文字 ${heading}　边框 ${border}`,
    `特点：${t.brief.feature}`,
  ].join('\n')
}

function onDocClick(e: MouseEvent) {
  if (open.value && root.value && !root.value.contains(e.target as Node)) open.value = false
}
onMounted(() => document.addEventListener('click', onDocClick))
onBeforeUnmount(() => document.removeEventListener('click', onDocClick))
</script>

<template>
  <div ref="root" class="theme-picker">
    <button
      class="ghost theme-trigger"
      :class="{ compact }"
      @click.stop="open = !open"
      :title="'切换配色 · 当前：' + current.label"
      :aria-label="'切换配色，当前：' + current.label"
    >
      <span class="theme-dot" :class="{ 'dot-lg': compact }" :style="{ background: current.swatch[0] }" />
      <template v-if="!compact">
        <span class="theme-trigger-label">{{ current.label }}</span>
        <span class="theme-caret">{{ up ? '▴' : '▾' }}</span>
      </template>
    </button>
    <div v-if="open" class="theme-menu" :class="{ down: !up }" @click.stop>
      <div class="theme-menu-title">切换配色</div>
      <button
        v-for="t in themes"
        :key="t.id"
        class="theme-item"
        :class="{ active: t.id === mode }"
        :title="briefOf(t)"
        @click="pick(t.id)"
      >
        <span class="theme-swatch">
          <i :style="{ background: t.swatch[0] }" />
          <i :style="{ background: t.swatch[1] }" />
          <i :style="{ background: t.swatch[2] }" />
        </span>
        <span class="theme-name">{{ t.label }}</span>
        <span v-if="t.id === mode" class="theme-check">✓</span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.theme-picker {
  position: relative;
  display: inline-flex;
}
.theme-trigger {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  white-space: nowrap;
  font-size: 12px;
}
.theme-trigger.compact {
  gap: 4px;
}
.theme-dot {
  width: 10px;
  height: 10px;
  border-radius: 50%;
  border: 1px solid var(--border, #30363d);
  flex: 0 0 auto;
}
/* 紧凑模式只显示主题色圆点，和侧栏左右的单图标按钮视觉一致 */
.theme-dot.dot-lg {
  width: 14px;
  height: 14px;
}
.theme-caret {
  font-size: 9px;
  opacity: 0.7;
}
.theme-menu {
  position: absolute;
  bottom: calc(100% + 6px);
  left: -6px;
  right: auto;
  z-index: 1100;
  width: 190px;
  background: var(--panel, #161b22);
  border: 1px solid var(--border, #30363d);
  border-radius: 10px;
  padding: 6px;
  box-shadow: 0 -8px 28px rgba(0, 0, 0, 0.35);
}
/* 移动顶栏在屏幕顶部且贴右边缘：向上会溢出，故向下展开并右对齐避免超出屏幕右侧 */
.theme-menu.down {
  top: calc(100% + 6px);
  bottom: auto;
  left: auto;
  right: 0;
  box-shadow: 0 8px 28px rgba(0, 0, 0, 0.35);
}
.theme-menu-title {
  font-size: 11px;
  color: var(--text-dim, #8b949e);
  padding: 4px 8px 6px;
}
.theme-item {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 7px 8px;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: var(--text, #e6edf3);
  font-size: 12px;
  cursor: pointer;
  text-align: left;
}
.theme-item:hover {
  background: var(--panel-2, #21262d);
}
.theme-item.active {
  background: color-mix(in srgb, var(--accent, #58a6ff) 14%, transparent);
}
.theme-swatch {
  display: inline-flex;
  flex: 0 0 auto;
  border-radius: 4px;
  overflow: hidden;
  border: 1px solid var(--border, #30363d);
}
.theme-swatch i {
  width: 11px;
  height: 16px;
  display: block;
}
.theme-name {
  flex: 1 1 auto;
}
.theme-check {
  color: var(--accent, #58a6ff);
  font-weight: bold;
}
</style>
