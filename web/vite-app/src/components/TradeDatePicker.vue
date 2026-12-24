<script setup lang="ts">
import { ref, computed, onMounted, onUnmounted } from 'vue'

const props = withDefaults(defineProps<{
  modelValue: string
  dates: string[]
  latest?: boolean
  /** 弹窗从哪里展开：默认左对齐，放页面右侧时用 right 免得溢出容器 */
  align?: 'left' | 'right'
}>(), { latest: false, align: 'left' })

const emit = defineEmits<{
  (e: 'update:modelValue', v: string): void
  (e: 'change'): void
}>()

const showCal = ref(false)
const inputVal = ref('')
const viewDate = ref(new Date())
const calRef = ref<HTMLElement | null>(null)

// 指定日期所在月
const viewYear = ref(viewDate.value.getFullYear())
const viewMonth = ref(viewDate.value.getMonth()) // 0-11

// 最新交易日
const latestDate = computed(() => {
  if (!props.dates.length) return ''
  return [...props.dates].reverse()[0]
})

// 当前选中日期显示 YYYY-MM-DD
const displayDate = computed(() => {
  const d = props.modelValue
  if (!d || d.length < 8) return ''
  return `${d.slice(0,4)}-${d.slice(4,6)}-${d.slice(6,8)}`
})

// 初始化 viewDate 为最新交易日或今天
onMounted(() => {
  if (latestDate.value) {
    viewYear.value = Number(latestDate.value.slice(0,4))
    viewMonth.value = Number(latestDate.value.slice(4,6)) - 1
  }
  viewDate.value = new Date(viewYear.value, viewMonth.value, 1)
})

// 生成当月日历（6周×7天）
const calGrid = computed(() => {
  const first = new Date(viewYear.value, viewMonth.value, 1)
  const startDay = first.getDay() === 0 ? 6 : first.getDay() - 1 // 周一起始偏移
  const daysInMonth = new Date(viewYear.value, viewMonth.value + 1, 0).getDate()

  const cells: { date: string; day: number; inMonth: boolean; isToday: boolean }[] = []

  // 填充上月占位
  const prevMonthDays = new Date(viewYear.value, viewMonth.value, 0).getDate()
  for (let i = 0; i < startDay; i++) {
    const d = prevMonthDays - startDay + i + 1
    const date = formatDate(viewYear.value, viewMonth.value, d)
    cells.push({ date, day: d, inMonth: false, isToday: false })
  }

  // 本月天数
  const today = new Date()
  for (let d = 1; d <= daysInMonth; d++) {
    const date = formatDate(viewYear.value, viewMonth.value, d)
    const isToday =
      today.getFullYear() === viewYear.value &&
      today.getMonth() === viewMonth.value &&
      today.getDate() === d
    cells.push({ date, day: d, inMonth: true, isToday })
  }

  // 填充下月占位（补到42格）
  const remain = 42 - cells.length
  for (let d = 1; d <= remain; d++) {
    const date = formatDate(viewYear.value, viewMonth.value + 1, d)
    cells.push({ date, day: d, inMonth: false, isToday: false })
  }

  return cells
})

function formatDate(year: number, month: number, day: number): string {
  // month 可能越界，用 Date 自动处理
  const d = new Date(year, month, day)
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, '0')
  const dd = String(d.getDate()).padStart(2, '0')
  return `${y}${m}${dd}`
}

function isTrading(date: string) {
  return props.dates.length === 0 || props.dates.includes(date)
}

// 吸附到最近交易日；无交易日列表时原样返回
function snapToTrading(date: string): string | null {
  if (!props.dates.length) return date
  if (isTrading(date)) return date
  // 找最近的交易日（正序）
  let best = props.dates[0]
  const target = Number(date)
  for (const d of props.dates) {
    if (Math.abs(Number(d) - target) < Math.abs(Number(best) - target)) {
      best = d
    }
  }
  return best
}

function prevMonth() {
  if (viewMonth.value === 0) {
    viewMonth.value = 11
    viewYear.value--
  } else {
    viewMonth.value--
  }
}

function nextMonth() {
  if (viewMonth.value === 11) {
    viewMonth.value = 0
    viewYear.value++
  } else {
    viewMonth.value++
  }
}

function goLatest() {
  if (!latestDate.value) return
  viewYear.value = Number(latestDate.value.slice(0,4))
  viewMonth.value = Number(latestDate.value.slice(4,6)) - 1
  emit('update:modelValue', latestDate.value)
  emit('change')
  showCal.value = false
}

function selectDate(date: string) {
  if (!isTrading(date)) return
  inputVal.value = ''
  emit('update:modelValue', date)
  emit('change')
  showCal.value = false
}

function onInputKeydown(e: KeyboardEvent) {
  if (e.key === 'Enter') {
    commitInput(true)
  }
}

function commitInput(close: boolean) {
  let raw = inputVal.value.trim()
  if (!raw) return
  // 支持 YYYY-MM-DD / YYYYMMDD
  raw = raw.replace(/[-\/]/g, '')
  if (raw.length === 8 && /^\d{8}$/.test(raw)) {
    const snapped = snapToTrading(raw)
    if (snapped) {
      emit('update:modelValue', snapped)
      emit('change')
      inputVal.value = ''
      if (close) showCal.value = false
      return
    }
  }
  // 格式错误
  inputVal.value = ''
}

function onBlur() {
  // 仅解析输入，不关闭弹窗（关闭由点击外部/选中/Enter 负责）
  setTimeout(() => {
    commitInput(false)
  }, 200)
}

// 点击外部关闭
function onClickOutside(e: MouseEvent) {
  if (calRef.value && !calRef.value.contains(e.target as Node)) {
    showCal.value = false
  }
}

onMounted(() => {
  document.addEventListener('click', onClickOutside, true)
})

onUnmounted(() => {
  document.removeEventListener('click', onClickOutside, true)
})
</script>

<template>
  <div class="dp-wrap" ref="calRef">
    <div class="dp-input" @click.stop="showCal = !showCal">
      <input
        v-model="inputVal"
        :placeholder="displayDate || 'YYYY-MM-DD'"
        @keydown="onInputKeydown"
        @blur="onBlur"
        class="dp-field"
        @click.stop
      />
      <button v-if="latest && latestDate" type="button" class="dp-latest-btn" @click.stop="goLatest">最新</button>
      <span class="dp-icon" @click.stop="showCal = !showCal">📅</span>
    </div>
    <div v-if="showCal" class="dp-popup" :class="{ right: props.align === 'right' }" @click.stop>
      <div class="dp-nav">
        <button type="button" class="dp-nav-btn" @click="prevMonth">◀</button>
        <span class="dp-title">{{ viewYear }}-{{ String(viewMonth+1).padStart(2,'0') }}</span>
        <button type="button" class="dp-nav-btn" @click="nextMonth">▶</button>
      </div>
      <div class="dp-week">
        <span v-for="w in ['一','二','三','四','五','六','日']" :key="w">{{ w }}</span>
      </div>
      <div class="dp-grid">
        <div
          v-for="(c, i) in calGrid"
          :key="i"
          class="dp-cell"
          :class="{
            off: !c.inMonth,
            trading: isTrading(c.date),
            today: c.isToday,
            sel: c.date === modelValue,
          }"
          @click="selectDate(c.date)"
        >
          {{ c.day }}
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.dp-wrap {
  position: relative;
  min-width: 160px;
}

.dp-input {
  display: flex;
  align-items: center;
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 8px;
  overflow: hidden;
}

.dp-input:focus-within {
  border-color: var(--accent);
}

.dp-field {
  flex: 1;
  border: none;
  background: transparent;
  padding: 7px 10px;
  font-size: 13px;
  color: var(--text);
  outline: none;
  font-family: inherit;
  min-width: 0;
}

.dp-icon {
  cursor: pointer;
  padding: 0 9px;
  font-size: 13px;
  user-select: none;
  opacity: 0.8;
}

button.dp-latest-btn {
  background: transparent;
  border: none;
  color: var(--accent);
  cursor: pointer;
  font-size: 12px;
  font-weight: 600;
  padding: 0 2px 0 6px;
  white-space: nowrap;
}

button.dp-latest-btn:hover {
  filter: none;
  text-decoration: underline;
}

.dp-popup {
  position: absolute;
  top: calc(100% + 6px);
  left: 0;
  z-index: 100;
  background: var(--panel);
  border: 1px solid var(--border);
  border-radius: 10px;
  padding: 10px;
  width: 266px;
  box-shadow: 0 10px 34px rgba(0, 0, 0, 0.28);
}

/* 放在容器右侧时向右展开，避免超出弹窗/卡片边界 */
.dp-popup.right {
  left: auto;
  right: 0;
}

.dp-nav {
  display: flex;
  justify-content: space-between;
  align-items: center;
  margin-bottom: 8px;
}

button.dp-nav-btn {
  background: transparent;
  border: 1px solid var(--border);
  color: var(--text);
  padding: 2px 10px;
  border-radius: 6px;
  font-size: 12px;
}

button.dp-nav-btn:hover {
  border-color: var(--accent);
  color: var(--accent);
  filter: none;
}

.dp-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--text);
}

.dp-week {
  display: grid;
  grid-template-columns: repeat(7, 1fr);
  text-align: center;
  font-size: 11px;
  color: var(--text-dim);
  margin-bottom: 4px;
}

.dp-grid {
  display: grid;
  grid-template-columns: repeat(7, 1fr);
  gap: 2px;
}

.dp-cell {
  aspect-ratio: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 12px;
  border-radius: 6px;
  color: var(--text-dim);
  cursor: pointer;
  user-select: none;
}

.dp-cell.off {
  color: transparent;
  cursor: default;
}

.dp-cell.trading {
  color: var(--text);
}

.dp-cell.trading:hover {
  background: var(--bg-soft);
}

.dp-cell.sel {
  background: var(--accent);
  color: #fff;
  font-weight: 700;
}

.dp-cell.today {
  outline: 1px solid var(--accent);
  outline-offset: -1px;
}
</style>
